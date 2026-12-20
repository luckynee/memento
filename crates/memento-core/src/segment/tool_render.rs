use serde_json::Value;

use crate::protocol::{IngestItem, Kind, Role, ToolCall};

use super::{SegmentPolicy, classify::detect_user_kind, scaffold::strip_scaffolding};

pub(crate) fn command_exit_header(line: &str) -> Option<&str> {
    let line = line.trim();
    if line == "Exit status: failed" {
        return Some(line);
    }
    let lowercase = line.to_ascii_lowercase();
    let value = lowercase
        .strip_prefix("process exited with code ")
        .or_else(|| lowercase.strip_prefix("exit code:"))
        .or_else(|| lowercase.strip_prefix("exit code "))?;
    value.trim().parse::<i64>().ok().map(|_| line)
}

pub(super) fn reports_nonzero_exit(output: &str) -> bool {
    output.lines().any(|line| {
        command_exit_header(line).is_some_and(|header| {
            header == "Exit status: failed"
                || header
                    .rsplit(|character: char| character == ':' || character.is_whitespace())
                    .next()
                    .and_then(|code| code.trim().parse::<i64>().ok())
                    .is_some_and(|code| code != 0)
        })
    })
}

fn shell_file_paths(command: &str) -> Option<Vec<String>> {
    if command.chars().any(|character| {
        matches!(
            character,
            '|' | '>'
                | '<'
                | ';'
                | '&'
                | '`'
                | '$'
                | '\n'
                | '\r'
                | '('
                | ')'
                | '*'
                | '?'
                | '['
                | ']'
                | '{'
                | '}'
                | '\\'
                | '#'
        )
    }) {
        return None;
    }
    let words = shell_words(command)?;
    let (program, arguments) = words.split_first()?;
    let program = program.as_str();
    if !is_file_view_program(program) {
        return None;
    }
    let (paths, sed_expression, skip_option_value) = file_view_arguments(program, arguments)?;
    if program == "sed" && !arguments.iter().any(|argument| argument == "-n") {
        return None;
    }
    (!paths.is_empty() && sed_expression && !skip_option_value).then_some(paths)
}

fn shell_words(command: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    for character in command.chars() {
        match (quote, character) {
            (Some(expected), found) if expected == found => quote = None,
            (Some(_), _) => word.push(character),
            (None, '\'' | '"') => quote = Some(character),
            (None, character) if character.is_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            (None, _) => word.push(character),
        }
    }
    if quote.is_some() {
        return None;
    }
    if !word.is_empty() {
        words.push(word);
    }
    Some(words)
}

fn is_file_view_program(program: &str) -> bool {
    matches!(
        program,
        "cat" | "head" | "tail" | "nl" | "less" | "more" | "bat" | "sed"
    )
}

