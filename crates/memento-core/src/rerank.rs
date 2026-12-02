use std::collections::{HashMap, HashSet};

use chrono::Duration;

use crate::absence::is_absence_statement;
use crate::key::KeyLatest;
use crate::narration::is_progress_narration;
use crate::protocol::{Kind, SearchHit};
use crate::segment::Segment;

const QUESTION_RRF_FACTOR: f32 = 0.6;
const ABSENCE_RRF_FACTOR: f32 = 0.4;

#[derive(Debug, Clone)]
pub struct Candidate {
    pub segment: Segment,
    pub fused_score: f32,
}

#[derive(Debug, Clone)]
pub struct RerankConfig {
    pub recency_weight: f32,
    pub half_life: Duration,
    pub exact_match_bonus: f32,
    pub prose_command_factor: f32,
    pub drop_progress_narration: bool,
}

impl Default for RerankConfig {
    fn default() -> Self {
        Self {
            recency_weight: 0.15,
            half_life: Duration::hours(24),
            exact_match_bonus: 0.5,
            prose_command_factor: 0.6,
            drop_progress_narration: true,
        }
    }
}

pub type LatestKeys = HashMap<(String, String), KeyLatest>;

pub fn rerank(
    query: &str,
    candidates: Vec<Candidate>,
    config: &RerankConfig,
    k: usize,
) -> Vec<SearchHit> {
    rerank_keyed(query, candidates, config, k, &LatestKeys::new())
}

fn is_superseded(segment: &Segment, latest: &LatestKeys) -> bool {
    segment.key.as_ref().is_some_and(|key| {
        latest
            .get(&(segment.project.clone(), key.clone()))
            .is_some_and(|current| !current.is_same_note(segment))
    })
}

pub fn rerank_keyed(
    query: &str,
    candidates: Vec<Candidate>,
    config: &RerankConfig,
    k: usize,
    latest: &LatestKeys,
) -> Vec<SearchHit> {
    rerank_with_currents(query, candidates, config, k, latest, &HashMap::new())
}

pub fn rerank_with_currents(
    query: &str,
    mut candidates: Vec<Candidate>,
    config: &RerankConfig,
    k: usize,
    latest: &LatestKeys,
    currents: &HashMap<(String, String), Segment>,
) -> Vec<SearchHit> {
    if config.drop_progress_narration {
        candidates.retain(|candidate| {
            !matches!(candidate.segment.kind, Kind::AssistantNote | Kind::Task)
                || !is_progress_narration(&candidate.segment.text)
        });
    }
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
    let Some(newest) = candidates
        .iter()
        .map(|candidate| candidate.segment.ts)
        .max()
    else {
        return Vec::new();
    };
    let max_fused = candidates
        .iter()
        .map(|candidate| candidate.fused_score)
        .fold(f32::NEG_INFINITY, f32::max);
    let half_life_secs = config.half_life.num_seconds() as f64
        + f64::from(config.half_life.subsec_nanos()) / 1_000_000_000.0;
    let mut scored: Vec<_> = candidates
        .into_iter()
        .map(|candidate| {
            let normalized = if max_fused > 0.0 {
                candidate.fused_score / max_fused
            } else {
                0.0
            };
            let normalized = if candidate.segment.kind == Kind::UserRequest
                && is_question(&candidate.segment.text)
            {
                normalized * QUESTION_RRF_FACTOR
            } else {
                normalized
            };
            let normalized = if is_absence_statement(&candidate.segment.text) {
                normalized * ABSENCE_RRF_FACTOR
            } else {
                normalized
            };
            let normalized =
                if identifiers.is_empty() && !has_flag && candidate.segment.kind == Kind::Command {
                    normalized * config.prose_command_factor
                } else {
                    normalized
                };
            let age = newest.signed_duration_since(candidate.segment.ts);
            let age_secs =
                age.num_seconds() as f64 + f64::from(age.subsec_nanos()) / 1_000_000_000.0;
            let decay = if half_life_secs > 0.0 {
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
            };
            let matched_identifiers = identifiers
                .iter()
                .filter(|identifier| {
                    contains_identifier(&candidate.segment.text, identifier)
                        || candidate
                            .segment
                            .path
                            .as_deref()
                            .is_some_and(|path| contains_identifier(path, identifier))
                })
                .count();
            let bonus = if identifiers.is_empty() {
                0.0
            } else {
                config.exact_match_bonus * matched_identifiers as f32 / identifiers.len() as f32
            };
            (
                normalized + config.recency_weight * decay + bonus,
                candidate.segment,
            )
        })
        .collect();
    let demote_recalled = scored.iter().any(|(_, segment)| {
        !segment.recalled
            && (!matches!(segment.kind, Kind::AssistantNote | Kind::Task)
                || !is_progress_narration(&segment.text))
    });
    scored.sort_by(|(left_score, left), (right_score, right)| {
        (demote_recalled && left.recalled)
            .cmp(&(demote_recalled && right.recalled))
            .then_with(|| right_score.total_cmp(left_score))
            .then_with(|| right.ts.cmp(&left.ts))
            .then_with(|| left.source_id.cmp(&right.source_id))
            .then_with(|| left.chunk_index.cmp(&right.chunk_index))
            .then_with(|| left.id.cmp(&right.id))
            .then_with(|| left.session.cmp(&right.session))
            .then_with(|| left.text.cmp(&right.text))
            .then_with(|| left.path.cmp(&right.path))
            .then_with(|| kind_order(left.kind).cmp(&kind_order(right.kind)))
    });
    let mut seen_sources = HashSet::new();
    let deduplicated: Vec<(f32, Segment)> = scored
        .into_iter()
        .filter(|(_, segment)| {
            segment.source_id.is_empty()
                || seen_sources.insert((
                    segment.harness.clone(),
                    segment.session.clone(),
                    segment.source_id.clone(),
                ))
        })
        .collect();
    arrange_keyed(deduplicated, latest, currents)
        .into_iter()
        .take(k)
        .map(|(score, segment)| {
            let superseded = is_superseded(&segment, latest);
            SearchHit {
                id: segment.id,
                score,
                kind: segment.kind,
                text: segment.text,
                harness: segment.harness,
                session: segment.session,
                ts: segment.ts,
                path: segment.path,
                key: segment.key,
                superseded,
            }
        })
        .collect()
}

