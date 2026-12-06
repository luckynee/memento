use crate::policy::DigestPolicy;
use crate::segment::command_exit_header;

pub(super) fn neutralize_wrappers_with_policy(text: &str, policy: &DigestPolicy) -> String {
    let mut output = String::with_capacity(text.len());
    let mut position = 0;
    while let Some(relative) = text[position..].find('<') {
        let start = position + relative;
        output.push_str(&text[position..start]);
        let remainder = &text[start + 1..];
        let candidate = remainder.strip_prefix('/').unwrap_or(remainder);
        if candidate
            .get(..policy.wrapper_prefix.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(policy.wrapper_prefix))
        {
            output.push_str(policy.wrapper_escape);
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

pub(super) fn truncate_request(text: &str, policy: &DigestPolicy) -> String {
    let count = text.chars().count();
    if count <= policy.request_max_chars {
        return text.to_owned();
    }
    let prefix: String = text.chars().take(policy.request_max_chars).collect();
    format!(
        "{prefix}...[truncated {} chars]",
        count - policy.request_max_chars
    )
}

pub(super) fn is_bare_acknowledgement(text: &str, policy: &DigestPolicy) -> bool {
    let mut words = text
        .split(|character: char| !character.is_alphanumeric() && character != '\'')
        .filter(|word| !word.is_empty())
        .peekable();
    words.peek().is_some()
        && words.all(|word| {
            policy
                .bare_acknowledgement_words
                .contains(&word.to_ascii_lowercase().as_str())
        })
}

pub(super) fn decision_excerpt(text: &str, policy: &DigestPolicy) -> String {
    decision_excerpt_with_limit(text, policy.decision_max_chars)
}

pub(super) fn decision_excerpt_with_limit(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    let prefix: String = text.chars().take(max_chars).collect();
    format!("{prefix}...[truncated {} chars]", count - max_chars)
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

pub(super) fn command_item(text: &str, policy: &DigestPolicy) -> String {
    let (_, output) = text.split_once('\n').unwrap_or((text, ""));
    let command = command_headline(text);
    let command: String = command.chars().take(policy.command_max_chars).collect();
    let status = match command_status(output) {
        Some(CommandStatus::Code(code)) => format!(" (exit: {code})"),
        Some(CommandStatus::Failed) => " (failed)".to_string(),
        None => String::new(),
    };
    let tail: String = without_truncation_markers(output)
        .chars()
        .rev()
        .take(policy.command_output_tail_chars)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    let tail = tail
        .lines()
        .filter(|line| !line.trim().eq(&command))
        .collect::<Vec<_>>()
        .join("\n");
    let text = if tail.is_empty() {
        format!("{command}{status}")
    } else {
        format!("{command}{status}\n{tail}")
    };
    list_item(&neutralize_wrappers_with_policy(&text, policy))
}

pub(super) fn command_headline(text: &str) -> &str {
    text.split('\n')
        .find(|line| {
            let line = line.trim();
            !line.is_empty() && !is_shell_setup_line(line) && command_exit_header(line).is_none()
        })
        .unwrap_or(text)
        .trim()
}

pub(super) fn is_shell_setup_line(line: &str) -> bool {
    if line.starts_with("#!") {
        return true;
    }
    let Some(options) = line.strip_prefix("set ") else {
        return false;
    };
    if let Some(option) = options.strip_prefix("-o ") {
        return !option.trim().is_empty();
    }
    let flags = options
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_start_matches('-');
    !flags.is_empty()
        && flags
            .chars()
            .all(|character| character.is_ascii_alphabetic())
}

#[cfg(test)]
pub(super) fn command_item_with_default(text: &str) -> String {
    command_item(text, &DigestPolicy::default())
}

pub(super) fn append_list_section(
    output: &mut String,
    heading: &str,
    items: impl IntoIterator<Item = String>,
    budget: usize,
    chronological: bool,
    policy: &DigestPolicy,
) -> (usize, usize) {
    let heading = format!(
        "{}{}{}",
        policy.heading_prefix, heading, policy.heading_suffix
    );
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
