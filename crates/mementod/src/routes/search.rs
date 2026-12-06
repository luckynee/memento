use super::*;
use crate::service::{ancestors_with_cutoffs_from_state, read_activity, search_with_state};
use memento_core::lineage::{Ancestor, SessionKey};

const MAX_EXCLUDED_SOURCES: usize = 16;

pub(super) async fn search(
    State(state): State<RouterState>,
    body: Result<Json<SearchRequest>, JsonRejection>,
) -> ApiResult<SearchResponse> {
    let request = json_body(body)?;
    required(&request.project)?;
    required(&request.query)?;
    if matches!(request.scope, Scope::Session | Scope::Lineage) {
        required(&request.harness)?;
        required(&request.session)?;
    }
    if request.k > MAX_SEARCH_LIMIT {
        return Err(ApiError::invalid("k must not exceed 50"));
    }
    if request.exclude_sources.len() > MAX_EXCLUDED_SOURCES {
        return Err(ApiError::invalid(
            "exclude_sources must not exceed 16 entries",
        ));
    }
    let _operation = state.operation_lock().read().await;
    if !request.harness.trim().is_empty() && !request.session.trim().is_empty() {
        read_activity(
            state.store(),
            state.registry_lock(),
            &request.harness,
            &request.project,
            &request.session,
        )
        .await;
    }
    if request.kinds.as_ref().is_some_and(Vec::is_empty) {
        return Ok(Json(SearchResponse { hits: Vec::new() }));
    }
    let lineage = match request.scope {
        Scope::Session => Some(vec![Ancestor {
            key: SessionKey {
                harness: request.harness.clone(),
                session: request.session.clone(),
            },
            cutoff: None,
        }]),
        Scope::Lineage => Some(
            service_result(
                &state,
                ancestors_with_cutoffs_from_state(&state, &request.harness, &request.session).await,
            )
            .await?,
        ),
        Scope::Project | Scope::Global => None,
    };
    let hits = service_result(&state, search_with_state(&state, &request, lineage).await).await?;
    Ok(Json(SearchResponse { hits }))
}
