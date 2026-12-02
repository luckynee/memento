use crate::cross_harness::cursors::pending_marker;
use memento_core::echo::is_recall_echo;
use memento_core::protocol::{IngestItem, Role, ToolCall};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(test)]
mod tests;

pub(super) fn is_recall_tool(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["memory_search", "memory_digest", "memory_continue"]
        .iter()
        .any(|suffix| {
            name == *suffix
                || name.strip_suffix(suffix).is_some_and(|prefix| {
                    prefix.ends_with("__") || prefix.ends_with('/') || prefix.ends_with('.')
                })
        })
}

pub(super) fn is_recall_command(command: &str) -> bool {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut escaped = false;
    for character in command.chars() {
        if escaped {
            word.push(character);
            escaped = false;
        } else if character == '\\' && quote != Some('\'') {
            escaped = true;
        } else if let Some(delimiter) = quote {
            if character == delimiter {
                quote = None;
            } else {
                word.push(character);
            }
        } else if matches!(character, '\'' | '"') {
            quote = Some(character);
        } else if character.is_whitespace() || matches!(character, ';' | '&' | '|') {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            if matches!(character, ';' | '&' | '|' | '\n') {
                words.push(";".to_owned());
            }
        } else {
            word.push(character);
        }
    }
    if quote.is_some() || escaped {
        return false;
    }
    if !word.is_empty() {
        words.push(word);
    }
    words.windows(2).enumerate().any(|(index, pair)| {
        let executable = &pair[0];
        let is_memento = executable == "memento"
            || executable.starts_with('/') && executable.ends_with("/memento");
        let command_boundary = index == 0 || words[index - 1] == ";";
        is_memento
            && command_boundary
            && ["search", "digest", "continue"].contains(&pair[1].as_str())
    })
}

pub(super) fn is_recall_call(tool: &ToolCall) -> bool {
    is_recall_tool(&tool.name)
        || matches!(
            tool.name.as_str(),
            "bash" | "shell" | "exec_command" | "local_shell"
        ) && tool
            .input
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(is_recall_command)
}

pub(super) fn turn_end(items: &[IngestItem], start: usize) -> usize {
    items[start + 1..]
        .iter()
        .position(|item| item.role == Role::User && !item.injected)
        .map_or(items.len(), |index| start + 1 + index)
}

pub(super) fn mark_assistant_recalled(items: &mut [IngestItem], reference: Option<&str>) {
    for item in items {
        if item.role == Role::Assistant
            && reference.is_none_or(|recalled| is_recall_echo(&item.text, recalled))
        {
            item.recalled = true;
        }
    }
}

pub(super) fn is_injected_memory_text(text: &str) -> bool {
    let lowered = text.to_ascii_lowercase();
    lowered.contains("<memento-digest") || lowered.contains("<memento-continuation")
}

pub(super) fn recalled_reference(items: &[IngestItem]) -> Option<String> {
    let mut parts = Vec::new();
    let mut unanswered_calls = false;
    for item in items {
        if let Some(tool) = &item.tool {
            if is_recall_call(tool) {
                match tool.output.as_deref() {
                    Some(output) if !output.trim().is_empty() => parts.push(output),
                    _ => unanswered_calls = true,
                }
            }
        } else if is_injected_memory_text(&item.text) {
            parts.push(&item.text);
        }
    }
    if unanswered_calls {
        parts.extend(
            items
                .iter()
                .filter_map(|item| item.tool.as_ref())
                .filter(|tool| tool.name == "agy_result")
                .filter_map(|tool| tool.output.as_deref()),
        );
    }
    let joined = parts.join("\n");
    (!joined.trim().is_empty()).then_some(joined)
}

pub(super) fn mark_recalled_items(items: &mut [IngestItem]) {
    let mut start = 0;
    while start < items.len() {
        let end = turn_end(items, start);
        let turn = &items[start..end];
        let recalled = turn.iter().any(|item| {
            item.tool.as_ref().is_some_and(is_recall_call) || is_injected_memory_text(&item.text)
        });
        if recalled {
            let reference = recalled_reference(turn);
            mark_assistant_recalled(&mut items[start..end], reference.as_deref());
        }
        start = end;
    }
}

pub(super) fn injection_marker(state: &Path, harness: &str, session: &str) -> PathBuf {
    let pending = pending_marker(state, harness, session);
    state
        .join("injected")
        .join(pending.file_name().unwrap_or_default())
}

pub(super) fn record_injection(state: &Path, harness: &str, session: &str, injected_text: &str) {
    let marker = injection_marker(state, harness, session);
    if let Some(parent) = marker.parent()
        && let Err(error) = fs::create_dir_all(parent)
    {
        eprintln!(
            "warning: cannot create injection marker directory {}: {error}",
            parent.display()
        );
        return;
    }
    if let Err(error) = fs::write(&marker, injected_text.as_bytes()) {
        eprintln!(
            "warning: cannot write injection marker {}: {error}",
            marker.display()
        );
    }
}

pub(super) fn apply_injection_marker(
    state: &Path,
    harness: &str,
    session: &str,
    items: &mut [IngestItem],
) {
    let marker = injection_marker(state, harness, session);
    if !marker.exists() {
        return;
    }
    let Some(first) = items
        .iter()
        .position(|item| item.role == Role::User && !item.injected)
    else {
        return;
    };
    let end = turn_end(items, first);
    let reference = match fs::read_to_string(&marker) {
        Ok(text) => Some(text).filter(|text| !text.trim().is_empty()),
        Err(error) => {
            eprintln!(
                "warning: cannot read injection marker {}: {error}",
                marker.display()
            );
            None
        }
    };
    mark_assistant_recalled(&mut items[first..end], reference.as_deref());
    let _ = fs::remove_file(marker);
}
