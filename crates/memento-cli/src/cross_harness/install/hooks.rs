use crate::CliError;
use crate::cross_harness::hooks::memento_hook_command;
use crate::cross_harness::{Harness, InstallSubagentMemory};
use serde_json::{Map, Value, json};
use std::path::Path;
#[cfg(test)]
mod tests;

pub(super) fn merge_hooks(
    existing: &mut Value,
    harness: Harness,
    executable: &Path,
    subagent_memory: Option<InstallSubagentMemory>,
) -> Result<(), CliError> {
    let command = hook_command_line(executable, harness)?;
    let root = existing
        .as_object_mut()
        .ok_or_else(|| CliError::other("hook settings must be a JSON object"))?;
    if matches!(harness, Harness::Agy) {
        return merge_agy_hooks(root, harness, &command, subagent_memory);
    }
    let hooks = root
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| CliError::other("hook settings hooks must be a JSON object"))?;
    remove_memento_event_handlers(hooks, "SubagentStart", harness)?;
    if let Some(mode @ (InstallSubagentMemory::Digest | InstallSubagentMemory::Filtered)) =
        subagent_memory
    {
        add_subagent_start_handler(hooks, harness, &command, mode)?;
    }
    remove_memento_event_handlers(hooks, "SessionEnd", harness)?;
    for event in ["SessionStart", "Stop"] {
        upsert_session_handler(hooks, event, harness, &command)?;
    }
    Ok(())
}

fn hook_command_line(executable: &Path, harness: Harness) -> Result<String, CliError> {
    let executable = executable
        .to_str()
        .ok_or_else(|| CliError::other("executable path is not UTF-8"))?;
    let quoted = if executable
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"/-_.+".contains(&byte))
    {
        executable.to_string()
    } else {
        format!("'{}'", executable.replace('\'', "'\\''"))
    };
    Ok(format!("{quoted} hook {}", harness.name()))
}

fn merge_agy_hooks(
    root: &mut Map<String, Value>,
    harness: Harness,
    command: &str,
    subagent_memory: Option<InstallSubagentMemory>,
) -> Result<(), CliError> {
    if subagent_memory.is_some() {
        return Err(CliError::other("subagent memory is unavailable for agy"));
    }
    let hook = root
        .entry("memento")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| CliError::other("agy memento hook must be an object"))?;
    for event in ["SessionStart", "Stop"] {
        let handlers = hook
            .entry(event)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or_else(|| CliError::other(format!("agy {event} hooks must be an array")))?;
        let mut found = false;
        handlers.retain_mut(|handler| {
            if handler
                .get("command")
                .and_then(Value::as_str)
                .is_some_and(|value| memento_hook_command(value, harness))
            {
                if found {
                    return false;
                }
                found = true;
                handler["command"] = json!(command);
                handler["timeout"] = json!(30);
            }
            true
        });
        if !found {
            handlers.push(json!({"type":"command","command":command,"timeout":30}));
        }
    }
    Ok(())
}

fn remove_memento_event_handlers(
    hooks: &mut Map<String, Value>,
    event: &str,
    harness: Harness,
) -> Result<(), CliError> {
    let Some(value) = hooks.get_mut(event) else {
        return Ok(());
    };
    let groups = value
        .as_array_mut()
        .ok_or_else(|| CliError::other(format!("hook settings {event} must be an array")))?;
    let mut changed = false;
    groups.retain_mut(|group| {
        if let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) {
            let old_len = handlers.len();
            handlers.retain(|handler| {
                !handler
                    .get("command")
                    .and_then(Value::as_str)
                    .is_some_and(|command| memento_hook_command(command, harness))
            });
            changed |= old_len != handlers.len();
            old_len == handlers.len() || !handlers.is_empty()
        } else {
            true
        }
    });
    if changed && groups.is_empty() {
        hooks.remove(event);
    }
    Ok(())
}

fn add_subagent_start_handler(
    hooks: &mut Map<String, Value>,
    harness: Harness,
    command: &str,
    mode: InstallSubagentMemory,
) -> Result<(), CliError> {
    let groups = hooks
        .entry("SubagentStart")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| CliError::other("hook settings SubagentStart must be an array"))?;
    let mut handler = json!({"type":"command","command":format!("{command} --subagent-memory {}", mode.name()),"timeout":10});
    if matches!(harness, Harness::Codex) {
        handler["additionalContextLimit"] = json!(5000);
    }
    groups.push(json!({"hooks":[handler]}));
    Ok(())
}

fn upsert_session_handler(
    hooks: &mut Map<String, Value>,
    event: &str,
    harness: Harness,
    command: &str,
) -> Result<(), CliError> {
    let groups = hooks
        .entry(event)
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| CliError::other(format!("hook settings {event} must be an array")))?;
    let mut found = false;
    groups.retain_mut(|group| {
        if let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) {
            let old_len = handlers.len();
            handlers.retain_mut(|handler| {
                if handler
                    .get("command")
                    .and_then(Value::as_str)
                    .is_some_and(|value| memento_hook_command(value, harness))
                {
                    if found {
                        return false;
                    }
                    found = true;
                    handler["command"] = json!(command);
                    if event == "Stop" {
                        if let Some(handler) = handler.as_object_mut() {
                            handler.remove("async");
                        }
                        if matches!(harness, Harness::Codex) {
                            handler["timeout"] = json!(30);
                        }
                    }
                }
                true
            });
            old_len == handlers.len() || !handlers.is_empty()
        } else {
            true
        }
    });
    if found {
        return Ok(());
    }
    let mut handler = json!({"type":"command","command":command});
    let mut group = json!({});
    if matches!(harness, Harness::Codex) {
        match event {
            "SessionStart" => {
                group["matcher"] = json!("startup|resume|compact");
                handler["additionalContextLimit"] = json!(5000);
            }
            "Stop" => {
                handler["timeout"] = json!(30);
            }
            _ => {}
        }
    }
    group["hooks"] = json!([handler]);
    groups.push(group);
    Ok(())
}
