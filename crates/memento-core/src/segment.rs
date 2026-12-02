use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde_json::Value;
use uuid::Uuid;

use crate::chunk::chunk_text;
use crate::ids::point_id;
use crate::key::normalize_key;
use crate::protocol::{IngestItem, IngestRequest, Kind, Role, ToolCall};

#[derive(Debug, Clone)]
pub struct SegmentPolicy {
    pub scaffold_strip_tags: HashSet<String>,
    pub scaffold_unwrap_tags: HashSet<String>,
    pub ignored_tools: HashSet<String>,
    pub self_command_prefixes: Vec<String>,
    pub edit_tools: HashSet<String>,
    pub shell_tools: HashSet<String>,
    pub read_tools: HashSet<String>,
    pub todo_tools: HashSet<String>,
    pub subagent_tools: HashSet<String>,
    pub edit_input_max_chars: usize,
    pub failed_output_max_chars: usize,
    pub successful_output_max_chars: usize,
    pub subagent_output_max_chars: usize,
    pub chunk_max_chars: usize,
    pub chunk_overlap_chars: usize,
}

impl Default for SegmentPolicy {
    fn default() -> Self {
        Self {
            scaffold_strip_tags: tool_set(&[
                "system-reminder",
                "skill_content",
                "environment_context",
                "user_instructions",
                "command-message",
                "command-name",
                "local-command-stdout",
                "local-command-stderr",
                "local-command-caveat",
                "subagent",
                "memento-digest",
                "memento-memory",
                "memento-continuation",
            ]),
            scaffold_unwrap_tags: tool_set(&["command-args"]),
            ignored_tools: tool_set(&[
                "skill",
                "memory_search",
                "memory_note",
                "question",
                "execute",
            ]),
            self_command_prefixes: vec!["memento ".into(), "mementod ".into()],
            edit_tools: tool_set(&["edit", "write", "patch", "apply_patch", "multiedit"]),
            shell_tools: tool_set(&["bash", "shell"]),
            read_tools: tool_set(&["read", "grep", "glob", "list", "webfetch", "websearch"]),
            todo_tools: tool_set(&["todowrite"]),
            subagent_tools: tool_set(&["task", "subagent"]),
            edit_input_max_chars: 2000,
            failed_output_max_chars: 1000,
            successful_output_max_chars: 400,
            subagent_output_max_chars: 2000,
            chunk_max_chars: 1000,
            chunk_overlap_chars: 150,
        }
    }
}

fn tool_set(names: &[&str]) -> HashSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

struct ScaffoldTag<'a> {
    name: &'a str,
    closing: bool,
    end: usize,
}

fn scaffold_tag(text: &str, start: usize) -> Option<ScaffoldTag<'_>> {
    let rest = text.get(start + 1..)?;
    let (closing, rest) = match rest.strip_prefix('/') {
        Some(rest) => (true, rest),
        None => (false, rest),
    };
    let name_end = rest
        .bytes()
        .position(|byte| !byte.is_ascii_alphanumeric() && byte != b'-' && byte != b'_')
        .unwrap_or(rest.len());
    if name_end == 0 {
        return None;
    }
    let name = &rest[..name_end];
    let after_name = &rest[name_end..];
    if !after_name.starts_with('>') && !after_name.starts_with(char::is_whitespace) {
        return None;
    }
    let mut quote = None;
    for (offset, character) in after_name.char_indices() {
        match (quote, character) {
            (Some(expected), found) if expected == found => quote = None,
            (None, '\'' | '"') => quote = Some(character),
            (None, '>') => {
                let end = text.len() - after_name.len() + offset + 1;
                return Some(ScaffoldTag { name, closing, end });
            }
            _ => {}
        }
    }
    None
}

pub(crate) fn strip_scaffolding(text: &str, policy: &SegmentPolicy) -> String {
    let mut output = String::new();
    let mut position = 0;
    let mut tags = Vec::new();
    while let Some(relative) = text[position..].find('<') {
        let start = position + relative;
        if let Some(tag) = scaffold_tag(text, start) {
            position = tag.end;
            tags.push((start, tag));
        } else {
            position = start + 1;
        }
    }
    let mut matching_ends = vec![None; tags.len()];
    let mut openings = std::collections::HashMap::<String, Vec<usize>>::new();
    for (index, (_, tag)) in tags.iter().enumerate() {
        let name = tag.name.to_ascii_lowercase();
        if policy.scaffold_strip_tags.contains(&name) {
            if tag.closing {
                if let Some(opening) = openings.get_mut(&name).and_then(Vec::pop) {
                    matching_ends[opening] = Some(tag.end);
                }
            } else {
                openings.entry(name).or_default().push(index);
            }
        }
    }
    position = 0;
    for (index, (start, tag)) in tags.iter().enumerate() {
        if *start < position {
            continue;
        }
        output.push_str(&text[position..*start]);
        let name = tag.name.to_ascii_lowercase();
        if let Some(end) = matching_ends[index] {
            position = end;
        } else {
            if !policy.scaffold_unwrap_tags.contains(&name)
                || policy.scaffold_strip_tags.contains(&name)
            {
                output.push_str(&text[*start..tag.end]);
            }
            position = tag.end;
        }
    }
    output.push_str(&text[position..]);
    if output == text {
        output
    } else {
        output.trim().to_string()
    }
}

pub fn strip_default_scaffolding(text: &str) -> String {
    strip_scaffolding(text, &SegmentPolicy::default())
}

fn classification_prose(text: &str) -> String {
    let mut prose = String::new();
    let mut fence: Option<char> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some(marker) = trimmed.chars().next().filter(|c| *c == '`' || *c == '~')
            && trimmed.chars().take_while(|c| *c == marker).count() >= 3
        {
            if fence == Some(marker) {
                fence = None;
            } else if fence.is_none() {
                fence = Some(marker);
            }
            continue;
        }
        if fence.is_some()
            || trimmed.starts_with('>')
            || line.starts_with("    ")
            || line.starts_with('\t')
        {
            continue;
        }
        let mut quote = None;
        let mut inline_code = false;
        for character in line.chars() {
            if character == '`' && quote.is_none() {
                inline_code = !inline_code;
                prose.push(' ');
            } else if !inline_code && matches!(character, '"' | '“' | '”') {
                quote = if quote.is_some() {
                    None
                } else {
                    Some(character)
                };
                prose.push(' ');
            } else if !inline_code && quote.is_none() {
                prose.push(character);
            } else {
                prose.push(' ');
            }
        }
        prose.push('\n');
    }
    prose
}

fn is_recall_framing(text: &str) -> bool {
    [
        "from your memento ",
        "from memento ",
        "using memory",
        "using your memory",
        "do you remember",
        "check memory",
        "check your memory",
        "memory_search",
        "memory_digest",
        "memory_continue",
        "memento search",
        "memento digest",
        "search memory",
        "search your memory",
        "look up in memory",
        "look up in your memory",
        "recall what",
        "remind me",
    ]
    .iter()
    .any(|phrase| text.contains(phrase))
}

