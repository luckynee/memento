use std::collections::HashMap;

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::policy::KeyPolicy;
use crate::protocol::KeyedNote;
use crate::segment::Segment;

pub const MAX_KEY_LEN: usize = KeyPolicy::DEFAULT_MAX_KEY_LENGTH;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyError {
    Empty,
    TooLong { length: usize },
    InvalidCharacter(char),
}

impl std::fmt::Display for KeyError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(formatter, "key is empty after normalization"),
            Self::TooLong { length } => write!(
                formatter,
                "key is {length} characters after normalization; the maximum is {MAX_KEY_LEN}"
            ),
            Self::InvalidCharacter(character) => write!(
                formatter,
                "key contains {character:?}; allowed characters are a-z, 0-9, '.', '-' (whitespace, '_', '/' and ':' become '.')"
            ),
        }
    }
}

impl std::error::Error for KeyError {}

pub fn normalize_key(raw: &str) -> Result<String, KeyError> {
    normalize_key_with_policy(raw, &KeyPolicy::default())
}

pub fn normalize_key_with_policy(raw: &str, policy: &KeyPolicy) -> Result<String, KeyError> {
    let mut normalized = String::with_capacity(raw.len());
    for character in raw.chars() {
        let mapped = match character {
            character if character.is_whitespace() => '.',
            '_' | '/' | ':' => '.',
            character => character.to_ascii_lowercase(),
        };
        if !(mapped.is_ascii_lowercase() || mapped.is_ascii_digit() || matches!(mapped, '.' | '-'))
        {
            return Err(KeyError::InvalidCharacter(character));
        }
        if mapped == '.' && normalized.ends_with('.') {
            continue;
        }
        normalized.push(mapped);
    }
    let trimmed = normalized.trim_matches('.');
    if trimmed.is_empty() {
        return Err(KeyError::Empty);
    }
    if trimmed.chars().count() > policy.max_key_length {
        return Err(KeyError::TooLong {
            length: trimmed.chars().count(),
        });
    }
    Ok(trimmed.to_owned())
}

pub fn normalize_key_with_memory_policy(
    raw: &str,
    policy: &crate::policy::MemoryPolicy,
) -> Result<String, KeyError> {
    normalize_key_with_policy(raw, &policy.keys)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyLatest {
    pub ts: DateTime<Utc>,
    pub id: Uuid,
    pub harness: String,
    pub session: String,
    pub source_id: String,
}

impl KeyLatest {
    pub fn from_segment(segment: &Segment) -> Self {
        Self {
            ts: segment.ts,
            id: segment.id,
            harness: segment.harness.clone(),
            session: segment.session.clone(),
            source_id: segment.source_id.clone(),
        }
    }

    pub fn is_same_note(&self, segment: &Segment) -> bool {
        self.harness == segment.harness
            && self.session == segment.session
            && self.source_id == segment.source_id
    }

    fn order_key(&self) -> (DateTime<Utc>, Uuid) {
        (self.ts, self.id)
    }
}

pub fn latest_per_key<'a>(
    segments: impl IntoIterator<Item = &'a Segment>,
) -> HashMap<String, KeyLatest> {
    let mut latest: HashMap<String, KeyLatest> = HashMap::new();
    for segment in segments {
        let Some(key) = &segment.key else { continue };
        let candidate = KeyLatest::from_segment(segment);
        match latest.get(key) {
            Some(current) if current.order_key() >= candidate.order_key() => {}
            _ => {
                latest.insert(key.clone(), candidate);
            }
        }
    }
    latest
}

pub const POSSIBLE_PREVIOUS_THRESHOLD: f32 = KeyPolicy::DEFAULT_POSSIBLE_PREVIOUS_THRESHOLD;

pub fn cosine_similarity(left: &[f32], right: &[f32]) -> f32 {
    let dot: f32 = left.iter().zip(right).map(|(a, b)| a * b).sum();
    let left_norm: f32 = left.iter().map(|value| value * value).sum::<f32>().sqrt();
    let right_norm: f32 = right.iter().map(|value| value * value).sum::<f32>().sqrt();
    if left_norm == 0.0 || right_norm == 0.0 {
        0.0
    } else {
        dot / (left_norm * right_norm)
    }
}

pub fn similar_keys(key: &str, existing: &[String]) -> Vec<String> {
    similar_keys_with_policy(key, existing, &KeyPolicy::default())
}

