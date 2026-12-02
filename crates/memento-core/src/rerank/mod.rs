use std::collections::{HashMap, HashSet};

use chrono::Duration;

use crate::narration::is_progress_narration;
use crate::protocol::{Kind, SearchHit};
use crate::segment::Segment;
mod order;
mod score;

pub use order::LatestKeys;
#[cfg(test)]
use score::{contains_identifier, is_identifier, is_question};

use order::{arrange_keyed, is_superseded};
use score::{kind_order, normalize_candidate_scores};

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

pub fn rerank(
    query: &str,
    candidates: Vec<Candidate>,
    config: &RerankConfig,
    k: usize,
) -> Vec<SearchHit> {
    rerank_keyed(query, candidates, config, k, &LatestKeys::new())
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
    let Some(mut scored) = normalize_candidate_scores(query, candidates, config) else {
        return Vec::new();
    };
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

#[cfg(test)]
mod tests;
