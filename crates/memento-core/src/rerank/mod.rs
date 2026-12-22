use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::narration::{is_bare_assistant_acknowledgement, is_progress_narration_with_policy};
pub use crate::policy::{MemoryPolicy, RerankConfig};
use crate::protocol::{HitExplanation, Kind, SearchHit};
use crate::segment::Segment;
const NON_ADJACENT_CHUNK_SEPARATOR: &str = "\n[...]\n";
const MAX_SIBLING_CHUNKS: usize = 2;
mod order;
pub mod relevance;
mod score;
mod versions;

#[cfg(test)]
use chrono::Duration;
pub use order::LatestKeys;
pub use score::{IDENTIFIER_SEPARATORS, QUESTION_START_WORDS};
#[cfg(test)]
use score::{contains_identifier, is_identifier, is_question};

use order::{
    arrange_keyed, arrange_tasks_grouped, group_of, has_task_snapshots_to_collapse,
    is_historical_task_query, is_superseded, is_widened_historical_task_query,
};
use score::{ScoreParts, kind_order, score_candidates};
use versions::{defer_restatements, order_versions_newest_first};

#[derive(Debug, Clone)]
pub struct Candidate {
    pub segment: Segment,
    pub fused_score: f32,
    pub vector: Option<Arc<[f32]>>,
}

pub struct RerankOptions<'a> {
    pub config: &'a RerankConfig,
    pub policy: &'a MemoryPolicy,
    pub latest: &'a LatestKeys,
    pub currents: &'a HashMap<(String, String), Segment>,
    pub explain: bool,
}

struct RequestTrace {
    narration_dropped: usize,
    duplicates_removed: usize,
    demote_recalled: bool,
}

type SourceKey = (String, String, String);
type SiblingChunks = HashMap<SourceKey, Vec<Segment>>;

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
    candidates: Vec<Candidate>,
    config: &RerankConfig,
    k: usize,
    latest: &LatestKeys,
    currents: &HashMap<(String, String), Segment>,
) -> Vec<SearchHit> {
    rerank_with(
        query,
        candidates,
        k,
        &RerankOptions {
            config,
            policy: &MemoryPolicy::default(),
            latest,
            currents,
            explain: false,
        },
    )
}

pub fn rerank_with(
    query: &str,
    mut candidates: Vec<Candidate>,
    k: usize,
    options: &RerankOptions<'_>,
) -> Vec<SearchHit> {
    let policy = options.policy;
    if policy.rerank.one_chunk_per_source {
        candidates.truncate(policy.rerank.candidate_pool_size);
    }
    let narration_dropped = drop_progress_narration(&mut candidates, options.config, policy);
    let vectors = candidates
        .iter()
        .map(|candidate| (candidate.segment.id, candidate.vector.clone()))
        .collect::<HashMap<_, _>>();
    let Some(mut scored) = score_candidates(candidates, options.config) else {
        return Vec::new();
    };
    let demote_recalled = demotes_recalled(&scored, policy);
    scored.sort_by(|(left_parts, left), (right_parts, right)| {
        (demote_recalled && left.recalled)
            .cmp(&(demote_recalled && right.recalled))
            .then_with(|| right_parts.score.total_cmp(&left_parts.score))
            .then_with(|| right.ts.cmp(&left.ts))
            .then_with(|| left.source_id.cmp(&right.source_id))
            .then_with(|| left.chunk_index.cmp(&right.chunk_index))
            .then_with(|| left.id.cmp(&right.id))
            .then_with(|| left.session.cmp(&right.session))
            .then_with(|| left.text.cmp(&right.text))
            .then_with(|| left.path.cmp(&right.path))
            .then_with(|| kind_order(left.kind).cmp(&kind_order(right.kind)))
    });
    let (deduplicated, siblings, duplicates_removed) = drop_repeated_sources(scored, policy);
    let trace = RequestTrace {
        narration_dropped,
        duplicates_removed,
        demote_recalled,
    };
    let deduplicated = arrange_versions(deduplicated, options.config, policy, &vectors);
    let collapse_tasks = options.config.collapse_task_snapshots
        && policy.rerank.collapse_task_snapshots
        && has_task_snapshots_to_collapse(&deduplicated)
        && !asks_for_earlier_tasks(query, options.config);
    let arranged = if collapse_tasks {
        arrange_tasks_grouped(deduplicated, options.config.task_collapse_keep_older)
    } else {
        deduplicated
    };
    arrange_keyed(arranged, options.latest, options.currents)
        .into_iter()
        .take(k)
        .map(|(parts, segment)| {
            let extra = siblings
                .get(&source_key(&segment))
                .map_or(&[][..], Vec::as_slice);
            build_hit(parts, segment, extra, options, &trace)
        })
        .collect()
}

fn asks_for_earlier_tasks(query: &str, config: &RerankConfig) -> bool {
    if config.widen_historical_task_detection {
        is_widened_historical_task_query(query)
    } else {
        is_historical_task_query(query)
    }
}

