use super::*;
use crate::service;

pub(super) async fn forget(
    State(state): State<RouterState>,
    body: Result<Json<ForgetRequest>, JsonRejection>,
) -> ApiResult<ForgetResponse> {
    let request = json_body(body)?;
    required(&request.harness)?;
    if let Some(project) = &request.project {
        required(project)?;
    }
    let _operation = state.operation_write().await;
    let _guard = state.registry_lock().lock().await;
    validate_forget_scope(&request)?;
    let outcome = service_result(&state, service::forget(state.store(), &request).await).await?;
    Ok(Json(ForgetResponse {
        deleted: usize::try_from(outcome.deleted).map_err(ApiError::internal)?,
        would_delete: usize::try_from(outcome.would_delete).map_err(ApiError::internal)?,
        sessions: outcome.sessions,
    }))
}

fn validate_forget_scope(request: &ForgetRequest) -> Result<(), ApiError> {
    match request.scope {
        ForgetScope::Project => required(request.project.as_deref().unwrap_or_default()),
        ForgetScope::Session | ForgetScope::Lineage => {
            required(request.session.as_deref().unwrap_or_default())
        }
    }
}

#[derive(Deserialize)]
pub(super) struct StatsQuery {
    harness: Option<String>,
    project: Option<String>,
    session: Option<String>,
}

#[derive(Serialize)]
pub(super) struct StatsResponse {
    total: u64,
    by_kind: BTreeMap<String, u64>,
}

pub(super) async fn stats(
    State(state): State<RouterState>,
    query: Result<Query<StatsQuery>, QueryRejection>,
) -> ApiResult<StatsResponse> {
    let query = query_params(query)?;
    if let Some(harness) = &query.harness {
        required(harness)?;
    }
    if let Some(session) = &query.session {
        required(session)?;
    }
    let by_kind = state
        .app
        .store
        .count_by_kind(&ScopeFilter {
            harness: query.harness,
            project: query.project,
            session: query.session,
            ..Default::default()
        })
        .await;
    let by_kind = store_result(&state, by_kind).await?;
    Ok(Json(StatsResponse {
        total: by_kind.values().sum(),
        by_kind,
    }))
}