fn file_view_arguments(program: &str, arguments: &[String]) -> Option<(Vec<String>, bool, bool)> {
    let mut paths = Vec::new();
    let mut end_options = false;
    let mut sed_expression = program != "sed";
    let mut skip_option_value = false;
    for argument in arguments {
        if skip_option_value {
            if argument.is_empty() {
                return None;
            }
            skip_option_value = false;
            continue;
        }
        if !end_options && argument == "--" {
            end_options = true;
            continue;
        }
        if !end_options && argument.starts_with('-') {
            let safe = match program {
                "cat" => matches!(
                    argument.as_str(),
                    "-A" | "-b"
                        | "-e"
                        | "-E"
                        | "-n"
                        | "-s"
                        | "-t"
                        | "-T"
                        | "-u"
                        | "-v"
                        | "--number"
                        | "--number-nonblank"
                        | "--squeeze-blank"
                        | "--show-all"
                        | "--show-ends"
                        | "--show-tabs"
                        | "--show-nonprinting"
                ),
                "head" | "tail" => {
                    if matches!(argument.as_str(), "-n" | "-c" | "--lines" | "--bytes") {
                        skip_option_value = true;
                        true
                    } else {
                        matches!(
                            argument.as_str(),
                            "-q" | "-v" | "--quiet" | "--silent" | "--verbose"
                        ) || argument[1..].bytes().all(|byte| byte.is_ascii_digit())
                            || argument
                                .strip_prefix("-n")
                                .or_else(|| argument.strip_prefix("-c"))
                                .is_some_and(|value| {
                                    !value.is_empty()
                                        && value.bytes().all(|byte| byte.is_ascii_digit())
                                })
                            || argument
                                .strip_prefix("--lines=")
                                .or_else(|| argument.strip_prefix("--bytes="))
                                .is_some_and(|value| {
                                    !value.is_empty()
                                        && value.bytes().all(|byte| byte.is_ascii_digit())
                                })
                    }
                }
                "nl" => {
                    if matches!(
                        argument.as_str(),
                        "-b" | "-d" | "-f" | "-h" | "-i" | "-l" | "-n" | "-s" | "-v" | "-w"
                    ) {
                        skip_option_value = true;
                        true
                    } else {
                        matches!(argument.as_str(), "-p" | "--no-renumber")
                            || ["-b", "-d", "-f", "-h", "-i", "-l", "-n", "-s", "-v", "-w"]
                                .iter()
                                .any(|prefix| {
                                    argument
                                        .strip_prefix(prefix)
                                        .is_some_and(|value| !value.is_empty())
                                })
                    }
                }
                "less" => matches!(argument.as_str(), "-F" | "-R" | "-S" | "-X" | "-N" | "-n"),
                "more" => matches!(argument.as_str(), "-d" | "-f" | "-p" | "-c" | "-s" | "-u"),
                "bat" => matches!(
                    argument.as_str(),
                    "-n" | "-p" | "--plain" | "--paging=never" | "--color=never"
                ),
                "sed" => argument == "-n",
                _ => false,
            };
            if !safe {
                return None;
            }
            continue;
        }
        if !sed_expression {
            let expression = argument.strip_suffix('p')?;
            if expression.is_empty()
                || !expression
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || matches!(byte, b',' | b'$'))
            {
                return None;
            }
            sed_expression = true;
            continue;
        }
        if argument == "-" {
            return None;
        }
        paths.push(argument.clone());
    }
    Some((paths, sed_expression, skip_option_value))
}

pub(super) struct RenderedItem {
    pub(super) kind: Kind,
    pub(super) text: String,
    pub(super) tool: Option<String>,
    pub(super) path: Option<String>,
    pub(super) paths: Vec<String>,
}

pub(super) fn render_item(item: &IngestItem, policy: &SegmentPolicy) -> Option<RenderedItem> {
    match item.role {
        Role::User => {
            let text = strip_scaffolding(&item.text, policy);
            Some(RenderedItem {
                kind: match item.kind_hint {
                    Some(kind @ (Kind::Decision | Kind::Constraint)) => kind,
                    Some(_) => Kind::UserRequest,
                    None => detect_user_kind(&text).unwrap_or(Kind::UserRequest),
                },
                text,
                tool: None,
                path: None,
                paths: Vec::new(),
            })
        }
        Role::Assistant => Some(RenderedItem {
            kind: if item.reasoning {
                Kind::Reasoning
            } else {
                match item.kind_hint {
                    Some(kind @ (Kind::Decision | Kind::Constraint | Kind::Task)) => kind,
                    _ => Kind::AssistantNote,
                }
            },
            text: strip_scaffolding(&item.text, policy),
            tool: None,
            path: None,
            paths: Vec::new(),
        }),
        Role::Tool => render_tool(item.tool.as_ref()?, policy),
    }
}

