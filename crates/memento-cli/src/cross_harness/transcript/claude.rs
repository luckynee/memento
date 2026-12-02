use crate::CliError;
use crate::cross_harness::transcript::{
    Transcript, item, parse_transcript, text_content, timestamp,
};
use crate::cross_harness::{Harness, ImportArgs};
use memento_core::protocol::Role;
use serde_json::Value;
use std::path::PathBuf;
use std::time::{Duration, Instant};
#[cfg(test)]
mod tests;

fn claude_tool(name: &str, input: &Value) -> (String, Value) {
    let name = match name {
        "Bash" => "bash",
        "Edit" => "edit",
        "MultiEdit" => "multiedit",
        "Write" => "write",
        "Read" => "read",
        "Grep" => "grep",
        "Glob" => "glob",
        "WebFetch" => "webfetch",
        "WebSearch" => "websearch",
        "TodoWrite" => "todowrite",
        "Task" | "Agent" => "subagent",
        "Skill" => "skill",
        _ => return (name.to_lowercase(), input.clone()),
    };
    let mut input = input.clone();
    if let Some(map) = input.as_object_mut() {
        for (old, new) in [
            ("file_path", "filePath"),
            ("old_string", "oldString"),
            ("new_string", "newString"),
        ] {
            if let Some(value) = map.remove(old) {
                map.entry(new.to_string()).or_insert(value);
            }
        }
    }
    (name.to_string(), input)
}

pub(crate) fn needs_claude_retry(parsed: &Transcript, expected_answer: Option<&str>) -> bool {
    if parsed.turn_start.is_none() {
        return expected_answer.is_some_and(|answer| !answer.trim().is_empty());
    }
    if !parsed.turn_has_answer {
        return true;
    }
    let Some(expected) = expected_answer
        .map(|answer| answer.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|answer| !answer.is_empty())
    else {
        return false;
    };
    let actual = parsed
        .last_turn_answer
        .as_deref()
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    actual.is_empty() || !(actual.ends_with(&expected) || expected.ends_with(&actual))
}

pub(crate) fn wait_for_claude_turn(
    args: &ImportArgs,
    expected_answer: Option<&str>,
    timeout: Duration,
) -> Result<bool, CliError> {
    let deadline = Instant::now() + timeout;
    loop {
        let parsed = parse_transcript(&args.transcript, Harness::ClaudeCode, 0)?;
        if !needs_claude_retry(&parsed, expected_answer) {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(
            Duration::from_millis(250).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
}

impl Transcript {
    pub(crate) fn claude(&mut self, record: &Value, offset: u64) {
        if record.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            return;
        }
        if self.session.is_none() {
            self.session = record
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
        if self.cwd.is_none() {
            self.cwd = record.get("cwd").and_then(Value::as_str).map(PathBuf::from);
        }
        let Some(role) = record.get("type").and_then(Value::as_str) else {
            return;
        };
        let role = match role {
            "user" => Role::User,
            "assistant" => Role::Assistant,
            _ => return,
        };
        let Some(ts) = timestamp(record) else { return };
        let Some(id) = record.get("uuid").and_then(Value::as_str) else {
            return;
        };
        let Some(content) = record.pointer("/message/content") else {
            return;
        };
        let injected = record.get("isMeta").and_then(Value::as_bool) == Some(true);
        let text = text_content(content);
        if role == Role::User && !injected && !text.trim().is_empty() {
            self.pending.clear();
        }
        if !text.is_empty() {
            self.items
                .push(item(id.to_string(), ts, role, text, injected));
        }
        if let Some(blocks) = content.as_array() {
            for block in blocks {
                match block.get("type").and_then(Value::as_str) {
                    Some("tool_use") if role == Role::Assistant => {
                        let (Some(call_id), Some(name)) = (
                            block.get("id").and_then(Value::as_str),
                            block.get("name").and_then(Value::as_str),
                        ) else {
                            continue;
                        };
                        let (name, input) =
                            claude_tool(name, block.get("input").unwrap_or(&Value::Null));
                        self.call(
                            call_id,
                            offset,
                            item(
                                format!("{id}:tool:{call_id}"),
                                ts,
                                Role::Tool,
                                String::new(),
                                injected,
                            ),
                            name,
                            input,
                        );
                    }
                    Some("tool_result") if role == Role::User => {
                        if let Some(call_id) = block.get("tool_use_id").and_then(Value::as_str) {
                            self.result(
                                call_id,
                                text_content(block.get("content").unwrap_or(&Value::Null)),
                                block.get("is_error").and_then(Value::as_bool) != Some(true),
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}
