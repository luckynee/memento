use crate::cross_harness::cursors::{Cursor, save_atomic};
use crate::cross_harness::recall::apply_injection_marker;
use crate::cross_harness::transcript::{
    CodexFork, parse_transcript, resolve_agy_transcript, wait_for_claude_turn,
};
use crate::cross_harness::{Harness, ImportArgs, http, project_key};
use crate::{Cli, CliError, IngestResponse, parse_response};
use memento_core::protocol::{IngestRequest, SessionRecord};
use reqwest::Method;
use reqwest::blocking::Client;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use std::{fs, io};
#[cfg(test)]
mod tests;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum SessionPresence {
    Alive,
    Deleted,
    Unknown(String),
}

pub(super) fn contains_transcript(root: &Path, session: &str, recursive: bool) -> io::Result<bool> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() && recursive && contains_transcript(&entry.path(), session, true)? {
            return Ok(true);
        }
        if kind.is_file()
            && entry
                .file_name()
                .to_string_lossy()
                .ends_with(&format!("{session}.jsonl"))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn codex_parent_rollout(root: &Path, session: &str) -> io::Result<Option<PathBuf>> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if let Some(path) = codex_parent_rollout(&entry.path(), session)? {
                paths.push(path);
            }
        } else if kind.is_file() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("rollout-") && name.ends_with(&format!("-{session}.jsonl")) {
                paths.push(entry.path());
            }
        }
    }
    paths.sort();
    Ok(paths.into_iter().next())
}

pub(super) fn contains_claude_transcript(root: &Path, session: &str) -> io::Result<bool> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            match fs::metadata(entry.path().join(format!("{session}.jsonl"))) {
                Ok(metadata) if metadata.is_file() => return Ok(true),
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(false)
}

pub(super) fn detect_session(
    record: &SessionRecord,
    cursors: &BTreeMap<String, Cursor>,
    claude: &Path,
    codex: &Path,
    opencode: &std::ffi::OsStr,
    agy: &Path,
) -> SessionPresence {
    if matches!(record.harness.as_str(), "claude-code" | "codex" | "agy")
        && (record.session.contains('/')
            || record.session.contains('\\')
            || record.session == "."
            || record.session == "..")
    {
        return SessionPresence::Unknown("invalid transcript session identifier".into());
    }
    let result = match record.harness.as_str() {
        "agy" if record.session == "agy-notes" => return SessionPresence::Alive,
        "agy" => {
            let paths = [
                agy.join("conversations")
                    .join(format!("{}.db", record.session)),
                agy.join("brain").join(&record.session),
            ];
            let mut found = false;
            let mut failure = None;
            for path in paths {
                match fs::metadata(path) {
                    Ok(_) => found = true,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => failure = Some(error),
                }
            }
            if found {
                Ok(true)
            } else if let Some(error) = failure {
                Err(error)
            } else {
                Ok(false)
            }
        }
        "opencode" => {
            return match Command::new(opencode)
                .args(["api", "GET", &format!("/api/session/{}", record.session)])
                .output()
            {
                Ok(output) if output.status.success() => SessionPresence::Alive,
                Ok(output) => {
                    let text = format!(
                        "{}{}",
                        String::from_utf8_lossy(&output.stdout),
                        String::from_utf8_lossy(&output.stderr)
                    );
                    if text.contains("HTTP 404") || text.contains("SessionNotFoundError") {
                        SessionPresence::Deleted
                    } else {
                        SessionPresence::Unknown(text.trim().to_owned())
                    }
                }
                Err(error) => SessionPresence::Unknown(format!("cannot run opencode: {error}")),
            };
        }
        "claude-code" => {
            let paths = cursors
                .iter()
                .filter(|(_, cursor)| cursor.session == record.session)
                .map(|(path, _)| Path::new(path))
                .collect::<Vec<_>>();
            if paths.is_empty() {
                match fs::metadata(claude) {
                    Ok(metadata) if metadata.is_dir() => {
                        contains_claude_transcript(claude, &record.session)
                    }
                    Ok(_) => Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "Claude projects path is not a directory",
                    )),
                    Err(error) => Err(error),
                }
            } else {
                let mut found = false;
                let mut failure = None;
                for path in paths {
                    match fs::metadata(path) {
                        Ok(metadata) if metadata.is_file() => found = true,
                        Ok(_) => {}
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(error) => failure = Some(error),
                    }
                }
                if found {
                    Ok(true)
                } else if let Some(error) = failure {
                    Err(error)
                } else {
                    Ok(false)
                }
            }
        }
        "codex" => match fs::metadata(codex) {
            Ok(metadata) if metadata.is_dir() => {
                match contains_transcript(&codex.join("sessions"), &record.session, true) {
                    Ok(true) => Ok(true),
                    Ok(false) => {
                        contains_transcript(&codex.join("archived_sessions"), &record.session, true)
                    }
                    Err(error) => Err(error),
                }
            }
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Codex home is not a directory",
            )),
            Err(error) => Err(error),
        },
        _ => return SessionPresence::Unknown("unsupported harness".into()),
    };
    match result {
        Ok(true) => SessionPresence::Alive,
        Ok(false) => SessionPresence::Deleted,
        Err(error) => SessionPresence::Unknown(format!("cannot inspect transcripts: {error}")),
    }
}

