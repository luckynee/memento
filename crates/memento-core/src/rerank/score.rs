use chrono::{DateTime, Utc};

use crate::absence::is_absence_statement;
use crate::protocol::Kind;
use crate::segment::Segment;

use super::{Candidate, RerankConfig};

pub const QUESTION_START_WORDS: &[&str] = &[
    "who", "what", "which", "when", "where", "why", "how", "is", "are", "does", "do", "did", "can",
    "could", "should",
];
pub const IDENTIFIER_SEPARATORS: &[char] = &['_', '.', '/', '-'];

#[derive(Debug, Clone, Copy)]
pub(super) struct ScoreParts {
    pub fused: f32,
    pub normalized: f32,
    pub question_factor: f32,
    pub absence_factor: f32,
    pub prose_command_factor: f32,
    pub recency: f32,
    pub identifier_bonus: f32,
    pub score: f32,
}

struct QueryScale<'a> {
    identifiers: Vec<&'a str>,
    bonus_identifiers: Vec<&'a str>,
    has_flag: bool,
    max_fused: f32,
    newest: DateTime<Utc>,
    half_life_secs: f64,
}

pub(super) fn score_candidates(
    query: &str,
    candidates: Vec<Candidate>,
    config: &RerankConfig,
) -> Option<Vec<(ScoreParts, Segment)>> {
    let newest = candidates
        .iter()
        .map(|candidate| candidate.segment.ts)
        .max()?;
    let identifiers: Vec<&str> = query
        .split_whitespace()
        .map(|token| token.trim_matches(|ch: char| !ch.is_alphanumeric()))
        .filter(|token| is_identifier(token))
        .collect();
    let bonus_identifiers = discriminative_identifiers(
        &identifiers,
        &candidates,
        config.identifier_max_candidate_matches,
    );
    let scale = QueryScale {
        identifiers,
        bonus_identifiers,
        has_flag: query.split_whitespace().any(|token| {
            token
                .strip_prefix("--")
                .or_else(|| token.strip_prefix('-'))
                .and_then(|rest| rest.chars().next())
                .is_some_and(char::is_alphanumeric)
        }),
        max_fused: candidates
            .iter()
            .map(|candidate| candidate.fused_score)
            .fold(f32::NEG_INFINITY, f32::max),
        newest,
        half_life_secs: config.half_life.num_seconds() as f64
            + f64::from(config.half_life.subsec_nanos()) / 1_000_000_000.0,
    };
    Some(
        candidates
            .into_iter()
            .map(|candidate| {
                let parts = score_candidate(&candidate, &scale, config);
                (parts, candidate.segment)
            })
            .collect(),
    )
}

fn score_candidate(
    candidate: &Candidate,
    scale: &QueryScale<'_>,
    config: &RerankConfig,
) -> ScoreParts {
    let segment = &candidate.segment;
    let normalized = if scale.max_fused > 0.0 {
        candidate.fused_score / scale.max_fused
    } else {
        0.0
    };
    let question_factor = if segment.kind == Kind::UserRequest && is_question(&segment.text) {
        config.question_request_factor
    } else {
        1.0
    };
    let absence_factor = if is_absence_statement(&segment.text) {
        config.absence_factor
    } else {
        1.0
    };
    let prose_command_factor =
        if scale.identifiers.is_empty() && !scale.has_flag && segment.kind == Kind::Command {
            config.prose_command_factor
        } else {
            1.0
        };
    let factored = normalized * question_factor * absence_factor * prose_command_factor;
    let age = scale.newest.signed_duration_since(segment.ts);
    let recency = config.recency_weight * recency_decay(age, scale.half_life_secs);
    let identifier_bonus = identifier_bonus(segment, &scale.bonus_identifiers, config);
    ScoreParts {
        fused: candidate.fused_score,
        normalized,
        question_factor,
        absence_factor,
        prose_command_factor,
        recency,
        identifier_bonus,
        score: factored + recency + identifier_bonus,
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

fn discriminative_identifiers<'a>(
    identifiers: &[&'a str],
    candidates: &[Candidate],
    max_candidate_matches: Option<usize>,
) -> Vec<&'a str> {
    let Some(max_candidate_matches) = max_candidate_matches else {
        return identifiers.to_vec();
    };
    identifiers
        .iter()
        .copied()
        .filter(|identifier| {
            candidates
                .iter()
                .filter(|candidate| segment_mentions(&candidate.segment, identifier))
                .take(max_candidate_matches.saturating_add(1))
                .count()
                <= max_candidate_matches
        })
        .collect()
}

fn segment_mentions(segment: &Segment, identifier: &str) -> bool {
    contains_identifier(&segment.text, identifier)
        || segment
            .path
            .as_deref()
            .is_some_and(|path| contains_identifier(path, identifier))
}

fn identifier_bonus(segment: &Segment, identifiers: &[&str], config: &RerankConfig) -> f32 {
    let matched_identifiers = identifiers
        .iter()
        .filter(|identifier| segment_mentions(segment, identifier))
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
        Kind::AssistantNote | Kind::Reasoning => 1,
        Kind::Decision => 2,
        Kind::Constraint => 3,
        Kind::Task => 4,
        Kind::FileChange => 5,
        Kind::Command => 6,
        Kind::FileRef => 7,
    }
}