fn group_of(segment: &Segment, latest: &LatestKeys) -> Option<(String, String)> {
    let key = segment.key.as_ref()?;
    let group = (segment.project.clone(), key.clone());
    latest.contains_key(&group).then_some(group)
}

fn arrange_keyed(
    ordered: Vec<(f32, Segment)>,
    latest: &LatestKeys,
    currents: &HashMap<(String, String), Segment>,
) -> Vec<(f32, Segment)> {
    if latest.is_empty() {
        return ordered;
    }
    let mut groups: HashMap<(String, String), (bool, Option<usize>)> = HashMap::new();
    for (index, (_, segment)) in ordered.iter().enumerate() {
        let Some(group) = group_of(segment, latest) else {
            continue;
        };
        let entry = groups.entry(group.clone()).or_insert((false, None));
        if !is_superseded(segment, latest) {
            entry.0 = true;
        } else {
            let newer = match entry.1 {
                None => true,
                Some(best) => {
                    let best = &ordered[best].1;
                    (segment.ts, segment.id) > (best.ts, best.id)
                }
            };
            if newer {
                entry.1 = Some(index);
            }
        }
    }
    let mut placed: HashSet<(String, String)> = HashSet::new();
    let mut arranged = Vec::with_capacity(ordered.len());
    let mut tail = Vec::new();
    for (index, (score, segment)) in ordered.iter().enumerate() {
        let Some(group) = group_of(segment, latest) else {
            arranged.push((*score, segment.clone()));
            continue;
        };
        let (current_is_candidate, newest_superseded) = groups[&group];
        let current_known = current_is_candidate || currents.contains_key(&group);
        if !current_known {
            if is_superseded(segment, latest) {
                tail.push((*score, segment.clone()));
            } else {
                arranged.push((*score, segment.clone()));
            }
            continue;
        }
        if placed.insert(group.clone()) {
            let current = ordered
                .iter()
                .find(|(_, candidate)| {
                    group_of(candidate, latest).as_ref() == Some(&group)
                        && !is_superseded(candidate, latest)
                })
                .map(|(current_score, candidate)| (*current_score, candidate.clone()))
                .or_else(|| {
                    currents
                        .get(&group)
                        .map(|fetched| (*score, fetched.clone()))
                });
            if let Some(current) = current {
                arranged.push(current);
            }
            if let Some(superseded_index) = newest_superseded {
                let (superseded_score, superseded) = &ordered[superseded_index];
                arranged.push((*superseded_score, superseded.clone()));
            }
        }
        if is_superseded(segment, latest) && newest_superseded != Some(index) {
            tail.push((*score, segment.clone()));
        }
    }
    arranged.extend(tail);
    arranged
}