fn render_tool(tool: &ToolCall, policy: &SegmentPolicy) -> Option<RenderedItem> {
    let name = tool.name.to_lowercase();
    if policy.ignored_tools.contains(&name) {
        return None;
    }
    if name == "question" {
        let text = render_question_answers(&tool.input, tool.output.as_deref()?);
        return (!text.is_empty()).then_some(RenderedItem {
            kind: Kind::UserRequest,
            text,
            tool: Some(tool.name.clone()),
            path: None,
            paths: Vec::new(),
        });
    }
    let paths = tool_paths(&name, &tool.input);
    let path = paths.first().cloned();
    let (kind, text) = if policy.edit_tools.contains(&name) {
        let input = truncate_prefix(&render_edit_body(&tool.input), policy.edit_input_max_chars);
        (
            Kind::FileChange,
            format!("{} {}\n{}", tool.name, paths.join(", "), input),
        )
    } else if policy.shell_tools.contains(&name) {
        let command = tool
            .input
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or("");
        if policy
            .self_command_prefixes
            .iter()
            .any(|prefix| command.trim_start().starts_with(prefix))
        {
            return None;
        }
        if let Some(paths) = shell_file_paths(command) {
            return Some(RenderedItem {
                kind: Kind::FileRef,
                text: format!("{} {}", tool.name, paths.join(", ")),
                tool: Some(tool.name.clone()),
                path: paths.first().cloned(),
                paths,
            });
        }
        let original_output = tool.output.as_deref().unwrap_or_default();
        let succeeded = tool.ok && !reports_nonzero_exit(original_output);
        let output_limit = if succeeded {
            policy.successful_output_max_chars
        } else {
            policy.failed_output_max_chars
        };
        let mut output = tool
            .output
            .as_deref()
            .map(|output| truncate_output(output, output_limit))
            .unwrap_or_default();
        if !succeeded
            && !output
                .lines()
                .any(|line| command_exit_header(line).is_some())
        {
            let header = original_output
                .lines()
                .find_map(command_exit_header)
                .unwrap_or("Exit status: failed");
            output = if output.is_empty() {
                header.to_string()
            } else {
                format!("{header}\n{output}")
            };
        }
        let text = if output.is_empty() {
            truncate_prefix(command, policy.command_max_chars)
        } else if command.is_empty() {
            output
        } else {
            format!(
                "{}\n{output}",
                truncate_prefix(command, policy.command_max_chars)
            )
        };
        (Kind::Command, text)
    } else if policy.read_tools.contains(&name) {
        let target = render_read_target(&name, tool, path.as_deref());
        let text = match requested_read_range(&name, tool) {
            Some(range) => format!("{target} ({range})"),
            None => target,
        };
        (Kind::FileRef, text)
    } else if policy.todo_tools.contains(&name) {
        let text = tool
            .input
            .get("todos")
            .and_then(Value::as_array)
            .map(|todos| {
                todos
                    .iter()
                    .filter_map(|todo| {
                        let content = todo.get("content")?.as_str()?;
                        let status = todo.get("status")?.as_str()?;
                        Some(format!("- [{status}] {content}"))
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        (Kind::Task, text)
    } else if policy.subagent_tools.contains(&name) {
        let output = tool
            .output
            .as_deref()
            .filter(|output| !output.trim().is_empty())?;
        if is_background_launch_acknowledgement(output) {
            return None;
        }
        (
            Kind::AssistantNote,
            format!(
                "{}\n{}",
                tool.name,
                truncate_prefix(output, policy.subagent_output_max_chars)
            ),
        )
    } else {
        return None;
    };
    Some(RenderedItem {
        kind,
        text,
        tool: Some(tool.name.clone()),
        path,
        paths,
    })
}

fn requested_read_range(name: &str, tool: &ToolCall) -> Option<String> {
    if name != "read" || !tool.ok || !has_read_file_target(&tool.input) {
        return None;
    }
    let start = read_range_field(&tool.input, "offset")?;
    let count = read_range_field(&tool.input, "limit")?;
    match (start, count) {
        (Some(start), Some(count)) => {
            let end = start.checked_add(count.checked_sub(1)?)?;
            Some(if start == end {
                format!("requested line {start}")
            } else {
                format!("requested lines {start}-{end}")
            })
        }
        (Some(start), None) => Some(format!("requested start line {start}")),
        (None, Some(1)) => Some("requested first line".to_owned()),
        (None, Some(count)) => Some(format!("requested first {count} lines")),
        (None, None) => None,
    }
}

fn render_read_target(name: &str, tool: &ToolCall, path: Option<&str>) -> String {
    if matches!(name, "grep" | "glob")
        && let Some(pattern) = tool.input.get("pattern").and_then(Value::as_str)
        && !pattern.trim().is_empty()
    {
        return match path {
            Some(path) => format!("{} \"{pattern}\" in {path}", tool.name),
            None => format!("{} \"{pattern}\"", tool.name),
        };
    }
    format!("{} {}", tool.name, path.unwrap_or(""))
}

fn has_read_file_target(input: &Value) -> bool {
    ["filePath", "path", "file"]
        .iter()
        .find_map(|key| input.get(key).and_then(Value::as_str))
        .is_some_and(|path| !path.trim().is_empty())
}

fn read_range_field(input: &Value, key: &str) -> Option<Option<u32>> {
    match input.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(value) => value
            .as_u64()
            .filter(|number| *number > 0)
            .and_then(|number| u32::try_from(number).ok())
            .map(Some),
    }
}

fn render_question_answers(input: &Value, output: &str) -> String {
    if !output
        .trim_start()
        .starts_with("User has answered your questions:")
    {
        return String::new();
    }
    let Some(questions) = input.get("questions").and_then(Value::as_array) else {
        return String::new();
    };
    let mut rendered = Vec::new();
    for question in questions {
        let Some(question_text) = question.get("question").and_then(Value::as_str) else {
            continue;
        };
        let Some(answer) = answer_for_question(output, question_text) else {
            continue;
        };
        rendered.push(format!("Q: {}\nA: {}", question_text.trim(), answer));
    }
    rendered.join("\n")
}

fn answer_for_question(output: &str, question: &str) -> Option<String> {
    let marker = format!("\"{question}\"=");
    let start = output.find(&marker)? + marker.len();
    let tail = &output[start..];
    let end = tail
        .find("\", \"")
        .or_else(|| tail.find("\". You can now continue with the user's answers in mind."))
        .unwrap_or(tail.len());
    let answer = tail[..end].trim().trim_matches('"').to_owned();
    (!answer.is_empty()).then_some(answer)
}

fn is_background_launch_acknowledgement(output: &str) -> bool {
    let output = output.trim();
    let Some((session_id, remainder)) = output
        .strip_prefix("The subagent is working in the background (sessionID: ")
        .and_then(|value| value.split_once("). "))
    else {
        return false;
    };
    !session_id.is_empty()
        && (remainder == "You will be notified when it completes."
        || (remainder.starts_with("You will receive a <background-result")
            && remainder.contains(" message when it goes idle, and again after each later round of work.")
            && remainder.contains("\nDO NOT sleep, poll, proactively check on its progress, or duplicate this subagent's work.")
            && remainder.contains("\nTo send it follow-ups or change its instructions while it runs, call subagent again with this sessionID.")
            && remainder.contains("\nWork on non-overlapping tasks, or briefly tell the user what you launched and end your response.")
            && !remainder.contains("\n<report>")
            && !remainder.is_empty()))
}

fn render_edit_body(input: &Value) -> String {
    if let Some(patch) = ["patchText", "patch", "diff", "input"]
        .iter()
        .find_map(|key| input.get(key).and_then(Value::as_str))
    {
        return patch.to_owned();
    }
    if let (Some(old), Some(new)) = (
        input.get("oldString").and_then(Value::as_str),
        input.get("newString").and_then(Value::as_str),
    ) {
        return format!("--- old\n{old}\n+++ new\n{new}");
    }
    if let Some(content) = input.get("content").and_then(Value::as_str) {
        return content.to_owned();
    }
    input.to_string()
}

fn tool_paths(name: &str, input: &Value) -> Vec<String> {
    let keys: &[&str] = match name {
        "webfetch" => &["url"],
        "websearch" => &["query"],
        "grep" | "glob" => &["filePath", "path", "file"],
        _ => &["filePath", "path", "file", "pattern"],
    };
    let mut paths: Vec<String> = keys
        .iter()
        .find_map(|key| input.get(key).and_then(Value::as_str))
        .map(str::to_owned)
        .into_iter()
        .collect();
    if name == "webfetch" || name == "websearch" {
        return paths;
    }
    for key in ["patch", "patchText", "diff", "input"] {
        if let Some(patch) = input.get(key).and_then(Value::as_str) {
            for line in patch.lines() {
                let path = [
                    "*** Add File: ",
                    "*** Update File: ",
                    "*** Delete File: ",
                    "*** Move to: ",
                    "+++ b/",
                ]
                .iter()
                .find_map(|prefix| line.strip_prefix(prefix));
                if let Some(path) = path.filter(|path| !path.is_empty())
                    && !paths.iter().any(|existing| existing == path)
                {
                    paths.push(path.to_owned());
                }
            }
        }
    }
    paths
}

pub(super) fn truncate_prefix(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    let prefix: String = text.chars().take(max_chars).collect();
    format!("{prefix}...[truncated {} chars]", count - max_chars)
}

fn truncate_output(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    let head_chars = max_chars / 2;
    let tail_chars = max_chars - head_chars;
    let omitted_chars = count - max_chars;
    let head: String = text.chars().take(head_chars).collect();
    let tail: String = text.chars().skip(count - tail_chars).collect();
    format!("{head}\n...[{omitted_chars} chars omitted]...\n{tail}")
}
