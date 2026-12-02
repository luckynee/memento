use crate::cross_harness::recall::{is_recall_command, is_recall_tool};
use crate::cross_harness::transcript::{CodexFork, Transcript, item, text_content, timestamp};
use memento_core::protocol::Role;
use serde_json::{Value, json};
use std::path::PathBuf;
#[cfg(test)]
mod tests;

fn js_string(source: &str, start: usize) -> Option<(String, usize)> {
    let quote = source[start..].chars().next()?;
    if !matches!(quote, '\'' | '"' | '`') {
        return None;
    }
    let mut text = String::new();
    let mut escaped = false;
    let mut chars = source[start + quote.len_utf8()..].char_indices();
    while let Some((offset, character)) = chars.next() {
        if escaped {
            match character {
                'n' => text.push('\n'),
                'r' => text.push('\r'),
                't' => text.push('\t'),
                'b' => text.push('\u{0008}'),
                'f' => text.push('\u{000c}'),
                'v' => text.push('\u{000b}'),
                '0' => text.push('\0'),
                '\n' => {}
                '\r' => {
                    if chars.clone().next().is_some_and(|(_, next)| next == '\n') {
                        chars.next();
                    }
                }
                _ => text.push(character),
            }
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else if character == quote {
            return Some((text, start + quote.len_utf8() + offset + quote.len_utf8()));
        } else if quote == '`'
            && character == '$'
            && chars.clone().next().is_some_and(|(_, next)| next == '{')
        {
            return None;
        } else {
            text.push(character);
        }
    }
    None
}

fn js_quoted_end(source: &str, start: usize) -> Option<usize> {
    let quote = source[start..].chars().next()?;
    if !matches!(quote, '\'' | '"' | '`') {
        return None;
    }
    let mut escaped = false;
    for (offset, character) in source[start + quote.len_utf8()..].char_indices() {
        if escaped {
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else if character == quote {
            return Some(start + quote.len_utf8() + offset + quote.len_utf8());
        }
    }
    None
}

fn js_space_and_comments(source: &str, mut position: usize) -> usize {
    while position < source.len() {
        let tail = &source[position..];
        if let Some(character) = tail
            .chars()
            .next()
            .filter(|character| character.is_whitespace())
        {
            position += character.len_utf8();
        } else if tail.starts_with("//") {
            position += tail.find('\n').unwrap_or(tail.len());
        } else if tail.starts_with("/*") {
            position += tail.find("*/").map_or(tail.len(), |end| end + 2);
        } else {
            break;
        }
    }
    position
}

fn js_identifier_start(character: char) -> bool {
    character.is_ascii_alphabetic() || matches!(character, '_' | '$')
}

fn js_identifier_part(character: char) -> bool {
    js_identifier_start(character) || character.is_ascii_digit()
}

fn js_identifier_end(source: &str, start: usize) -> usize {
    let mut end = start;
    for (offset, character) in source[start..].char_indices() {
        if !js_identifier_part(character) {
            break;
        }
        end = start + offset + character.len_utf8();
    }
    end
}

struct JsToolCall<'a> {
    name: &'a str,
    arguments_start: usize,
}

fn js_tool_calls(source: &str) -> Vec<JsToolCall<'_>> {
    let mut calls = Vec::new();
    let mut position = 0;
    let mut previous = None;
    while position < source.len() {
        position = js_space_and_comments(source, position);
        let Some(character) = source[position..].chars().next() else {
            break;
        };
        if matches!(character, '\'' | '"' | '`') {
            position = js_quoted_end(source, position).unwrap_or(source.len());
            previous = Some(character);
        } else if js_identifier_start(character) {
            let end = js_identifier_end(source, position);
            if &source[position..end] == "tools" && previous != Some('.') {
                let dot = js_space_and_comments(source, end);
                if source[dot..].starts_with('.') {
                    let name_start = js_space_and_comments(source, dot + 1);
                    if source[name_start..]
                        .chars()
                        .next()
                        .is_some_and(js_identifier_start)
                    {
                        let name_end = js_identifier_end(source, name_start);
                        let open = js_space_and_comments(source, name_end);
                        if source[open..].starts_with('(') {
                            calls.push(JsToolCall {
                                name: &source[name_start..name_end],
                                arguments_start: open + 1,
                            });
                        }
                    }
                }
            }
            position = end;
            previous = Some(character);
        } else {
            position += character.len_utf8();
            previous = Some(character);
        }
    }
    calls
}

fn js_call_end(source: &str, start: usize) -> usize {
    let mut depth = 1_usize;
    let mut position = start;
    while position < source.len() {
        position = js_space_and_comments(source, position);
        let Some(character) = source[position..].chars().next() else {
            break;
        };
        if matches!(character, '\'' | '"' | '`') {
            position = js_quoted_end(source, position).unwrap_or(source.len());
        } else {
            position += character.len_utf8();
            if character == '(' {
                depth += 1;
            } else if character == ')' {
                depth -= 1;
                if depth == 0 {
                    return position - 1;
                }
            }
        }
    }
    source.len()
}