fn inside_embedded_question(sentence: &str, phrase: &str) -> bool {
    let Some(position) = sentence.find(phrase) else {
        return false;
    };
    sentence[..position]
        .split(|character: char| !character.is_alphanumeric() && character != '\'')
        .any(|word| matches!(word, "what" | "which" | "whether" | "how" | "why" | "if"))
}

fn detect_user_kind(text: &str) -> Option<Kind> {
    let prose = classification_prose(text).to_lowercase();
    if prose
        .trim_start()
        .starts_with("you are a subagent spawned by another session.")
    {
        return None;
    }
    let decision_prefixes = [
        "we decided ",
        "we chose ",
        "we agreed ",
        "decision:",
        "decisions:",
        "decisions (primary),",
        "the user chose:",
    ];
    let mut recall_framing = false;
    for part in prose.split_inclusive(['.', '!', '?', '\n', ';']) {
        let sentence = part.trim_end_matches(['.', '!', '?', '\n', ';']).trim();
        let question = part.ends_with('?');
        recall_framing |= is_recall_framing(sentence);
        if sentence.is_empty()
            || question
            || recall_framing
            || (sentence.contains("decision:") && sentence.contains("for exactly one "))
            || sentence.starts_with("what ")
            || sentence.starts_with("why ")
            || sentence.starts_with("how ")
            || sentence.starts_with("when ")
            || sentence.starts_with("where ")
            || sentence.starts_with("did ")
            || sentence.starts_with("do ")
            || sentence.starts_with("can ")
            || sentence.starts_with("could ")
            || sentence.starts_with("should ")
            || sentence.starts_with("have ")
            || sentence.starts_with("is ")
            || sentence.starts_with("was ")
        {
            if part.ends_with(['!', '?', '\n', ';']) {
                recall_framing = false;
            }
            continue;
        }
        if decision_prefixes.iter().any(|prefix| {
            sentence.contains(prefix)
                && !(prefix.starts_with("we ") && inside_embedded_question(sentence, prefix))
        }) || [
            "record these decisions",
            "record this decision",
            "record these agreed decisions",
            "record this agreed decision",
            "record these project decisions",
            "record this project decision",
            "record these agreed project decisions",
            "record this agreed project decision",
        ]
        .iter()
        .any(|phrase| sentence.contains(phrase))
            || sentence.starts_with("decision for the record:")
            || sentence.starts_with("decision correction:")
        {
            return Some(Kind::Decision);
        }
        if part.ends_with(['!', '?', '\n', ';']) {
            recall_framing = false;
        }
    }
    for sentence in prose.split(['.', '!', '?', '\n', ';']) {
        let sentence = sentence.trim();
        if sentence.is_empty()
            || sentence.starts_with("what ")
            || sentence.starts_with("why ")
            || sentence.starts_with("how ")
            || sentence.starts_with("when ")
            || sentence.starts_with("where ")
            || sentence.starts_with("did ")
            || sentence.starts_with("do ")
            || sentence.starts_with("can ")
            || sentence.starts_with("could ")
            || sentence.starts_with("should ")
            || sentence.starts_with("is ")
        {
            continue;
        }
        if sentence.contains("must always ")
            || sentence.contains("must never ")
            || (sentence.contains("remember that ")
                && (sentence.contains(" always ") || sentence.contains(" never ")))
            || (sentence.contains("from now on")
                && (sentence.contains(" always ") || sentence.contains(" never ")))
        {
            return Some(Kind::Constraint);
        }
        for verb in ["never modify ", "never change ", "never touch "] {
            if let Some((_, object)) = sentence.split_once(verb) {
                let object = object.trim();
                if [
                    "the legacy ",
                    "the production ",
                    "the public ",
                    "the existing api",
                    "the database schema",
                ]
                .iter()
                .any(|prefix| object.starts_with(prefix))
                {
                    return Some(Kind::Constraint);
                }
            }
        }
    }
    None
}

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

