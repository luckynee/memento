use crate::absence::is_absence_statement;
use crate::protocol::Kind;
use crate::segment::Segment;

use super::{Candidate, RerankConfig};

pub const QUESTION_START_WORDS: &[&str] = &[
    "who", "what", "which", "when", "where", "why", "how", "is", "are", "does", "do", "did", "can",
    "could", "should",
];
pub const IDENTIFIER_SEPARATORS: &[char] = &['_', '.', '/', '-'];

pub(super) fn normalize_candidate_scores(
    query: &str,
    candidates: Vec<Candidate>,
    config: &RerankConfig,
    _policy: &crate::policy::MemoryPolicy,
) -> Option<Vec<(f32, Segment)>> {
    let identifiers: Vec<&str> = query
        .split_whitespace()
        .map(|token| token.trim_matches(|ch: char| !ch.is_alphanumeric()))
        .filter(|token| is_identifier(token))
        .collect();
    let has_flag = query.split_whitespace().any(|token| {
        token
            .strip_prefix("--")
            .or_else(|| token.strip_prefix('-'))
            .and_then(|rest| rest.chars().next())
            .is_some_and(char::is_alphanumeric)
    });
    let newest = candidates
        .iter()
        .map(|candidate| candidate.segment.ts)
        .max()?;
    let max_fused = candidates
        .iter()
        .map(|candidate| candidate.fused_score)
        .fold(f32::NEG_INFINITY, f32::max);
    let half_life_secs = config.half_life.num_seconds() as f64
        + f64::from(config.half_life.subsec_nanos()) / 1_000_000_000.0;
    let scored: Vec<_> = candidates
        .into_iter()
        .map(|candidate| {
            let normalized =
                normalized_fused_score(&candidate, max_fused, &identifiers, has_flag, config);
            let age = newest.signed_duration_since(candidate.segment.ts);
            let decay = recency_decay(age, half_life_secs);
            let bonus = identifier_bonus(&candidate.segment, &identifiers, config);
            (
                normalized + config.recency_weight * decay + bonus,
                candidate.segment,
            )
        })
        .collect();
    Some(scored)
}

fn normalized_fused_score(
    candidate: &Candidate,
    max_fused: f32,
    identifiers: &[&str],
    has_flag: bool,
    config: &RerankConfig,
) -> f32 {
    let normalized = if max_fused > 0.0 {
        candidate.fused_score / max_fused
    } else {
        0.0
    };
    let normalized =
        if candidate.segment.kind == Kind::UserRequest && is_question(&candidate.segment.text) {
            normalized * config.question_request_factor
        } else {
            normalized
        };
    let normalized = if is_absence_statement(&candidate.segment.text) {
        normalized * config.absence_factor
    } else {
        normalized
    };
    if identifiers.is_empty() && !has_flag && candidate.segment.kind == Kind::Command {
        normalized * config.prose_command_factor
    } else {
        normalized
    }
}

fn recency_decay(age: chrono::TimeDelta, half_life_secs: f64) -> f32 {
    let age_secs = age.num_seconds() as f64 + f64::from(age.subsec_nanos()) / 1_000_000_000.0;
    if half_life_secs > 0.0 {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "preserves the existing f64-to-f32 ranking arithmetic"
        )]
        {
            (-std::f64::consts::LN_2 * age_secs / half_life_secs).exp() as f32
        }
    } else if age_secs == 0.0 {
        1.0
    } else {
        0.0
    }
}

fn identifier_bonus(segment: &Segment, identifiers: &[&str], config: &RerankConfig) -> f32 {
    let matched_identifiers = identifiers
        .iter()
        .filter(|identifier| {
            contains_identifier(&segment.text, identifier)
                || segment
                    .path
                    .as_deref()
                    .is_some_and(|path| contains_identifier(path, identifier))
        })
        .count();
    if identifiers.is_empty() {
        0.0
    } else {
        config.exact_match_bonus * matched_identifiers as f32 / identifiers.len() as f32
    }
}

pub(super) fn is_question(text: &str) -> bool {
    let text = text.trim();
    text.ends_with('?')
        || text.split_whitespace().next().is_some_and(|word| {
            QUESTION_START_WORDS
                .iter()
                .any(|question_word| word.eq_ignore_ascii_case(question_word))
        })
}

pub(super) fn contains_identifier(text: &str, identifier: &str) -> bool {
    text.match_indices(identifier).any(|(start, matched)| {
        let before = text[..start].chars().next_back();
        let after = text[start + matched.len()..].chars().next();
        !before.is_some_and(is_identifier_character)
            && (!after.is_some_and(is_identifier_character)
                || after == Some('.')
                    && !text[start + matched.len() + 1..]
                        .chars()
                        .next()
                        .is_some_and(char::is_alphanumeric))
    })
}

fn is_identifier_character(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '.' | '-')
}

pub(super) fn is_identifier(token: &str) -> bool {
    if token.contains('-')
        && token.split('-').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|ch| ch.is_alphabetic() && ch.is_lowercase())
        })
    {
        return false;
    }
    let chars: Vec<char> = token.chars().collect();
    let mixed_digits =
        chars.iter().any(|ch| ch.is_alphabetic()) && chars.iter().any(|ch| ch.is_numeric());
    let camel_case = chars
        .windows(2)
        .any(|pair| pair[0].is_lowercase() && pair[1].is_uppercase());
    let separated = chars.windows(3).any(|part| {
        part[0].is_alphanumeric()
            && IDENTIFIER_SEPARATORS.contains(&part[1])
            && part[2].is_alphanumeric()
    }) || chars.windows(4).any(|part| {
        part[0].is_alphanumeric() && part[1] == ':' && part[2] == ':' && part[3].is_alphanumeric()
    });
    mixed_digits || camel_case || separated
}

pub(super) fn kind_order(kind: Kind) -> u8 {
    match kind {
        Kind::UserRequest => 0,
        Kind::AssistantNote => 1,
        Kind::Decision => 2,
        Kind::Constraint => 3,
        Kind::Task => 4,
        Kind::FileChange => 5,
        Kind::Command => 6,
        Kind::FileRef => 7,
    }
}
