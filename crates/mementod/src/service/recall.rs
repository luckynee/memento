use chrono::{DateTime, Utc};
use memento_core::{
    lineage::SessionKey,
    protocol::{Recall, RecallRequest, RecallResponse, Scope, SearchRequest},
    recall::{
        MAX_RECALL_LIMIT, MIN_RECALL_CONFIDENCE, MIN_RECALL_TERMS, RECALL_DUPLICATE_SIMILARITY,
        RECALL_ORDER_WINDOW, format_recall, recall_confidence, recall_kind_factor,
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
        return Ok(RecallResponse {
            recall: None,
            confidence: 0.0,
        });
    }
    let limit = request.k.clamp(1, MAX_RECALL_LIMIT);
    let search = SearchRequest {
        harness: request.harness.clone(),
        project: request.project.clone(),
        session: request.session.clone(),
        query,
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
            visible_tail: Some(VisibleTail {
                key: SessionKey {
                    harness: request.harness.clone(),
                    session: request.session.clone(),
                },
                since: request.visible_since.unwrap_or(DateTime::<Utc>::MIN_UTC),
            }),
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
        return Ok(RecallResponse {
            recall: None,
            confidence: 0.0,
        });
    };
    let confidence = recall_confidence(coverage, relevance, terms.len());
    if confidence < MIN_RECALL_CONFIDENCE {
        return Ok(RecallResponse {
            recall: None,
            confidence,
        });
    }
    Ok(RecallResponse {
        recall: Some(Recall {
            text: format_recall(&hits),
            ids: hits.iter().map(|hit| hit.id).collect(),
        }),
        confidence,
    })
}