fn drop_progress_narration(
    candidates: &mut Vec<Candidate>,
    config: &RerankConfig,
    policy: &MemoryPolicy,
) -> usize {
    let before = candidates.len();
    candidates.retain(|candidate| {
        if matches!(
            candidate.segment.kind,
            Kind::AssistantNote | Kind::Reasoning
        ) && candidate.segment.key.is_none()
            && candidate.segment.tool.is_none()
            && is_bare_assistant_acknowledgement(&candidate.segment.text)
        {
            return false;
        }
        if !config.drop_progress_narration {
            return true;
        }
        !matches!(
            candidate.segment.kind,
            Kind::AssistantNote | Kind::Reasoning | Kind::Task
        ) || !is_progress_narration_with_policy(&candidate.segment.text, &policy.narration)
    });
    before - candidates.len()
}

fn demotes_recalled(scored: &[(ScoreParts, Segment)], policy: &MemoryPolicy) -> bool {
    scored.iter().any(|(_, segment)| {
        !segment.recalled
            && (!matches!(
                segment.kind,
                Kind::AssistantNote | Kind::Reasoning | Kind::Task
            ) || !is_progress_narration_with_policy(&segment.text, &policy.narration))
    })
}

fn drop_repeated_sources(
    scored: Vec<(ScoreParts, Segment)>,
    policy: &MemoryPolicy,
) -> (Vec<(ScoreParts, Segment)>, SiblingChunks, usize) {
    let total = scored.len();
    let mut seen_sources = HashSet::new();
    let mut siblings = SiblingChunks::new();
    let mut kept = Vec::new();
    for (parts, segment) in scored {
        if !policy.rerank.one_chunk_per_source || segment.source_id.is_empty() {
            kept.push((parts, segment));
            continue;
        }
        let key = source_key(&segment);
        if seen_sources.insert(key.clone()) {
            kept.push((parts, segment));
            continue;
        }
        if let Some((_, best)) = kept.iter().find(|(_, best)| source_key(best) == key)
            && segment.chunk_index != best.chunk_index
        {
            let extra = siblings.entry(key).or_default();
            if extra.len() < MAX_SIBLING_CHUNKS
                && extra
                    .iter()
                    .all(|chunk| chunk.chunk_index != segment.chunk_index)
            {
                extra.push(segment);
            }
        }
    }
    let removed = total - kept.len();
    (kept, siblings, removed)
}

fn source_key(segment: &Segment) -> SourceKey {
    (
        segment.harness.clone(),
        segment.session.clone(),
        segment.source_id.clone(),
    )
}

fn merge_hit_text(segment: &Segment, siblings: &[Segment], policy: &MemoryPolicy) -> String {
    let mut chunks = std::iter::once(segment).chain(siblings).collect::<Vec<_>>();
    chunks.sort_by_key(|chunk| chunk.chunk_index);
    let starts_at_first_chunk = chunks[0].chunk_index == 0;
    let mut merged = chunks[0].text.clone();
    for pair in chunks.windows(2) {
        let (earlier, later) = (pair[0], pair[1]);
        let adjacent = later.chunk_index - earlier.chunk_index == 1;
        let later_text = if adjacent || starts_at_first_chunk {
            crate::segment::strip_command_header(later.kind, later.chunk_index, &later.text)
        } else {
            &later.text
        };
        merged = if adjacent {
            crate::digest::merge_chunks(
                &[&merged, later_text],
                policy.digest.chunk_merge_overlap_chars,
            )
        } else {
            format!("{merged}{NON_ADJACENT_CHUNK_SEPARATOR}{later_text}")
        };
    }
    merged
}

fn arrange_versions(
    ordered: Vec<(ScoreParts, Segment)>,
    config: &RerankConfig,
    policy: &MemoryPolicy,
    vectors: &HashMap<uuid::Uuid, Option<Arc<[f32]>>>,
) -> Vec<(ScoreParts, Segment)> {
    let deferred = if config.defer_restatements && policy.rerank.defer_restatements {
        defer_restatements(ordered)
    } else {
        ordered
    };
    if !(config.order_versions_newest_first && policy.rerank.order_versions_newest_first) {
        return deferred;
    }
    order_versions_newest_first(
        deferred,
        RerankConfig::DEFAULT_VERSION_SIMILARITY,
        RerankConfig::DEFAULT_VERSION_VECTOR_SIMILARITY,
        RerankConfig::VERSION_ORDER_WINDOW,
        vectors,
    )
}

fn build_hit(
    parts: ScoreParts,
    segment: Segment,
    siblings: &[Segment],
    options: &RerankOptions<'_>,
    trace: &RequestTrace,
) -> SearchHit {
    let superseded = is_superseded(&segment, options.latest);
    let explanation = options.explain.then(|| HitExplanation {
        fused_score: parts.fused,
        normalized_fused_score: parts.normalized,
        question_factor: parts.question_factor,
        absence_factor: parts.absence_factor,
        prose_command_factor: 1.0,
        recency: parts.recency,
        identifier_bonus: 0.0,
        final_score: parts.score,
        recalled_demoted: trace.demote_recalled && segment.recalled,
        keyed_group: group_of(&segment, options.latest).is_some(),
        narration_dropped: trace.narration_dropped,
        duplicates_removed: trace.duplicates_removed,
    });
    SearchHit {
        id: segment.id,
        score: parts.score,
        kind: segment.kind,
        text: merge_hit_text(&segment, siblings, options.policy),
        harness: segment.harness,
        session: segment.session,
        ts: segment.ts,
        path: segment.path,
        key: segment.key,
        superseded,
        explain: explanation,
    }
}

#[cfg(test)]
mod task_tests;
#[cfg(test)]
mod tests;
