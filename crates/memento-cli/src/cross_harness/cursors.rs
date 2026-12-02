use crate::cross_harness::import::{SessionPresence, detect_session};
use crate::cross_harness::{GcArgs, ImportArgs, client, http, project_key};
use crate::{Cli, CliError, parse_response};
use memento_core::protocol::{ReleaseRequest, ReleaseResponse, SessionRecord};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};
use std::{env, fs, io};

#[cfg(test)]
mod tests;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Cursor {
    pub(super) offset: u64,
    pub(super) session: String,
    #[serde(default)]
    pub(super) harness: Option<String>,
}

pub(super) fn state_dir() -> Result<PathBuf, CliError> {
    if let Some(path) = env::var_os("XDG_STATE_HOME").filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(path).join("memento"));
    }
    Ok(home_dir()?.join(".local/state/memento"))
}

pub(super) fn home_dir() -> Result<PathBuf, CliError> {
    env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| CliError::other("HOME is not set"))
}

pub(crate) fn save_atomic(path: &Path, contents: &[u8]) -> Result<(), CliError> {
    #[cfg(unix)]
    let mode = match fs::metadata(path) {
        Ok(metadata) => Some(metadata.permissions().mode() & 0o7777),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Some(0o600),
        Err(error) => {
            return Err(CliError::other(format!(
                "cannot stat {}: {error}",
                path.display()
            )));
        }
    };
    #[cfg(not(unix))]
    let mode = None;
    save_atomic_with_mode(path, contents, mode)
}

pub(super) fn save_atomic_with_mode(
    path: &Path,
    contents: &[u8],
    mode: Option<u32>,
) -> Result<(), CliError> {
    let parent = path
        .parent()
        .ok_or_else(|| CliError::other("file has no parent directory"))?;
    let mut attempt = 0_u64;
    loop {
        let temporary = parent.join(format!(".memento-{}-{attempt}.tmp", std::process::id()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        match options.open(&temporary) {
            Ok(mut file) => {
                let result = (|| {
                    file.write_all(contents)?;
                    #[cfg(unix)]
                    if let Some(mode) = mode {
                        file.set_permissions(fs::Permissions::from_mode(mode))?;
                    }
                    #[cfg(not(unix))]
                    let _ = mode;
                    file.sync_all()?;
                    fs::rename(&temporary, path)
                })();
                if result.is_err() {
                    let _ = fs::remove_file(&temporary);
                }
                return result.map_err(|error| {
                    CliError::other(format!("cannot write {}: {error}", path.display()))
                });
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempt < 100 => {
                attempt += 1;
            }
            Err(error) => {
                return Err(CliError::other(format!(
                    "cannot create temporary file in {}: {error}",
                    parent.display()
                )));
            }
        }
    }
}

pub(super) fn pending_marker(state: &Path, harness: &str, session: &str) -> PathBuf {
    fn sanitize(value: &str) -> String {
        value
            .bytes()
            .map(|byte| {
                if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.') {
                    (byte as char).to_string()
                } else {
                    format!("_{byte:02x}")
                }
            })
            .collect()
    }
    state
        .join("pending")
        .join(format!("{}-{}", sanitize(harness), sanitize(session)))
}

pub(super) fn new_pending_marker(base: &Path) -> Result<PathBuf, CliError> {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|error| CliError::other(format!("invalid system time: {error}")))?
        .as_nanos();
    let name = base
        .file_name()
        .ok_or_else(|| CliError::other("pending marker has no filename"))?
        .to_string_lossy();
    Ok(base.with_file_name(format!("{name}.{}-{nanos}", std::process::id())))
}

pub(super) fn auto_gc_stamp(state: &Path, project: &str, now: u64) -> Result<bool, CliError> {
    fs::create_dir_all(state)
        .map_err(|error| CliError::other(format!("cannot create {}: {error}", state.display())))?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state.join("auto-gc.lock"))
        .map_err(|error| CliError::other(format!("cannot open auto-gc lock: {error}")))?;
    lock.lock()
        .map_err(|error| CliError::other(format!("cannot lock auto-gc state: {error}")))?;
    let path = state.join("auto-gc.json");
    let mut stamps: BTreeMap<String, u64> = match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| CliError::other(format!("invalid auto-gc state: {error}")))?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
        Err(error) => {
            return Err(CliError::other(format!(
                "cannot read auto-gc state: {error}"
            )));
        }
    };
    if stamps
        .get(project)
        .is_some_and(|stamp| now.saturating_sub(*stamp) < 86400)
    {
        return Ok(false);
    }
    stamps.insert(project.to_owned(), now);
    let bytes = serde_json::to_vec(&stamps)
        .map_err(|error| CliError::other(format!("cannot serialize auto-gc state: {error}")))?;
    save_atomic(&path, &bytes)?;
    Ok(true)
}