fn js_literal_expression(source: &str, start: usize, terminators: &[char]) -> Option<String> {
    let start = js_space_and_comments(source, start);
    let (text, end) = js_string(source, start)?;
    let end = js_space_and_comments(source, end);
    if source[end..]
        .chars()
        .next()
        .is_none_or(|character| terminators.contains(&character))
    {
        Some(text)
    } else {
        None
    }
}

fn js_command(source: &str, start: usize) -> Option<String> {
    let end = js_call_end(source, start);
    let arguments = &source[start..end];
    let mut position = js_space_and_comments(arguments, 0);
    if !arguments[position..].starts_with('{') {
        return None;
    }
    position += 1;
    let mut delimiters = vec!['}'];
    let mut expect_key = true;
    while position < arguments.len() {
        position = js_space_and_comments(arguments, position);
        let Some(character) = arguments[position..].chars().next() else {
            break;
        };
        if delimiters.len() == 1 && expect_key {
            let (name, next) = if matches!(character, '\'' | '"' | '`') {
                let next = js_quoted_end(arguments, position)?;
                (js_string(arguments, position).map(|(name, _)| name), next)
            } else if js_identifier_start(character) {
                let next = js_identifier_end(arguments, position);
                (Some(arguments[position..next].to_string()), next)
            } else {
                (None, position + character.len_utf8())
            };
            let colon = js_space_and_comments(arguments, next);
            if name.as_deref() == Some("cmd") && arguments[colon..].starts_with(':') {
                return js_literal_expression(arguments, colon + 1, &[',', '}']);
            }
            if name.is_some() {
                position = next;
                expect_key = false;
                continue;
            }
            if character != ',' {
                expect_key = false;
            }
        }
        if matches!(character, '\'' | '"' | '`') {
            position = js_quoted_end(arguments, position)?;
            continue;
        }
        match character {
            '{' => delimiters.push('}'),
            '[' => delimiters.push(']'),
            '(' => delimiters.push(')'),
            '}' | ']' | ')' => {
                if delimiters.pop() != Some(character) || delimiters.is_empty() {
                    break;
                }
            }
            ',' if delimiters.len() == 1 => expect_key = true,
            _ => {}
        }
        position += character.len_utf8();
    }
    None
}

pub(crate) fn codex_exec(script: &str) -> (String, Value) {
    let calls = js_tool_calls(script);
    let fallback = || format!("exec {}", script.chars().take(1000).collect::<String>());
    if let Some(call) = calls.iter().find(|call| is_recall_tool(call.name)) {
        return (call.name.to_string(), json!({}));
    }
    if let Some(call) = calls.iter().find(|call| {
        call.name == "exec_command"
            && js_command(script, call.arguments_start)
                .is_some_and(|command| is_recall_command(&command))
    }) {
        let command = js_command(script, call.arguments_start).unwrap_or_else(fallback);
        return ("bash".to_string(), json!({"command": command}));
    }
    if let Some(call) = calls.iter().find(|call| call.name == "exec_command") {
        let command = js_command(script, call.arguments_start).unwrap_or_else(fallback);
        return ("bash".to_string(), json!({"command": command}));
    }
    if let Some(start) = script.find("*** Begin Patch") {
        let patch = &script[start..];
        let end = patch
            .find("*** End Patch")
            .map_or(patch.len(), |index| index + "*** End Patch".len());
        return (
            "apply_patch".to_string(),
            json!({"patchText": &patch[..end]}),
        );
    }
    if calls
        .iter()
        .any(|call| call.name != "web__run" && !call.name.starts_with("mcp__"))
    {
        return ("bash".to_string(), json!({"command": fallback()}));
    }
    if let Some(call) = calls.iter().find(|call| call.name == "web__run") {
        let end = js_call_end(script, call.arguments_start);
        let query = js_literal_expression(&script[..end], call.arguments_start, &[','])
            .unwrap_or_else(|| "web".to_string());
        return ("websearch".to_string(), json!({"query": query}));
    }
    ("exec".to_string(), json!({}))
}

fn codex_tool(name: &str, input: &Value) -> (String, Value) {
    match name {
        "exec" => codex_exec(input.as_str().unwrap_or_default()),
        "shell" | "exec_command" | "local_shell" => {
            let command = input
                .get("command")
                .or_else(|| input.get("cmd"))
                .map(|value| match value {
                    Value::Array(parts) => parts
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" "),
                    Value::String(text) => text.clone(),
                    _ => String::new(),
                })
                .unwrap_or_default();
            ("bash".to_string(), json!({"command": command}))
        }
        "apply_patch" => {
            let patch = input
                .as_str()
                .or_else(|| input.get("input").and_then(Value::as_str))
                .unwrap_or_default();
            ("apply_patch".to_string(), json!({"input": patch}))
        }
        "update_plan" => {
            let todos: Vec<Value> = input
                .get("plan")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|entry| json!({"content":entry.get("step"),"status":entry.get("status")}))
                .collect();
            ("todowrite".to_string(), json!({"todos": todos}))
        }
        _ => (name.to_lowercase(), input.clone()),
    }
}

