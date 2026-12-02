use crate::key::normalize_key;

pub const DECISION_SOURCE_MARKER: &str = "#decision-";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DecisionLine {
    pub(super) key: String,
    pub(super) value: String,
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

pub(super) fn extract_decision_lines(text: &str) -> (String, Vec<DecisionLine>) {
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