pub(super) fn auto_gc(cli: &Cli, project: &str) -> Result<(), CliError> {
    if env::var_os("MEMENTO_AUTO_GC").is_some_and(|value| value == "0") {
        return Ok(());
    }
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|error| CliError::other(format!("invalid system time: {error}")))?
        .as_secs();
    if !auto_gc_stamp(&state_dir()?, project, now)? {
        return Ok(());
    }
    let executable = env::current_exe()
        .map_err(|error| CliError::other(format!("cannot determine executable path: {error}")))?;
    let mut command = Command::new(executable);
    command
        .args(["--url", &cli.url, "gc", "--project", project, "--quiet"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(token) = &cli.token {
        command.env("MEMENTO_TOKEN", token);
    } else {
        command.env_remove("MEMENTO_TOKEN");
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command
        .spawn()
        .map_err(|error| CliError::other(format!("cannot spawn auto-gc: {error}")))?;
    Ok(())
}

pub(super) fn read_cursors(state: &Path) -> Result<BTreeMap<String, Cursor>, CliError> {
    let path = state.join("cursors.json");
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| {
            CliError::other(format!("invalid cursor state {}: {error}", path.display()))
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(CliError::other(format!(
            "cannot read cursor state {}: {error}",
            path.display()
        ))),
    }
}

pub(super) fn prune_cursors(state: &Path, session: &str) -> Result<(), CliError> {
    fs::create_dir_all(state)
        .map_err(|error| CliError::other(format!("cannot create {}: {error}", state.display())))?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state.join("cursors.lock"))
        .map_err(|error| CliError::other(format!("cannot open cursor lock: {error}")))?;
    lock.lock()
        .map_err(|error| CliError::other(format!("cannot lock cursor state: {error}")))?;
    let mut cursors = read_cursors(state)?;
    let before = cursors.len();
    cursors.retain(|_, cursor| cursor.session != session);
    if cursors.len() != before {
        let bytes = serde_json::to_vec_pretty(&cursors)
            .map_err(|error| CliError::other(format!("cannot serialize cursor state: {error}")))?;
        save_atomic(&state.join("cursors.json"), &bytes)?;
    }
    Ok(())
}

#[derive(Serialize)]
pub(super) struct GcEntry {
    harness: String,
    session: String,
    status: String,
    detail: Option<String>,
}

pub(super) fn gc(cli: &Cli, args: &GcArgs) -> Result<(), CliError> {
    let project = project_key(args.project.as_deref())?;
    let state = state_dir()?;
    let home = home_dir()?;
    let claude = env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".claude"))
        .join("projects");
    let codex = env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".codex"));
    let opencode = env::var_os("MEMENTO_OPENCODE_BIN").unwrap_or_else(|| "opencode".into());
    let agy = home.join(".gemini/antigravity-cli");
    let cursors = read_cursors(&state)?;
    let client = client(cli, false)?;
    let mut entries = Vec::new();
    for harness in ["opencode", "claude-code", "codex", "agy"] {
        let response = http::<Value>(
            &client,
            cli,
            Method::GET,
            &["v1", "sessions"],
            None,
            &[
                ("harness", harness),
                ("project", &project),
                ("include_deleted", "false"),
            ],
        )?;
        let value: Value = parse_response(&response)?;
        let records: Vec<SessionRecord> = serde_json::from_value(
            value
                .get("sessions")
                .cloned()
                .ok_or_else(|| CliError::other("missing sessions in daemon response"))?,
        )
        .map_err(|error| CliError::other(format!("invalid daemon sessions: {error}")))?;
        for record in records {
            let marker = pending_marker(&state, harness, &record.session);
            let presence = match has_pending_markers(&marker, !args.dry_run) {
                Ok(true) => SessionPresence::Unknown("pending import".into()),
                Ok(false) => detect_session(&record, &cursors, &claude, &codex, &opencode, &agy),
                Err(error) => SessionPresence::Unknown(error.message),
            };
            let (status, detail) = match presence {
                SessionPresence::Alive => ("alive", None),
                SessionPresence::Unknown(detail) => ("unknown", Some(detail)),
                SessionPresence::Deleted if args.dry_run => ("deleted", None),
                SessionPresence::Deleted => {
                    let request = ReleaseRequest {
                        harness: harness.into(),
                        project: project.clone(),
                        session: record.session.clone(),
                        reason: Some("deleted".into()),
                    };
                    let response: ReleaseResponse = parse_response(&http(
                        &client,
                        cli,
                        Method::POST,
                        &["v1", "sessions", "release"],
                        Some(&request),
                        &[],
                    )?)?;
                    if response.released {
                        prune_cursors(&state, &record.session)?;
                        if response
                            .removed
                            .iter()
                            .any(|key| key.harness == harness && key.session == record.session)
                        {
                            ("deleted+released", None)
                        } else {
                            (
                                "retained-for-children",
                                Some(
                                    "retained by a dependent, continuation, or keep retention"
                                        .into(),
                                ),
                            )
                        }
                    } else {
                        (
                            "unknown",
                            Some("session no longer exists in project".into()),
                        )
                    }
                }
            };
            entries.push(GcEntry {
                harness: harness.into(),
                session: record.session,
                status: status.into(),
                detail,
            });
        }
    }
    if args.quiet {
        return Ok(());
    }
    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&entries).map_err(|error| CliError::other(format!(
                "cannot serialize gc summary: {error}"
            )))?
        );
    } else {
        for entry in &entries {
            println!(
                "{}  {}/{}{}",
                entry.status,
                entry.harness,
                entry.session,
                entry
                    .detail
                    .as_ref()
                    .map(|detail| format!("  {detail}"))
                    .unwrap_or_default()
            );
        }
        for status in [
            "alive",
            "deleted",
            "deleted+released",
            "retained-for-children",
            "unknown",
        ] {
            println!(
                "{status}: {}",
                entries
                    .iter()
                    .filter(|entry| entry.status == status)
                    .count()
            );
        }
    }
    Ok(())
}