pub fn similar_keys_with_policy(key: &str, existing: &[String], policy: &KeyPolicy) -> Vec<String> {
    let segments: Vec<&str> = key
        .split(|character| policy.similar_key_separators.contains(&character))
        .filter(|part| !part.is_empty())
        .collect();
    let mut similar: Vec<String> = existing
        .iter()
        .filter(|other| other.as_str() != key)
        .filter(|other| {
            other
                .split(|character| policy.similar_key_separators.contains(&character))
                .any(|part| segments.contains(&part))
                || edit_distance_within(key, other, policy.similar_edit_distance)
        })
        .cloned()
        .collect();
    similar.sort();
    similar.dedup();
    similar.truncate(policy.max_similar_keys);
    similar
}

pub fn similar_keys_with_memory_policy(
    key: &str,
    existing: &[String],
    policy: &crate::policy::MemoryPolicy,
) -> Vec<String> {
    similar_keys_with_policy(key, existing, &policy.keys)
}

fn edit_distance_within(left: &str, right: &str, limit: usize) -> bool {
    let left_chars: Vec<char> = left.chars().collect();
    let right: Vec<char> = right.chars().collect();
    if left_chars.len().abs_diff(right.len()) > limit {
        return false;
    }
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    for (row, left_char) in left_chars.iter().enumerate() {
        let mut current = vec![row + 1];
        for (column, right_char) in right.iter().enumerate() {
            let substitution = previous[column] + usize::from(*left_char != *right_char);
            current.push(
                substitution
                    .min(previous[column + 1] + 1)
                    .min(current[column] + 1),
            );
        }
        if current.iter().copied().min().unwrap_or(usize::MAX) > limit {
            return false;
        }
        previous = current;
    }
    previous[right.len()] <= limit
}

pub fn preview(text: &str, max_chars: usize) -> String {
    let flattened: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flattened.chars().count() <= max_chars {
        flattened
    } else {
        let mut cut: String = flattened.chars().take(max_chars).collect();
        cut.push_str("...");
        cut
    }
}

pub fn key_annotation(key: &str, superseded: bool) -> String {
    if superseded {
        format!("[superseded: newer note for {key} exists]")
    } else {
        format!("[key: {key}]")
    }
}

pub fn render_keyed_note(note: &KeyedNote) -> String {
    let mut lines = vec![format!("key: {}", note.key)];
    if note.replaced == 0 {
        lines.push("supersedes: no earlier note".to_owned());
    } else {
        let plural = if note.replaced == 1 { "note" } else { "notes" };
        let mut line = format!("supersedes: {} earlier {plural}", note.replaced);
        if let Some(preview) = &note.replaced_preview {
            line.push_str(&format!(" (most recent replaced: \"{preview}\")"));
        }
        lines.push(line);
    }
    if !note.similar.is_empty() {
        lines.push(format!(
            "similar existing keys (check this is not a duplicate topic): {}",
            note.similar.join(", ")
        ));
    }
    if let Some(previous) = &note.possible_previous {
        lines.push(format!(
            "possible earlier version under key {}: \"{}\" - if this note replaces it, record it again with key {}",
            previous.key, previous.preview, previous.key
        ));
    }
    lines.join("\n")
}

