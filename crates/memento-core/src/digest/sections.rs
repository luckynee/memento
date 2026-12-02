use crate::segment::command_exit_header;

pub(super) fn neutralize_wrappers(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut position = 0;
    while let Some(relative) = text[position..].find('<') {
        let start = position + relative;
        output.push_str(&text[position..start]);
        let remainder = &text[start + 1..];
        let candidate = remainder.strip_prefix('/').unwrap_or(remainder);
        if candidate
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("memento-"))
        {
            output.push_str("&lt;");
        } else {
            output.push('<');
        }
        position = start + 1;
    }
    output.push_str(&text[position..]);
    output
}

pub(super) fn list_item(text: &str) -> String {
    format!("- {}\n", text.replace('\n', "\n  "))
}

pub(super) fn truncate_request(text: &str) -> String {
    let count = text.chars().count();
    if count <= 600 {
        return text.to_owned();
    }
    let prefix: String = text.chars().take(600).collect();
    format!("{prefix}...[truncated {} chars]", count - 600)
}

pub(super) fn is_bare_acknowledgement(text: &str) -> bool {
    let mut words = text
        .split(|character: char| !character.is_alphanumeric() && character != '\'')
        .filter(|word| !word.is_empty())
        .peekable();
    words.peek().is_some()
        && words.all(|word| {
            matches!(
                word.to_ascii_lowercase().as_str(),
                "yes"
                    | "yeah"
                    | "yep"
                    | "yup"
                    | "ye"
                    | "ok"
                    | "okay"
                    | "sure"
                    | "proceed"
                    | "go"
                    | "ahead"
            )
        })
}

pub(super) fn decision_excerpt(text: &str) -> String {
    let count = text.chars().count();
    if count <= 300 {
        return text.to_owned();
    }
    let prefix: String = text.chars().take(300).collect();
    format!("{prefix}...[truncated {} chars]", count - 300)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CommandStatus {
    Code(i64),
    Failed,
}

pub(super) fn command_status(text: &str) -> Option<CommandStatus> {
    text.lines().find_map(|line| {
        let line = command_exit_header(line)?;
        if line == "Exit status: failed" {
            return Some(CommandStatus::Failed);
        }
        let lowercase = line.to_ascii_lowercase();
        let value = lowercase
            .strip_prefix("process exited with code ")
            .or_else(|| lowercase.strip_prefix("exit code:"))
            .or_else(|| lowercase.strip_prefix("exit code "))?;
        value.trim().parse().ok().map(CommandStatus::Code)
    })
}

fn without_truncation_markers(text: &str) -> &str {
    let mut text = text.trim_end();
    while let Some(prefix) = text.strip_suffix(" chars]") {
        let Some((before, count)) = prefix.rsplit_once("...[truncated ") else {
            break;
        };
        if count.is_empty() || !count.bytes().all(|byte| byte.is_ascii_digit()) {
            break;
        }
        text = before.trim_end();
    }
    text
}

pub(super) fn command_item(text: &str) -> String {
    let (command, output) = text.split_once('\n').unwrap_or((text, ""));
    let command: String = command.chars().take(160).collect();
    let status = match command_status(output) {
        Some(CommandStatus::Code(code)) => format!(" (exit: {code})"),
        Some(CommandStatus::Failed) => " (failed)".to_string(),
        None => String::new(),
    };
    let tail: String = without_truncation_markers(output)
        .chars()
        .rev()
        .take(160)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    let text = if tail.is_empty() {
        format!("{command}{status}")
    } else {
        format!("{command}{status}\n{tail}")
    };
    list_item(&neutralize_wrappers(&text))
}

pub(super) fn append_list_section(
    output: &mut String,
    heading: &str,
    items: impl IntoIterator<Item = String>,
    budget: usize,
    chronological: bool,
) -> (usize, usize) {
    let heading = format!("\n## {heading}\n");
    let heading_len = heading.chars().count();
    let mut available = budget.saturating_sub(heading_len);
    let mut selected = Vec::new();
    for item in items {
        let length = item.chars().count();
        if length <= available && budget >= heading_len {
            available -= length;
            selected.push(item);
        }
    }
    if selected.is_empty() {
        return (0, 0);
    }
    if chronological {
        selected.reverse();
    }
    output.push_str(&heading);
    for item in &selected {
        output.push_str(item);
    }
    (budget - available, selected.len())
}