pub(super) fn write_pending_marker(path: &Path) -> Result<(), CliError> {
    let parent = path
        .parent()
        .ok_or_else(|| CliError::other("pending marker has no parent"))?;
    fs::create_dir_all(parent)
        .map_err(|error| CliError::other(format!("cannot create {}: {error}", parent.display())))?;
    let created = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|error| CliError::other(format!("invalid system time: {error}")))?
        .as_secs();
    save_atomic(path, created.to_string().as_bytes())
}

pub(super) fn has_pending_markers(base: &Path, remove_stale: bool) -> Result<bool, CliError> {
    let parent = base
        .parent()
        .ok_or_else(|| CliError::other("pending marker has no parent"))?;
    let name = base
        .file_name()
        .ok_or_else(|| CliError::other("pending marker has no filename"))?
        .to_string_lossy();
    let prefix = format!("{name}.");
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(CliError::other(format!(
                "cannot list pending markers in {}: {error}",
                parent.display()
            )));
        }
    };
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|error| CliError::other(format!("invalid system time: {error}")))?
        .as_secs();
    let mut pending = false;
    for entry in entries {
        let entry = entry
            .map_err(|error| CliError::other(format!("cannot list pending markers: {error}")))?;
        let filename = entry.file_name();
        let filename = filename.to_string_lossy();
        let suffix = filename.strip_prefix(&prefix);
        let is_unique = suffix.is_some_and(|suffix| {
            suffix.split_once('-').is_some_and(|(pid, nanos)| {
                !pid.is_empty()
                    && !nanos.is_empty()
                    && pid.bytes().all(|byte| byte.is_ascii_digit())
                    && nanos.bytes().all(|byte| byte.is_ascii_digit())
            })
        });
        if filename != name && !is_unique {
            continue;
        }
        let path = entry.path();
        let contents = match fs::read_to_string(&path) {
            Ok(contents) => contents,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(CliError::other(format!(
                    "cannot read pending marker {}: {error}",
                    path.display()
                )));
            }
        };
        let created = contents.trim().parse::<u64>().map_err(|error| {
            CliError::other(format!(
                "invalid pending marker {}: {error}",
                path.display()
            ))
        })?;
        if now.saturating_sub(created) >= 60 {
            if remove_stale {
                let _ = fs::remove_file(path);
            }
        } else {
            pending = true;
        }
    }
    Ok(pending)
}

