use super::*;
use crate::service;

pub(super) async fn put_session(
    State(state): State<RouterState>,
    body: Result<Json<SessionUpdate>, JsonRejection>,
) -> ApiResult<SessionRecord> {
    let update = json_body(body)?;
    required(&update.harness)?;
    required(&update.project)?;
    required(&update.session)?;
    if let Some(parent) = &update.parent {
        required(parent)?;
    }
    if let Some(parent_harness) = &update.parent_harness {
        required(parent_harness)?;
    }
    let _guard = state.registry_lock().lock().await;
    let record =
        service_result(&state, service::merge_session(state.store(), update).await).await?;
    Ok(Json(record))
}

pub(super) async fn maintenance_sweep(
    State(state): State<RouterState>,
    body: Result<Json<SweepRequest>, JsonRejection>,
) -> ApiResult<SweepResponse> {
    let request = json_body(body)?;
    if let Some(project) = &request.project {
        required(project)?;
    }
    Ok(Json(
        sweep_projects(
            &state,
            request.project.as_deref(),
            request.dry_run,
            Utc::now(),
        )
        .await?,
    ))
}

pub(super) async fn sweep_projects(
    state: &RouterState,
    project: Option<&str>,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<SweepResponse, ApiError> {
    if state.stale_seconds() == 0 {
        return Ok(SweepResponse {
            stale: Vec::new(),
            removed: Vec::new(),
        });
    }
    let _operation = state.operation_write().await;
    let _guard = state.registry_lock().lock().await;
    service_result(
        state,
        service::sweep_projects(state.store(), state.stale_seconds(), project, dry_run, now).await,
    )
    .await
}

pub(super) async fn release_session(
    State(state): State<RouterState>,
    body: Result<Json<ReleaseRequest>, JsonRejection>,
) -> ApiResult<ReleaseResponse> {
    let request = json_body(body)?;
    required(&request.harness)?;
    required(&request.project)?;
    required(&request.session)?;
    let _operation = state.operation_write().await;
    let _guard = state.registry_lock().lock().await;
    Ok(Json(
        service_result(
            &state,
            service::release_session(state.store(), request).await,
        )
        .await?,
    ))
}

pub(super) async fn put_continuation(
    State(state): State<RouterState>,
    body: Result<Json<ContinuationRequest>, JsonRejection>,
) -> ApiResult<ContinuationRecord> {
    let request = json_body(body)?;
    required(&request.project)?;
    required(&request.parent_harness)?;
    required(&request.parent_session)?;
    if let Some(target) = &request.target_harness {
        required(target)?;
    }
    let _guard = state.registry_lock().lock().await;
    Ok(Json(
        service_result(
            &state,
            service::put_continuation(state.store(), request).await,
        )
        .await?,
    ))
}

pub(super) async fn claim_continuation(
    State(state): State<RouterState>,
    body: Result<Json<ClaimRequest>, JsonRejection>,
) -> ApiResult<ClaimResponse> {
    let request = json_body(body)?;
    required(&request.project)?;
    required(&request.harness)?;
    required(&request.session)?;
    let _operation = state.operation_lock().read().await;
    let _guard = state.registry_lock().lock().await;
    let claimed = service_result(
        &state,
        service::claim_continuation(state.store(), &request).await,
    )
    .await?;
    let Some(claimed) = claimed else {
        return Ok(Json(unclaimed()));
    };
    drop(_guard);
    let digest = service_result(
        &state,
        service::render_session_digest_for_session(
            &state,
            &claimed.record.harness,
            &claimed.record.project,
            &claimed.record.session,
            None,
            DigestProfile::Default,
        )
        .await,
    )
    .await?;
    Ok(Json(ClaimResponse {
        claimed: true,
        parent_harness: Some(claimed.parent_harness),
        parent: Some(claimed.parent_session),
        digest: Some(digest.text),
    }))
}

fn unclaimed() -> ClaimResponse {
    ClaimResponse {
        claimed: false,
        parent_harness: None,
        parent: None,
        digest: None,
    }
}

#[derive(Deserialize)]
pub(super) struct SessionQuery {
    harness: Option<String>,
    project: Option<String>,
    #[serde(default)]
    include_deleted: bool,
}

#[derive(Serialize)]
pub(super) struct SessionsResponse {
    sessions: Vec<SessionRecord>,
}

pub(super) async fn list_sessions(
    State(state): State<RouterState>,
    query: Result<Query<SessionQuery>, QueryRejection>,
) -> ApiResult<SessionsResponse> {
    let query = query_params(query)?;
    if let Some(harness) = &query.harness {
        required(harness)?;
    }
    let sessions = service_result(
        &state,
        service::list_sessions(
            state.store(),
            query.harness,
            query.project,
            query.include_deleted,
        )
        .await,
    )
    .await?;
    Ok(Json(SessionsResponse { sessions }))
}

async fn ancestors(
    state: &RouterState,
    harness: &str,
    session: &str,
) -> Result<Vec<SessionKey>, ApiError> {
    Ok(service_result(
        state,
        service::ancestors_with_cutoffs_from_state(state, harness, session).await,
    )
    .await?
    .into_iter()
    .map(|ancestor| ancestor.key)
    .collect())
}

#[derive(Serialize)]
pub(super) struct LineageResponse {
    lineage: Vec<SessionKey>,
}

pub(super) async fn session_lineage(
    State(state): State<RouterState>,
    path: Result<Path<(String, String)>, PathRejection>,
) -> ApiResult<LineageResponse> {
    let Path((harness, session)) = path.map_err(|_| ApiError::invalid("invalid path"))?;
    required(&harness)?;
    required(&session)?;
    Ok(Json(LineageResponse {
        lineage: ancestors(&state, &harness, &session).await?,
    }))
}
