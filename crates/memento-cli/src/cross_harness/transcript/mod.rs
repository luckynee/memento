use crate::CliError;
use crate::cross_harness::Harness;
use crate::cross_harness::recall::mark_recalled_items;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use memento_core::protocol::{IngestItem, Role, ToolCall};
use serde_json::Value;

mod agy;
mod claude;
mod codex;

pub(super) use agy::resolve_agy_transcript;
#[cfg(test)]
pub(super) use claude::needs_claude_retry;
pub(super) use claude::wait_for_claude_turn;
#[cfg(test)]
pub(super) use codex::codex_exec;

#[derive(Default)]
pub(super) struct Transcript {
    pub(super) session: Option<String>,
    pub(super) cwd: Option<PathBuf>,
    pub(super) codex_forks: HashMap<String, CodexFork>,
    pub(super) items: Vec<IngestItem>,
    pub(super) pending: HashMap<String, PendingCall>,
    pub(super) complete_offset: u64,
    pub(super) turn_start: Option<u64>,
    pub(super) turn_has_answer: bool,
    pub(super) last_turn_answer: Option<String>,
}

pub(super) struct CodexFork {
    pub(super) parent: String,
    pub(super) cutoff: DateTime<Utc>,
}

pub(super) struct PendingCall {
    pub(super) offset: u64,
    pub(super) item: IngestItem,
}

pub(super) fn text_content(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| {
                let kind = block.get("type").and_then(Value::as_str);
                if matches!(kind, Some("text" | "input_text" | "output_text")) || kind.is_none() {
                    block.get("text").and_then(Value::as_str)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

pub(super) fn item(
    id: String,
    ts: DateTime<Utc>,
    role: Role,
    text: String,
    injected: bool,
) -> IngestItem {
    IngestItem {
        source_id: id,
        ts,
        role,
        text,
        injected,
        recalled: false,
        reasoning: false,
        key: None,
        kind_hint: None,
        tool: None,
    }
}

fn timestamp(record: &Value) -> Option<DateTime<Utc>> {
    record.get("timestamp")?.as_str()?.parse().ok()
}

impl Transcript {
    fn call(&mut self, id: &str, offset: u64, mut item: IngestItem, name: String, input: Value) {
        item.tool = Some(ToolCall {
            name,
            input,
            output: None,
            ok: true,
        });
        self.pending
            .insert(id.to_string(), PendingCall { offset, item });
    }

    fn result(&mut self, id: &str, output: String, ok: bool) {
        if let Some(mut call) = self.pending.remove(id) {
            if let Some(tool) = &mut call.item.tool {
                tool.output = Some(output);
                tool.ok = ok;
            }
            self.items.push(call.item);
        }
    }
}

pub(super) fn parse_transcript(
    path: &Path,
    harness: Harness,
    offset: u64,
) -> Result<Transcript, CliError> {
    let file = File::open(path).map_err(|error| {
        CliError::other(format!(
            "cannot open transcript {}: {error}",
            path.display()
        ))
    })?;
    let mut reader = BufReader::new(file);
    let mut parsed = Transcript::default();
    let mut position = 0_u64;
    loop {
        let mut line = Vec::new();
        let count = reader.read_until(b'\n', &mut line).map_err(|error| {
            CliError::other(format!(
                "cannot read transcript {}: {error}",
                path.display()
            ))
        })?;
        if count == 0 || !line.ends_with(b"\n") {
            break;
        }
        let start = position;
        position += count as u64;
        if let Ok(record) = serde_json::from_slice::<Value>(&line) {
            if start < offset {
                match harness {
                    Harness::ClaudeCode => {
                        if parsed.session.is_none() {
                            parsed.session = record
                                .get("sessionId")
                                .and_then(Value::as_str)
                                .map(str::to_owned);
                        }
                        if parsed.cwd.is_none() {
                            parsed.cwd =
                                record.get("cwd").and_then(Value::as_str).map(PathBuf::from);
                        }
                    }
                    Harness::Codex => {
                        if record.get("type").and_then(Value::as_str) == Some("session_meta") {
                            parsed.codex(&record, start);
                        }
                    }
                    Harness::Agy => {}
                }
            } else {
                let previous_len = parsed.items.len();
                match harness {
                    Harness::ClaudeCode => parsed.claude(&record, start),
                    Harness::Codex => parsed.codex(&record, start),
                    Harness::Agy => parsed.agy(&record),
                }
                for item in &parsed.items[previous_len..] {
                    if item.role == Role::User && !item.injected && !item.text.trim().is_empty() {
                        parsed.turn_start = Some(start);
                        parsed.turn_has_answer = false;
                        parsed.last_turn_answer = None;
                    } else if item.role == Role::Assistant
                        && !item.injected
                        && !item.text.trim().is_empty()
                    {
                        parsed.turn_has_answer = true;
                        parsed.last_turn_answer = Some(item.text.clone());
                    } else if item.role == Role::Tool {
                        parsed.turn_has_answer = false;
                        parsed.last_turn_answer = None;
                    }
                }
                let has_tool_call = match harness {
                    Harness::ClaudeCode => record
                        .pointer("/message/content")
                        .and_then(Value::as_array)
                        .is_some_and(|blocks| {
                            blocks.iter().any(|block| {
                                block.get("type").and_then(Value::as_str) == Some("tool_use")
                            })
                        }),
                    Harness::Codex => matches!(
                        record.pointer("/payload/type").and_then(Value::as_str),
                        Some("function_call" | "custom_tool_call")
                    ),
                    Harness::Agy => record
                        .get("tool_calls")
                        .and_then(Value::as_array)
                        .is_some_and(|calls| !calls.is_empty()),
                };
                if has_tool_call {
                    parsed.turn_has_answer = false;
                    parsed.last_turn_answer = None;
                }
            }
        }
    }
    parsed.complete_offset = parsed
        .pending
        .values()
        .map(|call| call.offset)
        .min()
        .unwrap_or(position);
    if !parsed.turn_has_answer
        && let Some(turn_start) = parsed.turn_start
    {
        parsed.complete_offset = parsed.complete_offset.min(turn_start);
    }
    mark_recalled_items(&mut parsed.items);
    Ok(parsed)
}