pub(super) fn wait_for_pending_marker(path: &Path, timeout: Duration) -> Result<bool, CliError> {
    let deadline = Instant::now() + timeout;
    loop {
        if !has_pending_markers(path, true)? {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(
            Duration::from_millis(100).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
}

#[cfg(unix)]
pub(super) fn spawn_import(
    cli: &Cli,
    args: &ImportArgs,
    state: &Path,
    marker: &Path,
) -> Result<(), CliError> {
    let executable = env::current_exe()
        .map_err(|error| CliError::other(format!("cannot determine executable path: {error}")))?;
    spawn_import_with_executable(cli, args, state, marker, &executable)
}

#[cfg(unix)]
pub(super) fn spawn_import_with_executable(
    cli: &Cli,
    args: &ImportArgs,
    state: &Path,
    marker: &Path,
    executable: &Path,
) -> Result<(), CliError> {
    use std::os::unix::process::CommandExt;

    let mut options = OpenOptions::new();
    options.create(true).append(true).mode(0o600);
    let log_path = state.join("import.log");
    let log = match options.open(&log_path) {
        Ok(file) => Some(file),
        Err(error) => {
            eprintln!(
                "warning: cannot open {}; detached import errors will not be logged: {error}",
                log_path.display()
            );
            None
        }
    };
    let stderr = log.as_ref().and_then(|file| file.try_clone().ok());
    let mut command = Command::new(executable);
    command
        .args(["hook-import", args.harness.name(), "--transcript"])
        .arg(&args.transcript)
        .arg("--url")
        .arg(&cli.url)
        .arg("--timeout-secs")
        .arg(cli.timeout_secs.to_string())
        .env("MEMENTO_PENDING_MARKER", marker)
        .stdin(Stdio::null())
        .stdout(log.map_or_else(Stdio::null, Stdio::from))
        .stderr(stderr.map_or_else(Stdio::null, Stdio::from))
        .process_group(0);
    if let Some(session) = &args.session {
        command.arg("--session").arg(session);
    }
    if let Some(project) = &args.project {
        command.arg("--project").arg(project);
    }
    if let Some(harness) = &args.identity_harness {
        command.arg("--identity-harness").arg(harness);
    }
    if let Some(answer) = &args.expected_answer {
        command.env("MEMENTO_EXPECTED_ASSISTANT_MESSAGE", answer);
    } else {
        command.env_remove("MEMENTO_EXPECTED_ASSISTANT_MESSAGE");
    }
    if let Some(token) = &cli.token {
        command.env("MEMENTO_TOKEN", token);
    } else {
        command.env_remove("MEMENTO_TOKEN");
    }
    command
        .spawn()
        .map_err(|error| CliError::other(format!("cannot spawn transcript importer: {error}")))?;
    Ok(())
}
