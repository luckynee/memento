use crate::cross_harness::transcript::{Transcript, item};
use memento_core::protocol::{Role, ToolCall};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
#[cfg(test)]
mod tests;

pub(crate) fn resolve_agy_transcript(path: &Path) -> PathBuf {
    let path = if path.is_dir() {
        path.join("logs/transcript.jsonl")
    } else {
        path.to_path_buf()
    };
    let full = path.with_file_name("transcript_full.jsonl");
    if full.is_file() { full } else { path }
}

impl Transcript {
    pub(crate) fn agy(&mut self, record: &Value) {
        let Some(index) = record.get("step_index").and_then(Value::as_i64) else {
            return;
        };
        let Some(ts) = record
            .get("created_at")
            .and_then(Value::as_str)
            .and_then(|value| value.parse().ok())
        else {
            return;
        };
        let id = format!("agy:{index}");
        let content = record.get("content").and_then(Value::as_str).unwrap_or("");
        match record.get("type").and_then(Value::as_str) {
            Some("USER_INPUT") => {
                let text = content
                    .split_once("<USER_REQUEST>")
                    .and_then(|(_, body)| body.split_once("</USER_REQUEST>"))
                    .map_or(content, |(body, _)| body)
                    .trim();
                if !text.is_empty() {
                    self.items
                        .push(item(id, ts, Role::User, text.into(), false));
                }
            }
            Some("PLANNER_RESPONSE") => {
                if !content.is_empty() {
                    self.items
                        .push(item(id.clone(), ts, Role::Assistant, content.into(), false));
                }
                if let Some(calls) = record.get("tool_calls").and_then(Value::as_array) {
                    for (tool_index, call) in calls.iter().enumerate() {
                        let Some(name) = call.get("name").and_then(Value::as_str) else {
                            continue;
                        };
                        let mut input = call.get("args").cloned().unwrap_or_else(|| json!({}));
                        if let Some(text) = input.as_str() {
                            input = serde_json::from_str(text).unwrap_or_else(|_| input.clone());
                        }
                        if let Some(fields) = input.as_object_mut() {
                            for value in fields.values_mut() {
                                if let Some(text) = value.as_str()
                                    && let Ok(decoded) = serde_json::from_str::<Value>(text)
                                {
                                    *value = decoded;
                                }
                            }
                            for key in ["file_path", "absolute_path", "AbsolutePath", "path"] {
                                if let Some(path) = fields.get(key).cloned() {
                                    fields.entry("filePath").or_insert(path);
                                    break;
                                }
                            }
                            for key in ["CommandLine", "command_line", "cmd"] {
                                if let Some(command) = fields.get(key).cloned() {
                                    fields.entry("command").or_insert(command);
                                    break;
                                }
                            }
                        }
                        let normalized = name.to_ascii_lowercase();
                        let name = if normalized.contains("run_command") {
                            "bash"
                        } else if matches!(normalized.as_str(), "read_file" | "view_file") {
                            "read"
                        } else {
                            &normalized
                        };
                        let mut tool_item = item(
                            format!("{id}:tool:{tool_index}"),
                            ts,
                            Role::Tool,
                            String::new(),
                            false,
                        );
                        tool_item.tool = Some(ToolCall {
                            name: name.into(),
                            input,
                            output: None,
                            ok: true,
                        });
                        self.items.push(tool_item);
                    }
                }
            }
            Some("GENERIC") => {
                let error = record.get("error").and_then(Value::as_str);
                let mut tool_item = item(id, ts, Role::Tool, String::new(), false);
                tool_item.tool = Some(ToolCall {
                    name: "agy_result".into(),
                    input: json!({}),
                    output: Some(error.unwrap_or(content).into()),
                    ok: record.get("status").and_then(Value::as_str) != Some("ERROR"),
                });
                self.items.push(tool_item);
            }
            _ => {}
        }
    }
}