pub const KEY_USAGE: &str = "Optional stable key for a decision, such as release.codename. Reuse the same key to replace an earlier decision; the newest note for a key is current and older ones are marked superseded. Use specific keys and avoid broad ones like release or architecture. Record one decision per note and key (for example release.codename and release.port separately). If the response names a possible earlier version, re-record with that key when it is the same decision.";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Kind;

    fn segment(key: Option<&str>, source: &str, seconds: i64, id: u128) -> Segment {
        Segment {
            id: Uuid::from_u128(id),
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            kind: Kind::Decision,
            text: source.into(),
            source_id: source.into(),
            chunk_index: 0,
            ts: DateTime::from_timestamp(seconds, 0).unwrap(),
            tool: None,
            recalled: false,
            key: key.map(str::to_owned),
            path: None,
            paths: Vec::new(),
        }
    }

    #[test]
    fn normalization_maps_separators_and_lowercases() {
        assert_eq!(
            normalize_key("Release Codename").unwrap(),
            "release.codename"
        );
        assert_eq!(
            normalize_key("release_codename").unwrap(),
            "release.codename"
        );
        assert_eq!(
            normalize_key("release/codename").unwrap(),
            "release.codename"
        );
        assert_eq!(
            normalize_key("release:codename").unwrap(),
            "release.codename"
        );
        assert_eq!(normalize_key("  a \t\n b  ").unwrap(), "a.b");
        assert_eq!(normalize_key("a..b___c").unwrap(), "a.b.c");
        assert_eq!(normalize_key(".a.").unwrap(), "a");
        assert_eq!(normalize_key("db-engine.v2").unwrap(), "db-engine.v2");
        assert_eq!(normalize_key("A").unwrap(), "a");
    }

    #[test]
    fn normalization_rejects_invalid_keys() {
        assert_eq!(normalize_key(""), Err(KeyError::Empty));
        assert_eq!(normalize_key(" ._/: "), Err(KeyError::Empty));
        assert_eq!(normalize_key("a$b"), Err(KeyError::InvalidCharacter('$')));
        assert_eq!(
            normalize_key("caf\u{e9}"),
            Err(KeyError::InvalidCharacter('\u{e9}'))
        );
        assert_eq!(normalize_key("a,b"), Err(KeyError::InvalidCharacter(',')));
        assert!(normalize_key(&"a".repeat(64)).is_ok());
        assert_eq!(
            normalize_key(&"a".repeat(65)),
            Err(KeyError::TooLong { length: 65 })
        );
        assert!(normalize_key(&format!(".{}.", "a".repeat(64))).is_ok());
    }

    #[test]
    fn latest_per_key_orders_by_timestamp_then_id() {
        let segments = vec![
            segment(Some("k"), "late-ingest-old", 10, 9),
            segment(Some("k"), "newest", 30, 1),
            segment(Some("k"), "older", 20, 5),
            segment(Some("tie"), "tie-low", 5, 1),
            segment(Some("tie"), "tie-high", 5, 2),
            segment(None, "plain", 99, 7),
        ];
        let latest = latest_per_key(&segments);
        assert_eq!(latest.len(), 2);
        assert_eq!(latest["k"].source_id, "newest");
        assert_eq!(latest["tie"].source_id, "tie-high");
        let mut reversed = segments;
        reversed.reverse();
        assert_eq!(latest, latest_per_key(&reversed));
    }

    #[test]
    fn similar_keys_share_a_segment_or_are_close() {
        let existing: Vec<String> = [
            "release.codename",
            "release.version",
            "db.engine",
            "release.codenam",
            "unrelated",
            "x1",
            "x2",
            "x3",
            "x4",
            "x5",
            "x6",
        ]
        .iter()
        .map(|key| (*key).to_owned())
        .collect();
        assert_eq!(
            similar_keys("release.codename", &existing),
            ["release.codenam", "release.version"]
        );
        assert!(similar_keys("db.engine", &existing).is_empty());
        let near: Vec<String> = (1..=8).map(|index| format!("k{index}")).collect();
        assert_eq!(similar_keys("k0", &near).len(), 5);
    }

    #[test]
    fn keyed_note_rendering_states_replacement_and_similar_keys() {
        let first = KeyedNote {
            key: "release.codename".into(),
            replaced: 0,
            replaced_preview: None,
            similar: Vec::new(),
            possible_previous: None,
        };
        assert_eq!(
            render_keyed_note(&first),
            "key: release.codename\nsupersedes: no earlier note"
        );
        let later = KeyedNote {
            key: "release.codename".into(),
            replaced: 2,
            replaced_preview: Some("codename is Alpha".into()),
            similar: vec!["release.version".into()],
            possible_previous: None,
        };
        assert_eq!(
            render_keyed_note(&later),
            "key: release.codename\nsupersedes: 2 earlier notes (most recent replaced: \"codename is Alpha\")\nsimilar existing keys (check this is not a duplicate topic): release.version"
        );
    }

    #[test]
    fn possible_previous_renders_and_is_omitted_when_absent() {
        let suggested = KeyedNote {
            key: "release.codename".into(),
            replaced: 0,
            replaced_preview: None,
            similar: Vec::new(),
            possible_previous: Some(crate::protocol::PossiblePrevious {
                key: "release.identity".into(),
                preview: "named Osprey".into(),
            }),
        };
        assert_eq!(
            render_keyed_note(&suggested),
            "key: release.codename\nsupersedes: no earlier note\npossible earlier version under key release.identity: \"named Osprey\" - if this note replaces it, record it again with key release.identity"
        );
        let plain = KeyedNote {
            possible_previous: None,
            ..suggested
        };
        let encoded = serde_json::to_string(&plain).unwrap();
        assert!(!encoded.contains("possible_previous"));
        let decoded: KeyedNote = serde_json::from_str(r#"{"key":"a","replaced":0}"#).unwrap();
        assert!(decoded.possible_previous.is_none());
    }

    #[test]
    fn cosine_similarity_is_scale_free_and_zero_safe() {
        assert!((cosine_similarity(&[1.0, 0.0], &[2.0, 0.0]) - 1.0).abs() < 1e-6);
        assert_eq!(cosine_similarity(&[0.0, 0.0], &[1.0, 0.0]), 0.0);
        assert_eq!(cosine_similarity(&[1.0, 0.0], &[0.0, 1.0]), 0.0);
    }

    #[test]
    fn preview_flattens_and_truncates() {
        assert_eq!(preview("a  b\nc", 80), "a b c");
        assert_eq!(
            preview(&"x".repeat(100), 80),
            format!("{}...", "x".repeat(80))
        );
    }
}
