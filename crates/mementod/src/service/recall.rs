use chrono::{DateTime, Utc};
use memento_core::{
    lineage::SessionKey,
    protocol::{Recall, RecallRequest, RecallResponse, Scope, SearchHit, SearchRequest},
    recall::{
        FALLBACK_LIMIT, FALLBACK_SEARCH_DEPTH, MAX_RECALL_LIMIT, MIN_FALLBACK_TERMS,
        MIN_RECALL_CONFIDENCE, MIN_RECALL_TERMS, RECALL_DUPLICATE_SIMILARITY, RECALL_ORDER_WINDOW,
        SAID_BY_USER_KINDS, format_fallback, format_recall, merge_fallback, recall_confidence,
        recall_kind_factor,
    },
    rerank::relevance::query_terms,
};

use crate::{
    routes::RouterState,
    service::{
        ServiceError,
        search::{DuplicateDeferral, SearchLimits, search_hits_with_limits},
    },
    store::VisibleTail,
};

const MAX_QUERY_CHARS: usize = 2000;

pub(crate) async fn recall_with_state(
    state: &RouterState,
    request: &RecallRequest,
) -> Result<RecallResponse, ServiceError> {
    let query = request
        .message
        .trim()
        .chars()
        .take(MAX_QUERY_CHARS)
        .collect::<String>();
    let terms = query_terms(&query);
    if terms.len() < MIN_RECALL_TERMS {
        return fallback_or_empty(state, request, query, terms.len(), 0.0, Vec::new()).await;
    }
    let limit = request.k.clamp(1, MAX_RECALL_LIMIT);
    let search = SearchRequest {
        harness: request.harness.clone(),
        project: request.project.clone(),
        session: request.session.clone(),
        query: query.clone(),
        scope: Scope::Project,
        k: limit,
        kinds: None,
        exclude_sources: Vec::new(),
        explain: false,
    };
    let (hits, scores) = search_hits_with_limits(
        state.store(),
        &state.app_state().rerank,
        &search,
        None,
        SearchLimits {
            visible_tail: Some(visible_tail(request)),
            excluded_ids: request.exclude_ids.iter().copied().collect(),
            reorder_block: limit,
            kind_factor: recall_kind_factor,
            named_notes_first: false,
            duplicate_deferral: Some(DuplicateDeferral {
                similarity: RECALL_DUPLICATE_SIMILARITY,
                window: RECALL_ORDER_WINDOW,
            }),
        },
    )
    .await?;
    let strongest = hits
        .iter()
        .filter_map(|hit| scores.get(&hit.id).copied())
        .max_by(|left, right| left.0.total_cmp(&right.0));
    let Some((relevance, coverage)) = strongest else {
        return fallback_or_empty(state, request, query, terms.len(), 0.0, hits).await;
    };
    let confidence = recall_confidence(coverage, relevance, terms.len());
    if confidence < MIN_RECALL_CONFIDENCE {
        return fallback_or_empty(state, request, query, terms.len(), confidence, hits).await;
    }
    Ok(RecallResponse {
        recall: Some(Recall {
            text: format_recall(&hits),
            ids: hits.iter().map(|hit| hit.id).collect(),
        }),
        confidence,
        fallback: false,
    })
}

async fn fallback_or_empty(
    state: &RouterState,
    request: &RecallRequest,
    query: String,
    term_count: usize,
    confidence: f32,
    strongest_hits: Vec<SearchHit>,
) -> Result<RecallResponse, ServiceError> {
    let hits = if request.fallback && term_count >= MIN_FALLBACK_TERMS {
        merge_fallback(
            said_by_user(state, request, query).await?,
            strongest_hits,
            request.k.clamp(1, FALLBACK_LIMIT),
        )
    } else {
        Vec::new()
    };
    let recall = (!hits.is_empty()).then(|| Recall {
        text: format_fallback(&hits),
        ids: hits.iter().map(|hit| hit.id).collect(),
    });
    Ok(RecallResponse {
        fallback: recall.is_some(),
        recall,
        confidence,
    })
}

async fn said_by_user(
    state: &RouterState,
    request: &RecallRequest,
    query: String,
) -> Result<Vec<SearchHit>, ServiceError> {
    let search = SearchRequest {
        harness: request.harness.clone(),
        project: request.project.clone(),
        session: request.session.clone(),
        query,
        scope: Scope::Project,
        k: FALLBACK_SEARCH_DEPTH,
        kinds: Some(SAID_BY_USER_KINDS.to_vec()),
        exclude_sources: Vec::new(),
        explain: false,
    };
    let limits = SearchLimits {
        visible_tail: Some(visible_tail(request)),
        excluded_ids: request.exclude_ids.iter().copied().collect(),
        reorder_block: FALLBACK_SEARCH_DEPTH,
        ..Default::default()
    };
    search_hits_with_limits(
        state.store(),
        &state.app_state().rerank,
        &search,
        None,
        limits,
    )
    .await
    .map(|(hits, _)| hits)
}

fn visible_tail(request: &RecallRequest) -> VisibleTail {
    VisibleTail {
        key: SessionKey {
            harness: request.harness.clone(),
            session: request.session.clone(),
        },
        since: request.visible_since.unwrap_or(DateTime::<Utc>::MIN_UTC),
    }
}
