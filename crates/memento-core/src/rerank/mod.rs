use std::collections::{HashMap, HashSet};

use crate::narration::is_progress_narration_with_policy;
pub use crate::policy::{MemoryPolicy, RerankConfig};
use crate::protocol::{Kind, SearchHit};
use crate::segment::Segment;
mod order;
mod score;

#[cfg(test)]
use chrono::Duration;
pub use order::LatestKeys;
pub use score::{IDENTIFIER_SEPARATORS, QUESTION_START_WORDS};
#[cfg(test)]
use score::{contains_identifier, is_identifier, is_question};

use order::{arrange_keyed, is_superseded};
use score::{kind_order, normalize_candidate_scores};

#[derive(Debug, Clone)]
pub struct Candidate {
    pub segment: Segment,
    pub fused_score: f32,
}

pub fn rerank(
    query: &str,
    candidates: Vec<Candidate>,
    config: &RerankConfig,
    k: usize,
) -> Vec<SearchHit> {
    rerank_keyed_with_policy(
        query,
        candidates,
        config,
        k,
        &LatestKeys::new(),
        &MemoryPolicy::default(),
    )
}

pub fn rerank_with_policy(
    query: &str,
    candidates: Vec<Candidate>,
    config: &RerankConfig,
    k: usize,
    policy: &MemoryPolicy,
) -> Vec<SearchHit> {
    rerank_with_currents_and_policy(
        query,
        candidates,
        config,
        k,
        &LatestKeys::new(),
        &HashMap::new(),
        policy,
    )
}

pub fn rerank_keyed(
    query: &str,
    candidates: Vec<Candidate>,
    config: &RerankConfig,
    k: usize,
    latest: &LatestKeys,
) -> Vec<SearchHit> {
    rerank_keyed_with_policy(
        query,
        candidates,
        config,
        k,
        latest,
        &MemoryPolicy::default(),
    )
}

pub fn rerank_keyed_with_policy(
    query: &str,
    candidates: Vec<Candidate>,
    config: &RerankConfig,
    k: usize,
    latest: &LatestKeys,
    policy: &MemoryPolicy,
) -> Vec<SearchHit> {
    rerank_with_currents_and_policy(
        query,
        candidates,
        config,
        k,
        latest,
        &HashMap::new(),
        policy,
    )
}

pub fn rerank_with_memory_policy(
    query: &str,
    candidates: Vec<Candidate>,
    k: usize,
    policy: &MemoryPolicy,
) -> Vec<SearchHit> {
    rerank_with_currents_and_policy(
        query,
        candidates,
        &policy.rerank,
        k,
        &LatestKeys::new(),
        &HashMap::new(),
        policy,
    )
}

pub fn rerank_with_config_and_memory_policy(
    query: &str,
    candidates: Vec<Candidate>,
    config: &RerankConfig,
    k: usize,
    policy: &MemoryPolicy,
) -> Vec<SearchHit> {
    rerank_with_currents_and_policy(
        query,
        candidates,
        config,
        k,
        &LatestKeys::new(),
        &HashMap::new(),
        policy,
    )
}

pub fn rerank_keyed_with_memory_policy(
    query: &str,
    candidates: Vec<Candidate>,
    k: usize,
    latest: &LatestKeys,
    policy: &MemoryPolicy,
) -> Vec<SearchHit> {
    rerank_keyed_with_policy(query, candidates, &policy.rerank, k, latest, policy)
}

pub fn rerank_keyed_with_config_and_policy(
    query: &str,
    candidates: Vec<Candidate>,
    config: &RerankConfig,
    k: usize,
    latest: &LatestKeys,
    policy: &MemoryPolicy,
) -> Vec<SearchHit> {
    rerank_with_currents_and_policy(
        query,
        candidates,
        config,
        k,
        latest,
        &HashMap::new(),
        policy,
    )
}

pub fn rerank_keyed_with_config_and_memory_policy(
    query: &str,
    candidates: Vec<Candidate>,
    config: &RerankConfig,
    k: usize,
    latest: &LatestKeys,
    policy: &MemoryPolicy,
) -> Vec<SearchHit> {
    rerank_with_currents_and_policy(
        query,
        candidates,
        config,
        k,
        latest,
        &HashMap::new(),
        policy,
    )
}

pub fn rerank_with_currents_and_memory_policy(
    query: &str,
    candidates: Vec<Candidate>,
    k: usize,
    latest: &LatestKeys,
    currents: &HashMap<(String, String), Segment>,
    policy: &MemoryPolicy,
) -> Vec<SearchHit> {
    rerank_with_currents_and_policy(
        query,
        candidates,
        &policy.rerank,
        k,
        latest,
        currents,
        policy,
    )
}

pub fn rerank_keyed_with_currents_and_policy(
    query: &str,
    candidates: Vec<Candidate>,
    config: &RerankConfig,
    k: usize,
    latest: &LatestKeys,
    currents: &HashMap<(String, String), Segment>,
    policy: &MemoryPolicy,
) -> Vec<SearchHit> {
    rerank_with_currents_and_policy(query, candidates, config, k, latest, currents, policy)
}

pub fn rerank_with_currents(
    query: &str,
    candidates: Vec<Candidate>,
    config: &RerankConfig,
    k: usize,
    latest: &LatestKeys,
    currents: &HashMap<(String, String), Segment>,
) -> Vec<SearchHit> {
    rerank_with_currents_and_policy(
        query,
        candidates,
        config,
        k,
        latest,
        currents,
        &MemoryPolicy::default(),
    )
}

pub fn rerank_with_currents_and_policy(
    query: &str,
    mut candidates: Vec<Candidate>,
    config: &RerankConfig,
    k: usize,
    latest: &LatestKeys,
    currents: &HashMap<(String, String), Segment>,
    policy: &MemoryPolicy,
) -> Vec<SearchHit> {
    if policy.rerank.one_chunk_per_source {
        candidates.truncate(policy.rerank.candidate_pool_size);
    }
    if config.drop_progress_narration {
        candidates.retain(|candidate| {
            !matches!(candidate.segment.kind, Kind::AssistantNote | Kind::Task)
                || !is_progress_narration_with_policy(&candidate.segment.text, &policy.narration)
        });
    }
    let Some(mut scored) = normalize_candidate_scores(query, candidates, config, policy) else {
        return Vec::new();
    };
    let demote_recalled = scored.iter().any(|(_, segment)| {
        !segment.recalled
            && (!matches!(segment.kind, Kind::AssistantNote | Kind::Task)
                || !is_progress_narration_with_policy(&segment.text, &policy.narration))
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
            !policy.rerank.one_chunk_per_source
                || segment.source_id.is_empty()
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

pub fn rerank_with_config_and_policy(
    query: &str,
    candidates: Vec<Candidate>,
    config: &RerankConfig,
    k: usize,
    policy: &MemoryPolicy,
) -> Vec<SearchHit> {
    rerank_with_policy(query, candidates, config, k, policy)
}

#[cfg(test)]
mod tests;
