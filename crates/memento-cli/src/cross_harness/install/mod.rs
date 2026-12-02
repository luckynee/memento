use crate::CliError;
use crate::cross_harness::cursors::{save_atomic, save_atomic_with_mode};
use crate::cross_harness::install::hooks::merge_hooks;
use crate::cross_harness::{Harness, InstallArgs, InstallSubagentMemory};
use serde_json::{Value, json};
use std::fs::OpenOptions;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::{env, fs, io};
mod hooks;
mod skills;

#[cfg(test)]
mod tests;

pub(crate) use skills::install_skills;

pub(crate) fn install(
    args: &InstallArgs,
    home: &Path,
    executable: &Path,
) -> Result<Option<String>, CliError> {
    let base = if args.user {
        home.to_path_buf()
    } else {
        args.project.clone().unwrap_or(
            env::current_dir().map_err(|error| {
                CliError::other(format!("cannot get current directory: {error}"))
            })?,
        )
    };
    let path = match args.harness {
        Harness::ClaudeCode => base.join(".claude/settings.json"),
        Harness::Codex => base.join(".codex/hooks.json"),
        Harness::Agy if args.user => base.join(".gemini/config/hooks.json"),
        Harness::Agy => base.join(".agents/hooks.json"),
    };
    let parent = path
        .parent()
        .ok_or_else(|| CliError::other("hook settings have no parent"))?;
    let _lock = if args.dry_run {
        None
    } else {
        fs::create_dir_all(parent).map_err(|error| {
            CliError::other(format!("cannot create {}: {error}", parent.display()))
        })?;
        let lock_path = path.with_file_name(format!(
            "{}.memento.lock",
            path.file_name().unwrap_or_default().to_string_lossy()
        ));
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|error| {
                CliError::other(format!("cannot open {}: {error}", lock_path.display()))
            })?;
        lock.lock().map_err(|error| {
            CliError::other(format!("cannot lock {}: {error}", lock_path.display()))
        })?;
        Some(lock)
    };
    let original = match fs::read(&path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(CliError::other(format!(
                "cannot read {}: {error}",
                path.display()
            )));
        }
    };
    let mut value = match &original {
        Some(bytes) => serde_json::from_slice(bytes).map_err(|error| {
            CliError::other(format!("invalid hook settings {}: {error}", path.display()))
        })?,
        None => json!({}),
    };
    let subagent_memory = args.subagent_memory.or(match args.harness {
        Harness::Codex => Some(InstallSubagentMemory::Digest),
        _ => None,
    });
    merge_hooks(&mut value, args.harness, executable, subagent_memory)?;
    let output = serde_json::to_string_pretty(&value)
        .map_err(|error| CliError::other(format!("cannot serialize hooks: {error}")))?;
    if args.dry_run {
        return Ok(Some(output));
    }
    if original
        .as_ref()
        .is_some_and(|bytes| serde_json::from_slice::<Value>(bytes).ok().as_ref() == Some(&value))
    {
        return Ok(None);
    }
    if let Some(bytes) = original {
        let backup = path.with_extension("json.bak");
        #[cfg(unix)]
        let mode = Some(
            fs::metadata(&path)
                .map_err(|error| {
                    CliError::other(format!("cannot stat {}: {error}", path.display()))
                })?
                .permissions()
                .mode()
                & 0o7777,
        );
        #[cfg(not(unix))]
        let mode = None;
        save_atomic_with_mode(&backup, &bytes, mode)?;
    }
    save_atomic(&path, output.as_bytes())?;
    Ok(None)
}