pub(super) fn import_hook_transcript(
    cli: &Cli,
    args: &ImportArgs,
    client: &Client,
    state: &Path,
    expected_answer: Option<&str>,
    timeout: Duration,
) -> Result<IngestResponse, CliError> {
    if matches!(args.harness, Harness::ClaudeCode)
        && !wait_for_claude_turn(args, expected_answer, timeout)?
    {
        eprintln!(
            "warning: timed out waiting for Claude Code transcript; importing available records"
        );
    }
    import(cli, args, client, state)
}

pub(super) fn link_codex_fork(
    cli: &Cli,
    client: &Client,
    project: &str,
    session: &str,
    fork: &CodexFork,
) {
    let registration = json!({
        "harness":"codex",
        "project":project,
        "session":session,
        "parent":fork.parent,
        "parent_harness":"codex",
        "parent_cutoff":fork.cutoff,
        "parent_if_unset":true
    });
    if let Err(error) = http(
        client,
        cli,
        Method::PUT,
        &["v1", "sessions"],
        Some(&registration),
        &[],
    ) {
        eprintln!(
            "warning: cannot link Codex fork {session}: {}",
            error.message
        );
    }
}

pub(super) fn import(
    cli: &Cli,
    args: &ImportArgs,
    client: &Client,
    state: &Path,
) -> Result<IngestResponse, CliError> {
    let transcript = if matches!(args.harness, Harness::Agy) {
        resolve_agy_transcript(&args.transcript)
    } else {
        args.transcript.clone()
    };
    let path = transcript.canonicalize().map_err(|error| {
        CliError::other(format!(
            "cannot canonicalize transcript {}: {error}",
            transcript.display()
        ))
    })?;
    let key = path
        .to_str()
        .ok_or_else(|| CliError::other("transcript path is not UTF-8"))?
        .to_string();
    fs::create_dir_all(state).map_err(|error| {
        CliError::other(format!(
            "cannot create state directory {}: {error}",
            state.display()
        ))
    })?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(state.join("cursors.lock"))
        .map_err(|error| CliError::other(format!("cannot open cursor lock: {error}")))?;
    lock.lock()
        .map_err(|error| CliError::other(format!("cannot lock cursor state: {error}")))?;
    let cursor_path = state.join("cursors.json");
    let mut cursors: BTreeMap<String, Cursor> = match fs::read(&cursor_path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| {
            CliError::other(format!(
                "invalid cursor state {}: {error}",
                cursor_path.display()
            ))
        })?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
        Err(error) => {
            return Err(CliError::other(format!(
                "cannot read cursor state {}: {error}",
                cursor_path.display()
            )));
        }
    };
    let previous = cursors.get(&key);
    let length = fs::metadata(&path)
        .map_err(|error| CliError::other(format!("cannot stat transcript: {error}")))?
        .len();
    let offset = if args.full {
        0
    } else {
        previous.map_or(0, |cursor| {
            if cursor.offset <= length
                && cursor.harness.as_deref()
                    == Some(
                        args.identity_harness
                            .as_deref()
                            .unwrap_or(args.harness.name()),
                    )
            {
                cursor.offset
            } else {
                0
            }
        })
    };
    let parsed = parse_transcript(&path, args.harness, offset)?;
    let session = args
        .session
        .clone()
        .or(parsed.session.clone())
        .or_else(|| previous.map(|cursor| cursor.session.clone()))
        .ok_or_else(|| CliError::other("transcript has no session id; supply --session"))?;
    if previous.is_some_and(|cursor| {
        cursor.session != session
            || cursor.harness.as_deref().is_some_and(|harness| {
                harness
                    != args
                        .identity_harness
                        .as_deref()
                        .unwrap_or(args.harness.name())
            })
    }) && !args.full
    {
        return Err(CliError::other(
            "transcript cursor belongs to another session; use --full",
        ));
    }
    let project = project_key(args.project.as_deref().or(parsed.cwd.as_deref()))?;
    if matches!(args.harness, Harness::Codex)
        && args.identity_harness.as_deref().unwrap_or("codex") == "codex"
        && let Some(fork) = parsed.codex_forks.get(&session)
    {
        link_codex_fork(cli, client, &project, &session, fork);
    }
    let identity_harness = args
        .identity_harness
        .clone()
        .unwrap_or_else(|| args.harness.name().to_string());
    let mut items = parsed.items;
    if parsed.turn_start.is_none() || parsed.turn_has_answer {
        apply_injection_marker(state, &identity_harness, &session, &mut items);
    }
    let request = IngestRequest {
        harness: identity_harness,
        project,
        session: session.clone(),
        items,
    };
    let response: IngestResponse = if request.items.is_empty() {
        IngestResponse {
            segments: 0,
            skipped: 0,
            duplicates: None,
            keys: Vec::new(),
        }
    } else {
        parse_response(&http(
            client,
            cli,
            Method::POST,
            &["v1", "ingest"],
            Some(&request),
            &[],
        )?)?
    };
    cursors.insert(
        key,
        Cursor {
            offset: parsed.complete_offset,
            session,
            harness: Some(
                args.identity_harness
                    .clone()
                    .unwrap_or_else(|| args.harness.name().into()),
            ),
        },
    );
    let bytes = serde_json::to_vec_pretty(&cursors)
        .map_err(|error| CliError::other(format!("cannot serialize cursor state: {error}")))?;
    save_atomic(&cursor_path, &bytes)?;
    Ok(response)
}