fn is_question(text: &str) -> bool {
    let text = text.trim();
    text.ends_with('?')
        || text.split_whitespace().next().is_some_and(|word| {
            [
                "who", "what", "which", "when", "where", "why", "how", "is", "are", "does", "do",
                "did", "can", "could", "should",
            ]
            .iter()
            .any(|question_word| word.eq_ignore_ascii_case(question_word))
        })
}

fn contains_identifier(text: &str, identifier: &str) -> bool {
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

fn is_identifier(token: &str) -> bool {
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
            && matches!(part[1], '_' | '.' | '/' | '-')
            && part[2].is_alphanumeric()
    }) || chars.windows(4).any(|part| {
        part[0].is_alphanumeric() && part[1] == ':' && part[2] == ':' && part[3].is_alphanumeric()
    });
    mixed_digits || camel_case || separated
}

fn kind_order(kind: Kind) -> u8 {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Kind;
    use uuid::Uuid;

    fn candidate(source: &str, hours: i64, score: f32) -> Candidate {
        Candidate {
            segment: Segment {
                id: Uuid::from_u128(source.bytes().map(u128::from).sum()),
                harness: "h".into(),
                project: "p".into(),
                session: "s".into(),
                kind: Kind::UserRequest,
                text: source.into(),
                source_id: source.into(),
                chunk_index: 0,
                ts: "2026-01-01T00:00:00Z"
                    .parse::<chrono::DateTime<chrono::Utc>>()
                    .unwrap()
                    + Duration::hours(hours),
                tool: None,
                recalled: false,
                key: None,
                path: None,
                paths: Vec::new(),
            },
            fused_score: score,
        }
    }

    #[test]
    fn progress_narration_is_filtered_before_normalization_and_recency() {
        let mut candidates = Vec::new();
        for (index, kind) in [
            Kind::AssistantNote,
            Kind::Task,
            Kind::UserRequest,
            Kind::Decision,
            Kind::Constraint,
            Kind::Command,
            Kind::FileRef,
            Kind::FileChange,
        ]
        .into_iter()
        .enumerate()
        {
            let mut item = candidate(&format!("kind-{index}"), 0, 1.0);
            item.segment.kind = kind;
            item.segment.text = "I'll check the logs.".into();
            if matches!(kind, Kind::AssistantNote | Kind::Task) {
                item.segment.ts += Duration::hours(24);
                item.fused_score = 10.0;
            }
            candidates.push(item);
        }
        let mut note = candidate("note", 0, 1.0);
        note.segment.kind = Kind::AssistantNote;
        note.segment.text = "The logs are clean.".into();
        candidates.push(note);

        let hits = rerank("logs", candidates.clone(), &RerankConfig::default(), 20);
        assert_eq!(hits.len(), 7);
        assert!(!hits.iter().any(|hit| {
            matches!(hit.kind, Kind::AssistantNote | Kind::Task)
                && hit.text == "I'll check the logs."
        }));
        assert!(hits.iter().any(|hit| hit.kind == Kind::UserRequest));
        assert!(hits.iter().any(|hit| hit.text == "The logs are clean."));
        assert!(hits.iter().all(|hit| (hit.score - 1.15).abs() < 0.00001
            || hit.kind == Kind::Command && (hit.score - 0.75).abs() < 0.00001));
        let mut reversed = candidates.clone();
        reversed.reverse();
        assert_eq!(hits, rerank("logs", reversed, &RerankConfig::default(), 20));

        let config = RerankConfig {
            drop_progress_narration: false,
            ..RerankConfig::default()
        };
        assert_eq!(rerank("logs", candidates, &config, 20).len(), 9);
        let mut dropped = candidate("dropped", 0, 1.0);
        dropped.segment.kind = Kind::Task;
        dropped.segment.text = "Checking logs".into();
        assert!(rerank("logs", vec![dropped], &RerankConfig::default(), 1).is_empty());
    }

    #[test]
    fn normalization_and_recency_use_newest_candidate() {
        let hits = rerank(
            "search",
            vec![candidate("old", 0, 2.0), candidate("new", 24, 1.0)],
            &RerankConfig::default(),
            10,
        );
        assert_eq!(hits[0].text, "old");
        assert_eq!(hits[0].harness, "h");
        assert!((hits[0].score - 1.075).abs() < 0.00001);
        assert!((hits[1].score - 0.65).abs() < 0.00001);
    }

    #[test]
    fn ties_are_deterministic_and_k_is_respected() {
        let config = RerankConfig {
            recency_weight: 0.0,
            ..RerankConfig::default()
        };
        let candidates = vec![
            candidate("b", 1, 1.0),
            candidate("a", 1, 1.0),
            candidate("old", 0, 1.0),
        ];
        let hits = rerank("search", candidates.clone(), &config, 2);
        assert_eq!(
            hits.iter().map(|hit| hit.text.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
        let mut reversed = candidates;
        reversed.reverse();
        assert_eq!(hits, rerank("search", reversed, &config, 2));
        assert!(rerank("search", Vec::new(), &config, 3).is_empty());
        assert!(rerank("search", vec![candidate("a", 0, 1.0)], &config, 0).is_empty());
    }

    #[test]
    fn distinct_messages_keep_the_best_chunk_and_fill_k() {
        let mut weaker = candidate("message", 0, 0.9);
        weaker.segment.chunk_index = 0;
        weaker.segment.text = "weaker chunk".into();
        let mut best = candidate("message", 0, 1.0);
        best.segment.chunk_index = 1;
        best.segment.text = "best chunk".into();
        let mut other_session = candidate("message", 0, 0.7);
        other_session.segment.session = "other".into();
        other_session.segment.text = "other session".into();
        let mut other_harness = candidate("message", 0, 0.6);
        other_harness.segment.harness = "other".into();
        other_harness.segment.text = "other harness".into();
        let mut missing_one = candidate("", 0, 0.5);
        missing_one.segment.text = "missing one".into();
        let mut missing_two = candidate("", 0, 0.4);
        missing_two.segment.text = "missing two".into();
        let candidates = vec![
            weaker,
            best,
            candidate("next", 0, 0.8),
            other_session,
            other_harness,
            missing_one,
            missing_two,
        ];
        let hits = rerank("search", candidates.clone(), &RerankConfig::default(), 6);
        assert_eq!(
            hits.iter().map(|hit| hit.text.as_str()).collect::<Vec<_>>(),
            [
                "best chunk",
                "next",
                "other session",
                "other harness",
                "missing one",
                "missing two"
            ]
        );
        let mut reversed = candidates;
        reversed.reverse();
        assert_eq!(
            hits,
            rerank("search", reversed, &RerankConfig::default(), 6)
        );
    }

    #[test]
    fn equal_scored_chunks_select_deterministically() {
        let mut later = candidate("message", 0, 1.0);
        later.segment.chunk_index = 1;
        later.segment.text = "later".into();
        let mut earlier = candidate("message", 0, 1.0);
        earlier.segment.text = "earlier".into();
        let hits = rerank(
            "search",
            vec![later.clone(), earlier.clone()],
            &RerankConfig::default(),
            2,
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].text, "earlier");
        assert_eq!(
            hits,
            rerank("search", vec![earlier, later], &RerankConfig::default(), 2)
        );
    }

    #[test]
    fn zero_scores_only_get_recency() {
        let hits = rerank(
            "search",
            vec![candidate("old", 0, 0.0), candidate("new", 24, 0.0)],
            &RerankConfig::default(),
            2,
        );
        assert_eq!(hits[0].text, "new");
        assert!((hits[0].score - 0.15).abs() < 0.00001);
        assert!((hits[1].score - 0.075).abs() < 0.00001);
    }

    #[test]
    fn answering_notes_rank_above_questions_with_higher_fused_scores() {
        for kind in [Kind::AssistantNote, Kind::Decision] {
            let question = candidate("Who is the QA sign-off owner?", 0, 1.0);
            let mut answer = candidate("QA sign-off owner is Dana Reyes.", 0, 0.8);
            answer.segment.kind = kind;
            let hits = rerank(
                "QA sign-off owner",
                vec![question, answer],
                &RerankConfig::default(),
                2,
            );
            assert_eq!(hits[0].kind, kind);
        }
    }

    #[test]
    fn non_question_user_requests_are_not_penalized() {
        let hits = rerank(
            "QA owner",
            vec![candidate("Record the QA owner.", 0, 1.0)],
            &RerankConfig::default(),
            1,
        );
        assert!((hits[0].score - 1.15).abs() < 0.00001);
        assert!(is_question("  WHO owns this  "));
        assert!(is_question("Tell me the owner?  "));
        assert!(!is_question("Record the owner."));
    }

    #[test]
    fn absence_only_hits_rank_below_facts() {
        let mut absence = candidate("absence", 0, 1.0);
        absence.segment.kind = Kind::AssistantNote;
        absence.segment.text = "Deploy window: not recorded.".into();
        let mut fact = candidate("fact", 0, 0.7);
        fact.segment.kind = Kind::AssistantNote;
        fact.segment.text = "Deploy window: Friday.".into();
        let hits = rerank(
            "deploy window",
            vec![absence, fact],
            &RerankConfig::default(),
            2,
        );
        assert_eq!(hits[0].text, "Deploy window: Friday.");
        assert!((hits[1].score - 0.55).abs() < 0.00001);
    }

    #[test]
    fn prose_query_demotes_only_commands() {
        let mut command = candidate("a command", 0, 1.0);
        command.segment.kind = Kind::Command;
        let mut note = candidate("z note", 0, 1.0);
        note.segment.kind = Kind::AssistantNote;
        let config = RerankConfig {
            prose_command_factor: 0.6,
            ..RerankConfig::default()
        };
        let hits = rerank("what was decided", vec![command, note], &config, 2);
        assert_eq!(hits[0].kind, Kind::AssistantNote);
        assert_eq!(hits[1].kind, Kind::Command);
        assert!((hits[0].score - 1.15).abs() < 0.00001);
        assert!((hits[1].score - 0.75).abs() < 0.00001);
    }

    #[test]
    fn identifier_query_keeps_command_at_full_weight() {
        let mut command = candidate("command", 0, 1.0);
        command.segment.kind = Kind::Command;
        let config = RerankConfig {
            prose_command_factor: 0.4,
            ..RerankConfig::default()
        };
        for query in ["src/main.rs", "module::name", "item2", "camelCase"] {
            let hits = rerank(query, vec![command.clone()], &config, 1);
            assert!((hits[0].score - 1.15).abs() < 0.00001);
        }
    }

    #[test]
    fn flag_query_keeps_command_at_full_weight_without_identifier_bonus() {
        let mut command = candidate("command", 0, 1.0);
        command.segment.kind = Kind::Command;
        command.segment.text = "--verbose --dry-run -k".into();
        let config = RerankConfig {
            prose_command_factor: 0.4,
            ..RerankConfig::default()
        };
        for query in ["--verbose", "use --dry-run", "-k"] {
            let hits = rerank(query, vec![command.clone()], &config, 1);
            assert!((hits[0].score - 1.15).abs() < 0.00001, "{query}");
        }
        for query in ["-", "--", "---verbose", "-?"] {
            let hits = rerank(query, vec![command.clone()], &config, 1);
            assert!((hits[0].score - 0.55).abs() < 0.00001, "{query}");
        }
    }

    #[test]
    fn command_factor_one_is_a_no_op() {
        let mut command = candidate("command", 0, 1.0);
        command.segment.kind = Kind::Command;
        let config = RerankConfig {
            prose_command_factor: 1.0,
            ..RerankConfig::default()
        };
        let hits = rerank("what was decided", vec![command], &config, 1);
        assert!((hits[0].score - 1.15).abs() < 0.00001);
    }

    #[test]
    fn exact_identifier_beats_newer_semantic_neighbour() {
        let mut task = candidate("task", 24, 1.0);
        task.segment.kind = Kind::Task;
        task.segment.text = "fix retry deadline".into();
        let mut command = candidate("command", 0, 1.0);
        command.segment.kind = Kind::Command;
        command.segment.text = "deadline_exceeded_in_retry_loop".into();
        let hits = rerank(
            "deadline_exceeded_in_retry_loop",
            vec![task, command],
            &RerankConfig::default(),
            2,
        );
        assert_eq!(hits[0].kind, Kind::Command);
        assert!((hits[0].score - 1.575).abs() < 0.00001);
    }

    #[test]
    fn identifier_boundary_match_ranks_above_substrings() {
        let mut false_match = candidate("false", 0, 1.0);
        false_match.segment.kind = Kind::AssistantNote;
        false_match.segment.text = "sha1_v100_legacy and my_route_handler_old".into();
        let mut true_match = candidate("true", 0, 0.8);
        true_match.segment.kind = Kind::AssistantNote;
        true_match.segment.text = "Implemented route_handler for payment ledger.".into();
        let hits = rerank(
            "v1 route_handler",
            vec![false_match, true_match],
            &RerankConfig::default(),
            2,
        );
        assert_eq!(
            hits[0].text,
            "Implemented route_handler for payment ledger."
        );
        assert!((hits[0].score - 1.2).abs() < 0.00001);
        assert!((hits[1].score - 1.15).abs() < 0.00001);
    }

    #[test]
    fn partial_identifier_matches_receive_proportional_bonus() {
        let hits = rerank(
            "v1 route_handler",
            vec![candidate("route_handler", 0, 1.0)],
            &RerankConfig::default(),
            1,
        );
        assert!((hits[0].score - 1.4).abs() < 0.00001, "{}", hits[0].score);
    }

    #[test]
    fn identifiers_score_proportional_case_sensitive_matches_in_text_or_path() {
        let mut matched = candidate("match", 0, 1.0);
        matched.segment.text = "run camelCase with item2 and mod::name".into();
        matched.segment.path = Some("src/invoice-worker.rs".into());
        let mut partial = matched.clone();
        partial.segment.source_id = "partial".into();
        partial.segment.text = "run camelcase with item2 and mod::name".into();
        let query = r#""camelCase", (src/invoice-worker.rs) item2 mod::name"#;
        let hits = rerank(query, vec![partial, matched], &RerankConfig::default(), 2);
        assert!((hits[0].score - 1.65).abs() < 0.00001);
        assert!((hits[1].score - 1.525).abs() < 0.00001);
        assert!(hits[0].text.contains("camelCase"));
    }

    #[test]
    fn lowercase_hyphenated_words_are_not_identifiers() {
        for token in ["sign-off", "half-even", "follow-up", "invoice-worker"] {
            assert!(!is_identifier(token), "{token}");
        }
    }

    #[test]
    fn technical_identifiers_remain_identifiers() {
        for token in [
            "X-Tide-Sig-v2",
            "tw_recovery_v3",
            "src/invoice-worker.rs",
            "mod::name",
            "item2",
            "camelCase",
            "invoice-Worker",
        ] {
            assert!(is_identifier(token), "{token}");
        }
    }

    #[test]
    fn lowercase_hyphenated_prose_does_not_boost_file_changes() {
        let mut decision = candidate("decision", 0, 1.0);
        decision.segment.kind = Kind::Decision;
        decision.segment.text = "QA approval owner is Dana.".into();
        let mut file_change = candidate("file_change", 0, 0.8);
        file_change.segment.kind = Kind::FileChange;
        file_change.segment.text = "Update sign-off documentation.".into();
        let hits = rerank(
            "QA sign-off owner",
            vec![decision, file_change],
            &RerankConfig::default(),
            2,
        );
        assert_eq!(hits[0].kind, Kind::Decision);
        assert_eq!(hits[1].kind, Kind::FileChange);
    }

    #[test]
    fn identifier_boundaries_cover_all_identifier_characters() {
        for ch in ['a', '2', 'é', '_', '-'] {
            assert!(!contains_identifier(&format!("{ch}item2"), "item2"));
            assert!(!contains_identifier(&format!("item2{ch}"), "item2"));
        }
        assert!(contains_identifier("(item2),", "item2"));
        assert!(contains_identifier("item2.", "item2"));
        assert!(!contains_identifier("item2.rs", "item2"));
        assert!(contains_identifier("xitem2 item2", "item2"));
        assert!(!contains_identifier("Item2", "item2"));
        assert!(contains_identifier("edited src/foo.rs today", "foo.rs"));
        assert!(contains_identifier("mod::item2", "item2"));
    }

    #[test]
    fn plain_queries_do_not_get_identifier_bonus() {
        let hits = rerank(
            "fix retry deadline 123",
            vec![candidate("fix retry deadline 123", 0, 1.0)],
            &RerankConfig::default(),
            1,
        );
        assert!((hits[0].score - 1.15).abs() < 0.00001);
        for token in ["hello", "123", "foo-", "-foo", "FOO", "foo:bar"] {
            assert!(!is_identifier(token), "{token}");
        }
        for token in [
            "foo_bar",
            "foo.bar",
            "foo/bar",
            "foo::bar",
            "foo-Bar",
            "foo2",
            "camelCase",
        ] {
            assert!(is_identifier(token), "{token}");
        }
    }

    fn note(source: &str, text: &str, recalled: bool, score: f32) -> Candidate {
        let mut item = candidate(source, 0, score);
        item.segment.kind = Kind::AssistantNote;
        item.segment.text = text.into();
        item.segment.recalled = recalled;
        item
    }

    #[test]
    fn recalled_notes_rank_below_unflagged_candidates_but_are_kept() {
        let candidates = vec![
            note(
                "echo",
                "webhook idempotency keys decision restated",
                true,
                1.0,
            ),
            note("original", "we chose webhook idempotency keys", false, 0.4),
            candidate("seed", 0, 0.2),
        ];
        let hits = rerank("webhook decision", candidates, &RerankConfig::default(), 6);
        let order: Vec<&str> = hits.iter().map(|hit| hit.text.as_str()).collect();
        assert_eq!(order.len(), 3);
        assert_eq!(order[2], "webhook idempotency keys decision restated");
    }

    #[test]
    fn recalled_notes_keep_normal_order_when_nothing_else_is_ranked() {
        let candidates = vec![
            note("echo-a", "answer restated a", true, 1.0),
            note("echo-b", "answer restated b", true, 0.5),
        ];
        let hits = rerank("answer", candidates, &RerankConfig::default(), 6);
        assert_eq!(hits[0].text, "answer restated a");
        assert_eq!(hits.len(), 2);
    }

    #[test]
    fn order_is_unchanged_by_the_recalled_field_when_nothing_is_flagged() {
        let build = || {
            vec![
                note("a", "alpha note", false, 0.9),
                candidate("b", 3, 0.7),
                note("c", "gamma note", false, 0.5),
            ]
        };
        let first: Vec<_> = rerank("alpha", build(), &RerankConfig::default(), 6)
            .into_iter()
            .map(|hit| hit.id)
            .collect();
        let mut flagged_all = build();
        for item in &mut flagged_all {
            item.segment.recalled = true;
        }
        let second: Vec<_> = rerank("alpha", flagged_all, &RerankConfig::default(), 6)
            .into_iter()
            .map(|hit| hit.id)
            .collect();
        assert_eq!(first, second);
    }

    fn keyed(source: &str, key: &str, kind: Kind, hours: i64, score: f32) -> Candidate {
        let mut item = candidate(source, hours, score);
        item.segment.kind = kind;
        item.segment.key = Some(key.into());
        item
    }

    fn latest_of(candidates: &[&Candidate]) -> LatestKeys {
        let mut latest = LatestKeys::new();
        for (key, value) in crate::key::latest_per_key(candidates.iter().map(|item| &item.segment))
        {
            latest.insert(("p".to_owned(), key), value);
        }
        latest
    }

    #[test]
    fn superseded_notes_rank_after_current_notes_regardless_of_score() {
        let old = keyed("old", "release.codename", Kind::Decision, 0, 1.0);
        let new = keyed("new", "release.codename", Kind::Constraint, 5, 0.1);
        let plain = candidate("plain", 0, 0.05);
        let latest = latest_of(&[&old, &new]);
        let hits = rerank_keyed(
            "codename",
            vec![old, new, plain],
            &RerankConfig::default(),
            6,
            &latest,
        );
        let order: Vec<&str> = hits.iter().map(|hit| hit.text.as_str()).collect();
        assert_eq!(order, ["new", "old", "plain"]);
        assert_eq!(
            hits.iter().map(|hit| hit.superseded).collect::<Vec<_>>(),
            [false, true, false]
        );
        assert_eq!(hits[0].key.as_deref(), Some("release.codename"));
        assert_eq!(hits[2].key, None);
    }

    #[test]
    fn current_recalled_note_beats_superseded_unrecalled_note() {
        let mut old = keyed("old", "k.v", Kind::AssistantNote, 0, 1.0);
        old.segment.text = "old value".into();
        let mut new = keyed("new", "k.v", Kind::AssistantNote, 5, 0.2);
        new.segment.text = "new value restated".into();
        new.segment.recalled = true;
        let latest = latest_of(&[&old, &new]);
        let hits = rerank_keyed(
            "value",
            vec![old, new],
            &RerankConfig::default(),
            6,
            &latest,
        );
        assert_eq!(hits[0].text, "new value restated");
        assert!(!hits[0].superseded);
        assert!(hits[1].superseded);
    }

    #[test]
    fn different_keys_on_one_topic_do_not_suppress_each_other() {
        let first = keyed("a", "release.codename", Kind::Decision, 0, 1.0);
        let second = keyed("b", "release.version", Kind::Decision, 5, 0.9);
        let latest = latest_of(&[&first, &second]);
        let hits = rerank_keyed(
            "release",
            vec![first, second],
            &RerankConfig::default(),
            6,
            &latest,
        );
        assert!(hits.iter().all(|hit| !hit.superseded));
    }

    #[test]
    fn ranking_without_keys_is_identical_with_or_without_a_latest_map() {
        let build = || {
            vec![
                note("a", "alpha note", false, 0.9),
                candidate("b", 3, 0.7),
                note("c", "gamma note", true, 0.5),
                candidate("d", 1, 0.4),
            ]
        };
        let baseline = rerank("alpha", build(), &RerankConfig::default(), 6);
        let mut latest = LatestKeys::new();
        latest.insert(
            ("p".to_owned(), "other".to_owned()),
            KeyLatest {
                ts: "2026-01-01T00:00:00Z".parse().unwrap(),
                id: Uuid::from_u128(1),
                harness: "h".into(),
                session: "s".into(),
                source_id: "x".into(),
            },
        );
        let keyed_run = rerank_keyed("alpha", build(), &RerankConfig::default(), 6, &latest);
        assert_eq!(baseline, keyed_run);
        assert!(
            baseline
                .iter()
                .all(|hit| hit.key.is_none() && !hit.superseded)
        );
        let json = serde_json::to_value(&baseline[0]).unwrap();
        assert!(json.get("key").is_none());
        assert!(json.get("superseded").is_none());
    }

    fn currents_of(items: &[&Candidate]) -> HashMap<(String, String), Segment> {
        let latest = latest_of(items);
        let mut currents = HashMap::new();
        for item in items {
            let key = item.segment.key.clone().unwrap();
            let group = ("p".to_owned(), key);
            if latest[&group].is_same_note(&item.segment) {
                currents.insert(group, item.segment.clone());
            }
        }
        currents
    }

    fn texts(hits: &[SearchHit]) -> Vec<&str> {
        hits.iter().map(|hit| hit.text.as_str()).collect()
    }

    fn arranged(
        query: &str,
        candidates: Vec<Candidate>,
        all: &[&Candidate],
        k: usize,
    ) -> Vec<SearchHit> {
        rerank_with_currents(
            query,
            candidates,
            &RerankConfig::default(),
            k,
            &latest_of(all),
            &currents_of(all),
        )
    }

    #[test]
    fn wording_drift_inserts_current_at_the_old_notes_position() {
        let old = keyed("old", "k.v", Kind::AssistantNote, 0, 0.9);
        let new = keyed("new", "k.v", Kind::AssistantNote, 5, 0.1);
        let others = [
            candidate("a", 0, 1.0),
            candidate("b", 0, 0.8),
            candidate("c", 0, 0.7),
        ];
        let mut candidates = vec![old.clone()];
        candidates.extend(others);
        let hits = arranged("q", candidates, &[&old, &new], 3);
        assert_eq!(texts(&hits), ["a", "new", "old"]);
        assert_eq!(
            hits.iter().map(|hit| hit.superseded).collect::<Vec<_>>(),
            [false, false, true]
        );
    }

    #[test]
    fn historical_query_puts_current_first_then_old() {
        let old = keyed("old", "k.v", Kind::AssistantNote, 0, 1.0);
        let new = keyed("new", "k.v", Kind::AssistantNote, 5, 0.1);
        let hits = arranged(
            "q",
            vec![old.clone(), candidate("a", 0, 0.5)],
            &[&old, &new],
            2,
        );
        assert_eq!(texts(&hits), ["new", "old"]);
    }

    #[test]
    fn only_newest_superseded_version_sits_next_to_current() {
        let v1 = keyed("v1", "k.v", Kind::AssistantNote, 0, 1.0);
        let v2 = keyed("v2", "k.v", Kind::AssistantNote, 1, 0.9);
        let v3 = keyed("v3", "k.v", Kind::AssistantNote, 2, 0.8);
        let current = keyed("cur", "k.v", Kind::AssistantNote, 9, 0.1);
        let hits = arranged(
            "q",
            vec![v1.clone(), v2.clone(), v3.clone(), candidate("a", 0, 0.5)],
            &[&v1, &v2, &v3, &current],
            6,
        );
        assert_eq!(texts(&hits), ["cur", "v3", "a", "v1", "v2"]);
    }

    #[test]
    fn current_that_outranks_its_group_keeps_its_position() {
        let old = keyed("old", "k.v", Kind::AssistantNote, 0, 0.2);
        let new = keyed("new", "k.v", Kind::AssistantNote, 1, 1.0);
        let hits = arranged(
            "q",
            vec![old.clone(), new.clone(), candidate("a", 1, 0.9)],
            &[&old, &new],
            6,
        );
        assert_eq!(texts(&hits), ["new", "old", "a"]);
    }

    #[test]
    fn recalled_current_is_placed_by_the_group_rule() {
        let old = keyed("old", "k.v", Kind::AssistantNote, 0, 1.0);
        let mut new = keyed("new", "k.v", Kind::AssistantNote, 5, 0.2);
        new.segment.recalled = true;
        let hits = arranged(
            "q",
            vec![old.clone(), new.clone(), candidate("a", 0, 0.5)],
            &[&old, &new],
            6,
        );
        assert_eq!(texts(&hits)[..2], ["new", "old"]);
    }
}