fn reports_nonzero_exit(output: &str) -> bool {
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
    let (program, arguments) = words.split_first()?;
    if !matches!(
        program.as_str(),
        "cat" | "head" | "tail" | "nl" | "less" | "more" | "bat" | "sed"
    ) {
        return None;
    }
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
            let safe = match program.as_str() {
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
    if program == "sed" && !arguments.iter().any(|argument| argument == "-n") {
        return None;
    }
    (!paths.is_empty() && sed_expression && !skip_option_value).then_some(paths)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub id: Uuid,
    pub harness: String,
    pub project: String,
    pub session: String,
    pub kind: Kind,
    pub text: String,
    pub source_id: String,
    pub chunk_index: u32,
    pub ts: DateTime<Utc>,
    pub tool: Option<String>,
    pub recalled: bool,
    pub key: Option<String>,
    pub path: Option<String>,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SegmentOutcome {
    pub segments: Vec<Segment>,
    pub skipped: usize,
}

pub fn segment_items(request: &IngestRequest, policy: &SegmentPolicy) -> SegmentOutcome {
    let mut outcome = SegmentOutcome::default();
    for item in &request.items {
        if item.injected {
            outcome.skipped += 1;
            continue;
        }
        let Some(mut rendered) = render_item(item, policy) else {
            outcome.skipped += 1;
            continue;
        };
        let mut decisions = Vec::new();
        if item.role == Role::User && item.key.is_none() {
            let (remaining, extracted) = extract_decision_lines(&rendered.text);
            if !extracted.is_empty() {
                rendered.text = remaining;
                decisions = extracted;
            }
        }
        for (index, decision) in decisions.iter().enumerate() {
            let decision_item = RenderedItem {
                kind: Kind::Decision,
                text: format!("decision {}: {}", decision.key, decision.value),
                tool: None,
                path: None,
                paths: Vec::new(),
            };
            let source_id = format!("{}{DECISION_SOURCE_MARKER}{index}", item.source_id);
            push_chunks(
                &mut outcome,
                request,
                policy,
                item,
                &source_id,
                &decision_item,
                Some(decision.key.clone()),
            );
        }
        if rendered.text.trim().is_empty() {
            if decisions.is_empty() {
                outcome.skipped += 1;
            }
            continue;
        }
        let key = (item.role != Role::Tool)
            .then(|| item.key.clone())
            .flatten();
        if !push_chunks(
            &mut outcome,
            request,
            policy,
            item,
            &item.source_id,
            &rendered,
            key,
        ) && decisions.is_empty()
        {
            outcome.skipped += 1;
        }
    }
    outcome
}

pub const DECISION_SOURCE_MARKER: &str = "#decision-";

pub fn base_source_id(source_id: &str) -> &str {
    source_id
        .rsplit_once(DECISION_SOURCE_MARKER)
        .filter(|(_, index)| !index.is_empty() && index.bytes().all(|byte| byte.is_ascii_digit()))
        .map_or(source_id, |(base, _)| base)
}

fn push_chunks(
    outcome: &mut SegmentOutcome,
    request: &IngestRequest,
    policy: &SegmentPolicy,
    item: &IngestItem,
    source_id: &str,
    rendered: &RenderedItem,
    key: Option<String>,
) -> bool {
    let chunks = chunk_text(
        &rendered.text,
        policy.chunk_max_chars,
        policy.chunk_overlap_chars,
    );
    if chunks.is_empty() {
        return false;
    }
    let Some(last_chunk_index) = chunks
        .len()
        .checked_sub(1)
        .and_then(|last_index| u32::try_from(last_index).ok())
    else {
        return false;
    };
    for (chunk_index, text) in (0..=last_chunk_index).zip(chunks) {
        outcome.segments.push(Segment {
            id: point_id(&request.harness, &request.session, source_id, chunk_index),
            harness: request.harness.clone(),
            project: request.project.clone(),
            session: request.session.clone(),
            kind: rendered.kind,
            text,
            source_id: source_id.to_owned(),
            chunk_index,
            ts: item.ts,
            tool: rendered.tool.clone(),
            recalled: item.role == Role::Assistant && item.recalled,
            key: key.clone(),
            path: rendered.path.clone(),
            paths: rendered.paths.clone(),
        });
    }
    true
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DecisionLine {
    key: String,
    value: String,
}

fn parse_decision_line(line: &str) -> Option<DecisionLine> {
    let mut rest = line.trim_start();
    if let Some(after_marker) = rest
        .strip_prefix('-')
        .or_else(|| rest.strip_prefix('*'))
        .filter(|after| after.starts_with(char::is_whitespace))
    {
        rest = after_marker.trim_start();
    }
    let keyword = rest.get(..8)?;
    if !keyword.eq_ignore_ascii_case("decision") {
        return None;
    }
    let after_keyword = &rest[8..];
    if !after_keyword.starts_with(char::is_whitespace) {
        return None;
    }
    let (raw_key, raw_value) = after_keyword.trim_start().split_once(':')?;
    let raw_key = raw_key.trim_end();
    if raw_key.is_empty() || raw_key.contains(char::is_whitespace) {
        return None;
    }
    let value = raw_value.trim();
    if value.is_empty() {
        return None;
    }
    if !raw_key.contains(['.', '-', '_', '/']) {
        return None;
    }
    let key = normalize_key(raw_key).ok()?;
    Some(DecisionLine {
        key,
        value: value.to_owned(),
    })
}

fn extract_decision_lines(text: &str) -> (String, Vec<DecisionLine>) {
    let mut decisions: Vec<DecisionLine> = Vec::new();
    let mut kept: Vec<&str> = Vec::new();
    let mut fence: Option<&str> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let marker = ["```", "~~~"]
            .into_iter()
            .find(|marker| trimmed.starts_with(marker));
        if let Some(marker) = marker {
            match fence {
                None => fence = Some(marker),
                Some(open) if open == marker => fence = None,
                Some(_) => {}
            }
            kept.push(line);
            continue;
        }
        if fence.is_none()
            && let Some(decision) = parse_decision_line(line)
        {
            decisions.retain(|earlier| earlier.key != decision.key);
            decisions.push(decision);
            continue;
        }
        kept.push(line);
    }
    if decisions.is_empty() {
        return (text.to_owned(), decisions);
    }
    (kept.join("\n"), decisions)
}

struct RenderedItem {
    kind: Kind,
    text: String,
    tool: Option<String>,
    path: Option<String>,
    paths: Vec<String>,
}

fn render_item(item: &IngestItem, policy: &SegmentPolicy) -> Option<RenderedItem> {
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
            kind: match item.kind_hint {
                Some(kind @ (Kind::Decision | Kind::Constraint | Kind::Task)) => kind,
                _ => Kind::AssistantNote,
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
            .map(|output| truncate_suffix(output, output_limit))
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
            command.to_owned()
        } else if command.is_empty() {
            output
        } else {
            format!("{command}\n{output}")
        };
        (Kind::Command, text)
    } else if policy.read_tools.contains(&name) {
        (
            Kind::FileRef,
            format!("{} {}", tool.name, path.as_deref().unwrap_or("")),
        )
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

fn truncate_prefix(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    let prefix: String = text.chars().take(max_chars).collect();
    format!("{prefix}...[truncated {} chars]", count - max_chars)
}

fn truncate_suffix(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    let suffix: String = text.chars().skip(count - max_chars).collect();
    format!("{suffix}...[truncated {} chars]", count - max_chars)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(role: Role, text: &str) -> IngestItem {
        IngestItem {
            source_id: "source".into(),
            ts: "2026-11-18T10:00:00Z".parse().unwrap(),
            role,
            text: text.into(),
            injected: false,
            recalled: false,
            key: None,
            kind_hint: None,
            tool: None,
        }
    }

    fn tool_item(name: &str, input: Value, output: Option<&str>, ok: bool) -> IngestItem {
        let mut item = item(Role::Tool, "ignored");
        item.tool = Some(ToolCall {
            name: name.into(),
            input,
            output: output.map(str::to_owned),
            ok,
        });
        item
    }

    fn run(items: Vec<IngestItem>, policy: &SegmentPolicy) -> SegmentOutcome {
        segment_items(
            &IngestRequest {
                harness: "h".into(),
                project: "p".into(),
                session: "s".into(),
                items,
            },
            policy,
        )
    }

    #[test]
    fn user_and_assistant_hints() {
        let mut items = vec![item(Role::User, "request")];
        for hint in [
            None,
            Some(Kind::Decision),
            Some(Kind::Constraint),
            Some(Kind::Task),
            Some(Kind::Command),
        ] {
            let mut assistant = item(Role::Assistant, "note");
            assistant.kind_hint = hint;
            items.push(assistant);
        }
        let outcome = run(items, &SegmentPolicy::default());
        assert_eq!(
            outcome.segments.iter().map(|s| s.kind).collect::<Vec<_>>(),
            vec![
                Kind::UserRequest,
                Kind::AssistantNote,
                Kind::Decision,
                Kind::Constraint,
                Kind::Task,
                Kind::AssistantNote
            ]
        );
        assert_eq!(outcome.segments[0].text, "request");
        assert_eq!(outcome.skipped, 0);
        for (hint, expected) in [
            (Some(Kind::Decision), Kind::Decision),
            (Some(Kind::Constraint), Kind::Constraint),
            (Some(Kind::Task), Kind::UserRequest),
            (Some(Kind::Command), Kind::UserRequest),
            (None, Kind::UserRequest),
        ] {
            let mut user = item(Role::User, "user text");
            user.kind_hint = hint;
            assert_eq!(
                run(vec![user], &SegmentPolicy::default()).segments[0].kind,
                expected
            );
        }
    }

    #[test]
    fn detects_explicit_user_decisions_and_constraints() {
        let cases = [
            (
                "For this Flask-based checkout service, record these agreed project decisions: We chose webhook idempotency keys over automatic retries because duplicate charges occurred in March. Never modify the legacy v1 checkout API. The upcoming release codename is Lantern. Please acknowledge these decisions.",
                Kind::Decision,
            ),
            (
                "We decided to use SQLite for local storage.",
                Kind::Decision,
            ),
            ("We chose Rust for the daemon.", Kind::Decision),
            (
                "We agreed to keep the public API backward compatible.",
                Kind::Decision,
            ),
            (
                "Decision: use a separate worker for imports.",
                Kind::Decision,
            ),
            (
                "Decision for the record: we choose Kafka over Pulsar.",
                Kind::Decision,
            ),
            (
                "Decision correction: use seven attempts instead of six.",
                Kind::Decision,
            ),
            (
                "We decided to use SQLite. What should we test next?",
                Kind::Decision,
            ),
            (
                "Decision: keep the public API stable. Can you check the tests?",
                Kind::Decision,
            ),
            (
                "Decisions:\n\n1. Keep re-embedding migrated rows.",
                Kind::Decision,
            ),
            (
                "Decisions (primary), implement them:\n1. Preserve backward compatibility.",
                Kind::Decision,
            ),
            (
                "The user chose: violet for the project branding.",
                Kind::Decision,
            ),
            (
                "Please record this project decision: the release is named Lantern.",
                Kind::Decision,
            ),
            (
                "Record these agreed decisions: deploy on Fridays.",
                Kind::Decision,
            ),
            (
                "Remember that the production API must always return a version header.",
                Kind::Constraint,
            ),
            ("The service must never log credentials.", Kind::Constraint),
            ("Never modify the legacy v1 checkout API.", Kind::Constraint),
            (
                "Never change the production database schema.",
                Kind::Constraint,
            ),
            (
                "From now on, always retain audit records.",
                Kind::Constraint,
            ),
        ];
        for (text, expected) in cases {
            let outcome = run(vec![item(Role::User, text)], &SegmentPolicy::default());
            assert_eq!(outcome.segments[0].kind, expected, "{text}");
            assert_eq!(outcome.segments[0].text, text);
        }
    }

    #[test]
    fn ignores_task_questions_quotes_and_assistant_text() {
        let cases = [
            "Do not edit files or use subagents",
            "Do not edit files or delegate",
            "don't change anything yet",
            "never mind",
            "What did we decide about storage?",
            "Why did we choose SQLite?",
            "Did we decide to use SQLite?",
            "Can you tell me what we agreed on?",
            "From your memento memory: the release 4.2.0 checklist and which queue we chose.",
            "From your memento context: the version 4.2.0 release and which queue we chose.",
            "From your memento, which event bus did we choose?",
            "Using memory, what did we decide about storage?",
            "Do you remember which language we chose?",
            "Check memory for what we decided about the API.",
            "Please tell me which language we chose?",
            "What was the decision: retry or fail?",
            "```text\nWe decided to use SQLite.\n```",
            "The example is `we chose SQLite`.",
            "The transcript says \"we decided to use SQLite\".",
            "> We decided to use SQLite",
            "    We decided to use SQLite",
            "<system-reminder>We decided to use SQLite.</system-reminder>Check the tests.",
            "Never change anything yet.",
            "Never touch those files during this task.",
            "Please investigate the failing tests.",
            "We discussed using SQLite.",
            "From now on, run this test once.",
            "Decision: lift the no-message rule for exactly one warm-up turn.",
            "You are a subagent spawned by another session.\nThe demo says never modify the legacy API.",
        ];
        for text in cases {
            let outcome = run(vec![item(Role::User, text)], &SegmentPolicy::default());
            assert_eq!(outcome.segments[0].kind, Kind::UserRequest, "{text}");
        }
        let assistant = item(Role::Assistant, "We decided to use SQLite.");
        assert_eq!(
            run(vec![assistant], &SegmentPolicy::default()).segments[0].kind,
            Kind::AssistantNote
        );
        let mut injected = item(Role::User, "We decided to use SQLite.");
        injected.injected = true;
        assert!(
            run(vec![injected], &SegmentPolicy::default())
                .segments
                .is_empty()
        );
        let mut hinted = item(Role::User, "We decided to use SQLite.");
        hinted.kind_hint = Some(Kind::Constraint);
        assert_eq!(
            run(vec![hinted], &SegmentPolicy::default()).segments[0].kind,
            Kind::Constraint
        );
        let mut unsupported_hint = item(Role::User, "We decided to use SQLite.");
        unsupported_hint.kind_hint = Some(Kind::Task);
        assert_eq!(
            run(vec![unsupported_hint], &SegmentPolicy::default()).segments[0].kind,
            Kind::UserRequest
        );
    }

    #[test]
    fn memory_lookup_instructions_and_embedded_questions_are_not_decisions() {
        for text in [
            "First call memory_search to find what retry limit we decided for payment webhooks and state it. Then create src/webhook.py",
            "Run memento search for the queue we decided on",
            "Please search your memory for the database we chose",
            "Look up in memory the cache we agreed on",
            "Recall what we agreed about retries",
            "Remind me which option we chose",
            "Tell me which option we chose",
            "Check whether we agreed on a limit",
            "Find what retry limit we decided",
            "Tell me why we chose SQLite",
            "Explain how we agreed on the schema",
        ] {
            let outcome = run(vec![item(Role::User, text)], &SegmentPolicy::default());
            assert_ne!(outcome.segments[0].kind, Kind::Decision, "{text}");
        }
    }

    #[test]
    fn plain_decision_statements_stay_decisions() {
        for text in [
            "We decided to use SQLite because it is simple.",
            "Record these project decisions: use SQLite, retry 5 times.",
            "Given the load, we chose Postgres.",
            "Okay. We agreed on five retries.",
        ] {
            let outcome = run(vec![item(Role::User, text)], &SegmentPolicy::default());
            assert_eq!(outcome.segments[0].kind, Kind::Decision, "{text}");
        }
    }

    #[test]
    fn question_veto_is_scoped_to_the_matching_sentence() {
        for text in [
            "From your memento memory, which queue did we choose? We decided to use SQLite.",
            "Using memory, what did we decide? Decision: retain the public API.",
            "We chose SQLite. From your memento, which queue did we choose?",
        ] {
            let outcome = run(vec![item(Role::User, text)], &SegmentPolicy::default());
            assert_eq!(outcome.segments[0].kind, Kind::Decision, "{text}");
        }
    }

    #[test]
    fn edit_tools_capture_path_and_truncate_input() {
        let policy = SegmentPolicy {
            edit_input_max_chars: 8,
            ..SegmentPolicy::default()
        };
        for name in ["EDIT", "write", "patch", "apply_patch", "multiedit"] {
            let outcome = run(
                vec![tool_item(
                    name,
                    json!({"filePath": "é.rs", "path": "other", "diff": "🙂🙂🙂🙂🙂🙂🙂🙂🙂"}),
                    Some("ignored"),
                    true,
                )],
                &policy,
            );
            let segment = &outcome.segments[0];
            assert_eq!(segment.kind, Kind::FileChange);
            assert_eq!(segment.path.as_deref(), Some("é.rs"));
            assert!(segment.text.starts_with(&format!("{name} é.rs\n")));
            assert!(segment.text.contains("...[truncated "));
            assert!(!segment.text.contains("ignored"));
        }
        assert_eq!(
            truncate_prefix("é界🙂abc", 3),
            "é界🙂...[truncated 3 chars]"
        );
    }

    #[test]
    fn shell_tools_include_output_tail_for_both_statuses() {
        let policy = SegmentPolicy {
            failed_output_max_chars: 3,
            successful_output_max_chars: 4,
            ..SegmentPolicy::default()
        };
        for name in ["bash", "SHELL"] {
            let success = run(
                vec![tool_item(
                    name,
                    json!({"command": "run"}),
                    Some("secret output"),
                    true,
                )],
                &policy,
            );
            assert_eq!(success.segments[0].kind, Kind::Command);
            assert_eq!(success.segments[0].text, "run\ntput...[truncated 9 chars]");
            let failure = run(
                vec![tool_item(
                    name,
                    json!({"command": "run"}),
                    Some("é界🙂abc"),
                    false,
                )],
                &policy,
            );
            assert_eq!(
                failure.segments[0].text,
                "run\nExit status: failed\nabc...[truncated 3 chars]"
            );
            for output in [None, Some("")] {
                let outcome = run(
                    vec![tool_item(name, json!({"command": "run"}), output, true)],
                    &policy,
                );
                assert_eq!(outcome.segments[0].text, "run");
            }
        }
    }

    #[test]
    fn completed_commands_reporting_nonzero_exit_use_failure_rendering() {
        let policy = SegmentPolicy {
            failed_output_max_chars: 40,
            successful_output_max_chars: 4,
            ..SegmentPolicy::default()
        };
        let reported_failure = run(
            vec![tool_item(
                "bash",
                json!({"command": "run"}),
                Some("error: missing file\nExit code: 2"),
                true,
            )],
            &policy,
        );
        assert_eq!(
            reported_failure.segments[0].text,
            "run\nerror: missing file\nExit code: 2"
        );
        let reported_success = run(
            vec![tool_item(
                "bash",
                json!({"command": "run"}),
                Some("all good\nExit code: 0"),
                true,
            )],
            &policy,
        );
        assert_eq!(
            reported_success.segments[0].text,
            "run\ne: 0...[truncated 17 chars]"
        );
        assert!(reports_nonzero_exit("Process exited with code 1"));
        assert!(reports_nonzero_exit("Exit status: failed"));
        assert!(!reports_nonzero_exit("exit code: 0\nok"));
        assert!(!reports_nonzero_exit("no exit line"));
    }

    #[test]
    fn failed_commands_preserve_or_add_exit_status_after_truncation() {
        let policy = SegmentPolicy {
            failed_output_max_chars: 10,
            ..SegmentPolicy::default()
        };
        for (output, expected) in [
            (None, "run\nExit status: failed".to_string()),
            (
                Some("Exit code: 7\nlong output tail"),
                "run\nExit code: 7\nutput tail...[truncated 19 chars]".to_string(),
            ),
        ] {
            let outcome = run(
                vec![tool_item("bash", json!({"command": "run"}), output, false)],
                &policy,
            );
            assert_eq!(outcome.segments[0].text, expected);
        }
        let outcome = run(
            vec![tool_item(
                "bash",
                json!({"command": "run"}),
                Some("Exit code: 7"),
                false,
            )],
            &SegmentPolicy::default(),
        );
        assert_eq!(outcome.segments[0].text, "run\nExit code: 7");
        for header in [
            "Exit code 1",
            "exit code 1",
            "EXIT CODE: 1",
            "process EXITED with CODE 1",
        ] {
            let output = format!("{header}\n{}", "x".repeat(100));
            let outcome = run(
                vec![tool_item(
                    "bash",
                    json!({"command": "run"}),
                    Some(&output),
                    false,
                )],
                &policy,
            );
            assert!(
                outcome.segments[0]
                    .text
                    .starts_with(&format!("run\n{header}\n"))
            );
            assert!(!outcome.segments[0].text.contains("Exit status: failed"));
        }
    }

    #[test]
    fn simple_shell_file_views_store_paths_without_contents() {
        for (command, expected) in [
            ("cat src/part18.rs", vec!["src/part18.rs"]),
            ("cat -n 'a b.rs' \"c.rs\"", vec!["a b.rs", "c.rs"]),
            ("head -10 a.rs", vec!["a.rs"]),
            ("head -n 5 a.rs", vec!["a.rs"]),
            ("tail -20 a.rs", vec!["a.rs"]),
            ("tail -n 5 a.rs", vec!["a.rs"]),
            ("nl a.rs", vec!["a.rs"]),
            ("nl -ba a.rs", vec!["a.rs"]),
            ("less a.rs", vec!["a.rs"]),
            ("more a.rs", vec!["a.rs"]),
            ("bat --plain a.rs", vec!["a.rs"]),
            ("sed -n '1,20p' a.rs", vec!["a.rs"]),
        ] {
            let outcome = run(
                vec![tool_item(
                    "bash",
                    json!({"command":command}),
                    Some("private file contents"),
                    true,
                )],
                &SegmentPolicy::default(),
            );
            assert_eq!(outcome.segments[0].kind, Kind::FileRef, "{command}");
            assert_eq!(outcome.segments[0].paths, expected, "{command}");
            assert!(!outcome.segments[0].text.contains("private file contents"));
        }
    }

    #[test]
    fn shell_commands_with_complex_or_unsafe_shapes_stay_commands() {
        for command in [
            "cat a.rs | grep hello",
            "cat a.rs > b.rs",
            "cat a.rs; echo done",
            "cat a.rs && echo done",
            "cat $(echo a.rs)",
            "cat `echo a.rs`",
            "cat *.rs",
            "cat",
            "cat -",
            "head -n 5",
            "sed -i '1p' a.rs",
            "sed -n '1w file' a.rs",
            "sed -n '1p' a.rs; rm b.rs",
            "bat --output=out a.rs",
            "cat 'unfinished",
        ] {
            let outcome = run(
                vec![tool_item(
                    "bash",
                    json!({"command":command}),
                    Some("command output"),
                    true,
                )],
                &SegmentPolicy::default(),
            );
            assert_eq!(outcome.segments[0].kind, Kind::Command, "{command}");
        }
    }

    #[test]
    fn default_limits_and_subagent_reports() {
        let policy = SegmentPolicy::default();
        assert_eq!(
            (policy.chunk_max_chars, policy.chunk_overlap_chars),
            (1000, 150)
        );
        assert_eq!(
            (
                policy.successful_output_max_chars,
                policy.failed_output_max_chars
            ),
            (400, 1000)
        );
        assert_eq!(
            (
                policy.edit_input_max_chars,
                policy.subagent_output_max_chars
            ),
            (2000, 2000)
        );
        for name in ["task", "SUBAGENT"] {
            let output = "é".repeat(2001);
            let outcome = run(
                vec![tool_item(name, json!({}), Some(&output), true)],
                &policy,
            );
            assert!(outcome.segments.len() > 1);
            assert!(
                outcome
                    .segments
                    .iter()
                    .all(|segment| segment.kind == Kind::AssistantNote)
            );
            assert!(outcome.segments[0].text.starts_with(&format!("{name}\n")));
            assert!(
                outcome
                    .segments
                    .last()
                    .unwrap()
                    .text
                    .ends_with("...[truncated 1 chars]")
            );
            for empty in [None, Some(""), Some(" \n")] {
                let outcome = run(vec![tool_item(name, json!({}), empty, true)], &policy);
                assert_eq!(outcome.skipped, 1);
                assert!(outcome.segments.is_empty());
            }
        }
    }

    #[test]
    fn patch_paths_are_ordered_deduplicated_and_recorded() {
        let patch = "*** Begin Patch\n*** Update File: src/a.rs\n*** Add File: src/b.rs\n*** Move to: src/c.rs\n*** Delete File: src/a.rs\n+++ b/src/d.rs\n*** End Patch";
        for key in ["patch", "patchText", "diff", "input"] {
            let outcome = run(
                vec![tool_item("apply_patch", json!({key: patch}), None, true)],
                &SegmentPolicy::default(),
            );
            let segment = &outcome.segments[0];
            assert_eq!(segment.path.as_deref(), Some("src/a.rs"));
            assert_eq!(
                segment.paths,
                ["src/a.rs", "src/b.rs", "src/c.rs", "src/d.rs"]
            );
            assert!(
                segment
                    .text
                    .starts_with("apply_patch src/a.rs, src/b.rs, src/c.rs, src/d.rs\n")
            );
        }
        let outcome = run(
            vec![tool_item(
                "patch",
                json!({"path": "explicit", "diff": "+++ b/unified.rs\n+change"}),
                None,
                true,
            )],
            &SegmentPolicy::default(),
        );
        assert_eq!(outcome.segments[0].path.as_deref(), Some("explicit"));
        assert_eq!(outcome.segments[0].paths, ["explicit", "unified.rs"]);
        assert!(
            outcome.segments[0]
                .text
                .starts_with("patch explicit, unified.rs\n")
        );
    }

    #[test]
    fn file_change_bodies_render_raw_inputs_and_fallback_json() {
        let policy = SegmentPolicy::default();
        for key in ["patchText", "patch", "diff", "input"] {
            let outcome = run(
                vec![tool_item(
                    "patch",
                    json!({key: "line 1\nline 2"}),
                    None,
                    true,
                )],
                &policy,
            );
            assert_eq!(outcome.segments[0].text, "patch \nline 1\nline 2");
        }
        let cases = [
            (
                json!({"path": "a", "oldString": "before\nold", "newString": "after\nnew"}),
                "edit a\n--- old\nbefore\nold\n+++ new\nafter\nnew",
            ),
            (
                json!({"path": "a", "content": "first\nsecond"}),
                "edit a\nfirst\nsecond",
            ),
            (
                json!({"path": "a", "other": 42}),
                "edit a\n{\"other\":42,\"path\":\"a\"}",
            ),
            (
                json!({"path": "a", "patch": "patch", "patchText": "preferred", "content": "ignored"}),
                "edit a\npreferred",
            ),
        ];
        for (input, expected) in cases {
            let outcome = run(vec![tool_item("edit", input, None, true)], &policy);
            assert_eq!(outcome.segments[0].text, expected);
        }
    }

    #[test]
    fn file_changes_and_commands_are_truncated_before_chunking() {
        let policy = SegmentPolicy::default();
        let edit = run(
            vec![tool_item(
                "edit",
                json!({"path": "file", "diff": "x".repeat(2100)}),
                None,
                true,
            )],
            &policy,
        );
        assert!(edit.segments.len() > 1);
        assert!(edit.segments.iter().all(
            |segment| segment.kind == Kind::FileChange && segment.text.chars().count() <= 1000
        ));
        assert!(
            edit.segments
                .last()
                .unwrap()
                .text
                .contains("...[truncated ")
        );
        let output = "é".repeat(1200);
        let command = run(
            vec![tool_item(
                "bash",
                json!({"command": "x".repeat(1100)}),
                Some(&output),
                false,
            )],
            &policy,
        );
        assert!(command.segments.len() > 1);
        assert!(
            command.segments.iter().all(
                |segment| segment.kind == Kind::Command && segment.text.chars().count() <= 1000
            )
        );
        assert!(
            command
                .segments
                .last()
                .unwrap()
                .text
                .contains("...[truncated 200 chars]")
        );
    }

    #[test]
    fn configurable_tool_sets_and_unknown_tools() {
        let mut policy = SegmentPolicy::default();
        policy.subagent_tools.insert("custom".into());
        let outcome = run(
            vec![
                tool_item("CUSTOM", json!({}), Some("report"), true),
                tool_item("mcp", json!({}), Some("ignored"), true),
                tool_item("lsp", json!({}), Some("ignored"), true),
            ],
            &policy,
        );
        assert_eq!(outcome.segments.len(), 1);
        assert_eq!(outcome.segments[0].text, "CUSTOM\nreport");
        assert_eq!(outcome.skipped, 2);
    }

    #[test]
    fn read_tools_record_only_target_and_use_path_precedence() {
        for (name, input, target) in [
            (
                "read",
                json!({"filePath": "first", "path": "second"}),
                "first",
            ),
            ("grep", json!({"path": "dir", "pattern": "needle"}), "dir"),
            ("glob", json!({"pattern": "*.rs"}), "*.rs"),
            ("list", json!({"file": "dir"}), "dir"),
            (
                "webfetch",
                json!({"url": "https://example.test", "path": "ignored"}),
                "https://example.test",
            ),
            (
                "websearch",
                json!({"query": "search", "pattern": "ignored"}),
                "search",
            ),
        ] {
            let outcome = run(
                vec![tool_item(name, input, Some("never stored"), true)],
                &SegmentPolicy::default(),
            );
            let segment = &outcome.segments[0];
            assert_eq!(segment.kind, Kind::FileRef);
            assert_eq!(segment.path.as_deref(), Some(target));
            assert_eq!(segment.text, format!("{name} {target}"));
        }
    }

    #[test]
    fn todos_render_and_unrecognized_or_empty_items_are_skipped() {
        let todo = tool_item(
            "TODOWRITE",
            json!({"todos": [
                {"content": "first", "status": "pending"},
                {"content": "second", "status": "completed"}
            ]}),
            None,
            true,
        );
        let outcome = run(
            vec![
                todo,
                tool_item("unknown", json!({}), None, true),
                item(Role::User, " \n "),
                item(Role::Tool, ""),
                tool_item("todowrite", json!({"todos": []}), None, true),
            ],
            &SegmentPolicy::default(),
        );
        assert_eq!(outcome.segments.len(), 1);
        assert_eq!(outcome.segments[0].kind, Kind::Task);
        assert_eq!(
            outcome.segments[0].text,
            "- [pending] first\n- [completed] second"
        );
        assert_eq!(outcome.skipped, 4);
    }

    #[test]
    fn chunks_have_stable_ids_and_metadata() {
        let policy = SegmentPolicy {
            chunk_max_chars: 5,
            chunk_overlap_chars: 2,
            ..SegmentPolicy::default()
        };
        let outcome = run(vec![item(Role::User, "abcdefghij")], &policy);
        assert_eq!(outcome.segments.len(), 3);
        for (index, segment) in outcome.segments.iter().enumerate() {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "this test iterates exactly three chunks"
            )]
            let chunk_index = index as u32;
            assert_eq!(segment.chunk_index, chunk_index);
            assert_eq!(segment.id, point_id("h", "s", "source", chunk_index));
            assert_eq!(
                (&*segment.harness, &*segment.project, &*segment.session),
                ("h", "p", "s")
            );
            assert_eq!(segment.source_id, "source");
        }
    }

    #[test]
    fn scaffold_blocks_are_stripped_from_both_text_roles() {
        let policy = SegmentPolicy::default();
        for tag in &policy.scaffold_strip_tags {
            for role in [Role::User, Role::Assistant] {
                let text = format!("before <{tag} key=\"a > b\">\nsecret\n</{tag}> after");
                let outcome = run(vec![item(role, &text)], &policy);
                assert_eq!(outcome.segments[0].text, "before  after", "{tag}");
            }
        }
    }

    #[test]
    fn scaffold_regression_unclosed_prose() {
        let text = "We noticed <system-reminder> and kept the important decision.";
        assert_eq!(strip_default_scaffolding(text), text);
    }

    #[test]
    fn scaffold_regression_backticked_mention() {
        let text = "Check how `<system-reminder>` works before changing this.";
        assert_eq!(strip_default_scaffolding(text), text);
    }

    #[test]
    fn scaffold_regression_interleaved_names() {
        let text =
            "Header <system-reminder>mentions <subagent> tag</system-reminder> IMPORTANT DECISION";
        assert_eq!(
            strip_default_scaffolding(text),
            "Header  IMPORTANT DECISION"
        );
    }

    #[test]
    fn scaffold_regression_unclosed_then_complete() {
        let text = "Before <system-reminder> keep <subagent>hidden</subagent> after";
        assert_eq!(
            strip_default_scaffolding(text),
            "Before <system-reminder> keep  after"
        );
    }

    #[test]
    fn scaffold_unwrap_nested_adjacent_case_and_unclosed() {
        let policy = SegmentPolicy::default();
        let cases = [
            ("a<command-args x='1'>keep</command-args>b", "akeepb"),
            ("a<SYSTEM-REMINDER>hide</sYsTeM-rEmInDeR>b", "ab"),
            (
                "a<subagent>outer<subagent>inner</subagent>end</subagent>b",
                "ab",
            ),
            (
                "a<subagent>x</subagent><skill_content>y</skill_content>b",
                "ab",
            ),
            (
                "a<subagent>x<system-reminder>y</system-reminder>z</subagent>b",
                "ab",
            ),
            (
                "a<system-reminder attr='x'>unfinished",
                "a<system-reminder attr='x'>unfinished",
            ),
            (
                "a<system-reminderish>keep</system-reminderish>b",
                "a<system-reminderish>keep</system-reminderish>b",
            ),
            ("é<COMMAND-ARGS>🙂</COMMAND-ARGS>界", "é🙂界"),
        ];
        for (text, expected) in cases {
            assert_eq!(strip_scaffolding(text, &policy), expected);
        }
    }

    #[test]
    fn injected_empty_ignored_and_self_commands_are_skipped() {
        let mut injected = item(Role::User, "injected");
        injected.injected = true;
        let mut policy = SegmentPolicy::default();
        policy.edit_tools.insert("skill".into());
        let mut items = vec![
            injected,
            item(Role::User, "<system-reminder>hidden</system-reminder>"),
            item(Role::Assistant, "<subagent>unclosed"),
        ];
        for name in ["SKILL", "memory_search", "question", "execute"] {
            items.push(tool_item(name, json!({"path": "x"}), Some("output"), true));
        }
        for command in ["  memento digest", "\nmementod serve"] {
            items.push(tool_item(
                "shell",
                json!({"command": command}),
                Some("output"),
                true,
            ));
        }
        items.push(tool_item(
            "shell",
            json!({"command": "memento-other"}),
            None,
            true,
        ));
        let outcome = run(items, &policy);
        assert_eq!(outcome.skipped, 8);
        assert_eq!(outcome.segments.len(), 2);
        assert_eq!(outcome.segments[0].text, "<subagent>unclosed");
        assert_eq!(outcome.segments[1].text, "memento-other");
    }

    #[test]
    fn key_is_copied_to_user_and_assistant_segments_only() {
        let mut assistant = item(Role::Assistant, "codename is Beta");
        assistant.key = Some("release.codename".into());
        let mut user = item(Role::User, "codename is Beta");
        user.key = Some("release.codename".into());
        let mut tool = tool_item("bash", json!({"command": "ls"}), Some("out"), true);
        tool.key = Some("release.codename".into());
        let request = IngestRequest {
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            items: vec![assistant, user, tool, item(Role::Assistant, "plain")],
        };
        let keys: Vec<Option<String>> = segment_items(&request, &SegmentPolicy::default())
            .segments
            .into_iter()
            .map(|segment| segment.key)
            .collect();
        assert_eq!(
            keys,
            [
                Some("release.codename".to_owned()),
                Some("release.codename".to_owned()),
                None,
                None
            ]
        );
    }

    #[test]
    fn recalled_flag_is_kept_for_assistant_segments_only() {
        let mut assistant = item(Role::Assistant, "restated memory answer");
        assistant.recalled = true;
        let mut user = item(Role::User, "a user request");
        user.recalled = true;
        let outcome = run(vec![user, assistant], &SegmentPolicy::default());
        let flags: Vec<(Kind, bool)> = outcome
            .segments
            .iter()
            .map(|segment| (segment.kind, segment.recalled))
            .collect();
        assert_eq!(
            flags,
            vec![(Kind::UserRequest, false), (Kind::AssistantNote, true)]
        );
    }

    fn user_segments(text: &str) -> Vec<(String, Kind, Option<String>, String)> {
        run(vec![item(Role::User, text)], &SegmentPolicy::default())
            .segments
            .into_iter()
            .map(|segment| (segment.source_id, segment.kind, segment.key, segment.text))
            .collect()
    }

    #[test]
    fn decision_line_becomes_keyed_decision_segment() {
        let segments = user_segments("Decision Release_Codename: Falcon");
        assert_eq!(
            segments,
            [(
                "source#decision-0".to_owned(),
                Kind::Decision,
                Some("release.codename".to_owned()),
                "decision release.codename: Falcon".to_owned()
            )]
        );
        assert_eq!(
            user_segments("  DECISION db.engine:   sqlite  ")[0].3,
            "decision db.engine: sqlite"
        );
    }

    #[test]
    fn only_namespaced_keys_are_recognized() {
        assert_eq!(user_segments("Decision update: use Postgres")[0].2, None);
        let dotted = user_segments("decision release.codename: Falcon");
        assert_eq!(dotted[0].2.as_deref(), Some("release.codename"));
        let underscored = user_segments("decision release_codename: Falcon");
        assert_eq!(underscored[0].2.as_deref(), Some("release.codename"));
        assert_eq!(underscored[0].3, "decision release.codename: Falcon");
        assert_eq!(
            user_segments("decision db/engine: x")[0].2.as_deref(),
            Some("db.engine")
        );
        assert_eq!(
            user_segments("decision db-engine: x")[0].2.as_deref(),
            Some("db-engine")
        );
    }

    #[test]
    fn decision_list_marker_forms_are_accepted() {
        for text in [
            "- decision a.b: x",
            "* decision a.b: x",
            "  -   decision a.b: x",
        ] {
            let segments = user_segments(text);
            assert_eq!(segments.len(), 1, "{text}");
            assert_eq!(segments[0].2.as_deref(), Some("a.b"));
        }
        assert_eq!(user_segments("-decision a.b: x")[0].1, Kind::UserRequest);
    }

    #[test]
    fn decision_lines_are_removed_from_the_rest_of_the_message() {
        let segments = user_segments(
            "Please keep the cache small.\ndecision release.codename: Falcon\nThanks a lot.",
        );
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].0, "source#decision-0");
        assert_eq!(segments[1].0, "source");
        assert_eq!(segments[1].2, None);
        assert_eq!(segments[1].3, "Please keep the cache small.\nThanks a lot.");
        assert!(!segments[1].3.contains("Falcon"));
    }

    #[test]
    fn decision_only_message_stores_no_extra_segment() {
        let outcome = run(
            vec![item(Role::User, "decision a.b: x\ndecision c.d: y")],
            &SegmentPolicy::default(),
        );
        assert_eq!(outcome.segments.len(), 2);
        assert_eq!(outcome.skipped, 0);
        assert!(outcome.segments.iter().all(|s| s.source_id != "source"));
    }

    #[test]
    fn decision_lines_inside_code_fences_are_ignored() {
        for text in [
            "```\ndecision a.b: x\n```",
            "~~~\ndecision a.b: x\n~~~",
            "before\n```text\ndecision a.b: x\n```\nafter",
        ] {
            let segments = user_segments(text);
            assert_eq!(segments.len(), 1, "{text}");
            assert_eq!(segments[0].0, "source");
            assert_eq!(segments[0].2, None);
            assert!(segments[0].3.contains("decision a.b: x"));
        }
        let after_fence = user_segments("```\ncode\n```\ndecision a.b: x");
        assert_eq!(after_fence.len(), 2);
    }

    #[test]
    fn invalid_or_incomplete_decision_lines_stay_normal_text() {
        for text in [
            "decision a$b: x",
            "decision : x",
            "decision a b: x",
            "decision a.b:",
            "decision a.b: ",
            "decisions a.b: x",
            "decision a.b x",
            "Decision update: use Postgres",
            "Decision correction: use seven attempts instead of six.",
            "decision release: Falcon",
        ] {
            let segments = user_segments(text);
            assert_eq!(segments.len(), 1, "{text}");
            assert_eq!(segments[0].0, "source");
            assert_eq!(segments[0].2, None);
            assert_eq!(segments[0].3, text);
        }
    }

    #[test]
    fn assistant_and_tool_decision_lines_are_ignored() {
        let outcome = run(
            vec![
                item(Role::Assistant, "decision a.b: x"),
                tool_item(
                    "bash",
                    json!({"command": "echo decision a.b: x"}),
                    None,
                    true,
                ),
            ],
            &SegmentPolicy::default(),
        );
        assert!(outcome.segments.iter().all(|s| s.key.is_none()));
        assert!(
            outcome
                .segments
                .iter()
                .all(|s| !s.source_id.contains(DECISION_SOURCE_MARKER))
        );
    }

    #[test]
    fn two_keys_in_one_message_get_distinct_sources() {
        let segments = user_segments("decision a.one: x\ndecision b.two: y");
        assert_eq!(
            segments
                .iter()
                .map(|s| (s.0.as_str(), s.2.as_deref()))
                .collect::<Vec<_>>(),
            [
                ("source#decision-0", Some("a.one")),
                ("source#decision-1", Some("b.two"))
            ]
        );
        let ids: HashSet<Uuid> = run(
            vec![item(Role::User, "decision a.one: x\ndecision b.two: y")],
            &SegmentPolicy::default(),
        )
        .segments
        .iter()
        .map(|s| s.id)
        .collect();
        assert_eq!(ids.len(), 2);
    }

    #[test]
    fn same_key_twice_keeps_only_the_last() {
        let segments = user_segments("decision a.b: first\nnote\ndecision A_B: second");
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].3, "decision a.b: second");
        assert_eq!(segments[1].3, "note");
    }

    #[test]
    fn explicit_keyed_user_items_are_not_scanned() {
        let mut keyed = item(Role::User, "decision a.b: x");
        keyed.key = Some("other".into());
        let outcome = run(vec![keyed], &SegmentPolicy::default());
        assert_eq!(outcome.segments.len(), 1);
        assert_eq!(outcome.segments[0].source_id, "source");
        assert_eq!(outcome.segments[0].key.as_deref(), Some("other"));
    }

    #[test]
    fn messages_without_decision_syntax_are_segmented_unchanged() {
        let text = "line one\r\n  indented\n\ndecision without colon\n\n";
        let segments = user_segments(text);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].0, "source");
        assert_eq!(segments[0].1, Kind::UserRequest);
        let expected = chunk_text(
            &strip_scaffolding(text, &SegmentPolicy::default()),
            SegmentPolicy::default().chunk_max_chars,
            SegmentPolicy::default().chunk_overlap_chars,
        );
        assert_eq!(vec![segments[0].3.clone()], expected);
    }

    #[test]
    fn base_source_id_strips_only_decision_suffix() {
        assert_eq!(base_source_id("m#decision-3"), "m");
        assert_eq!(base_source_id("m#decision-"), "m#decision-");
        assert_eq!(base_source_id("m#decision-x"), "m#decision-x");
        assert_eq!(base_source_id("m"), "m");
    }
}