fn codex_exit_code(text: &str) -> Option<i64> {
    text.lines().find_map(|line| {
        let line = line.trim();
        let code = line
            .strip_prefix("Process exited with code ")
            .or_else(|| line.strip_prefix("Exit code:"))?;
        code.trim().parse().ok()
    })
}

fn strip_codex_envelope(text: &str) -> &str {
    let Some((first, rest)) = text.split_once('\n') else {
        return text;
    };
    if first.trim() != "Script completed" {
        return text;
    }
    let Some((wall_time, rest)) = rest.split_once('\n') else {
        return text;
    };
    if !wall_time.trim().starts_with("Wall time ") {
        return text;
    }
    let Some((heading, output)) = rest.split_once('\n') else {
        return text;
    };
    if heading.trim() != "Output:" {
        return text;
    }
    output.strip_prefix('\n').unwrap_or(output)
}

fn codex_output(raw: &Value) -> (String, bool) {
    let text = text_content(raw);
    let parsed = match raw {
        Value::Object(_) => Some(raw.clone()),
        _ => serde_json::from_str::<Value>(&text).ok(),
    };
    let code = parsed
        .as_ref()
        .and_then(|value| {
            value
                .get("exit_code")
                .or_else(|| value.pointer("/metadata/exit_code"))
        })
        .and_then(Value::as_i64)
        .or_else(|| codex_exit_code(&text));
    let output = parsed
        .as_ref()
        .and_then(|value| value.get("output"))
        .and_then(Value::as_str)
        .unwrap_or(&text);
    let mut output = strip_codex_envelope(output).to_string();
    if let Some(code) = code.filter(|code| *code != 0)
        && codex_exit_code(&output) != Some(code)
    {
        output = format!("Exit code: {code}\n{output}");
    }
    (output, code.is_none_or(|code| code == 0))
}

impl Transcript {
    pub(crate) fn codex(&mut self, record: &Value, offset: u64) {
        let Some(kind) = record.get("type").and_then(Value::as_str) else {
            return;
        };
        let payload = record.get("payload").unwrap_or(&Value::Null);
        if kind == "session_meta" {
            if let (Some(id), Some(parent), Some(cutoff)) = (
                payload.get("id").and_then(Value::as_str),
                payload.get("forked_from_id").and_then(Value::as_str),
                payload
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .and_then(|value| value.parse().ok())
                    .or_else(|| timestamp(record)),
            ) && !parent.trim().is_empty()
                && parent != id
            {
                self.codex_forks.entry(id.to_owned()).or_insert(CodexFork {
                    parent: parent.to_owned(),
                    cutoff,
                });
            }
            if self.session.is_none() {
                self.session = payload
                    .get("id")
                    .or_else(|| payload.get("session_id"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
            if self.cwd.is_none() {
                self.cwd = payload
                    .get("cwd")
                    .and_then(Value::as_str)
                    .map(PathBuf::from);
            }
            return;
        }
        if kind == "turn_context" {
            if self.cwd.is_none() {
                self.cwd = payload
                    .get("cwd")
                    .and_then(Value::as_str)
                    .map(PathBuf::from);
            }
            return;
        }
        if kind != "response_item" {
            return;
        }
        let Some(ts) = timestamp(record) else { return };
        let source = format!("codex:{offset}");
        match payload.get("type").and_then(Value::as_str) {
            Some("message") => {
                let role = payload
                    .get("role")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let text = text_content(payload.get("content").unwrap_or(&Value::Null));
                if text.is_empty() {
                    return;
                }
                let injected = matches!(role, "developer" | "system")
                    || text.starts_with("<environment_context>")
                    || text.starts_with("<user_instructions>");
                let role = match role {
                    "user" | "developer" | "system" => Role::User,
                    "assistant" => Role::Assistant,
                    _ => return,
                };
                if role == Role::User && !injected {
                    self.pending.clear();
                }
                self.items.push(item(source, ts, role, text, injected));
            }
            Some("function_call" | "custom_tool_call") => {
                let (Some(id), Some(name)) = (
                    payload.get("call_id").and_then(Value::as_str),
                    payload.get("name").and_then(Value::as_str),
                ) else {
                    return;
                };
                let raw = payload
                    .get("arguments")
                    .or_else(|| payload.get("input"))
                    .unwrap_or(&Value::Null);
                let input = if name == "exec" {
                    raw.clone()
                } else {
                    raw.as_str()
                        .and_then(|text| serde_json::from_str::<Value>(text).ok())
                        .unwrap_or_else(|| raw.clone())
                };
                let (name, input) = codex_tool(name, &input);
                self.call(
                    id,
                    offset,
                    item(
                        format!("{source}:tool:{id}"),
                        ts,
                        Role::Tool,
                        String::new(),
                        false,
                    ),
                    name,
                    input,
                );
            }
            Some("function_call_output" | "custom_tool_call_output") => {
                let Some(id) = payload.get("call_id").and_then(Value::as_str) else {
                    return;
                };
                let raw = payload.get("output").unwrap_or(&Value::Null);
                let (output, ok) = codex_output(raw);
                self.result(id, output, ok);
            }
            _ => {}
        }
    }
}
