use super::*;

use crate::service::{
    ancestors_with_cutoffs_from_state, ingest_with_state, normalize_ingest_keys,
    prepare_ingest_session_from_state,
};

fn validate_ingest_request(request: &mut IngestRequest) -> Result<(), ApiError> {
    required(&request.harness)?;
    required(&request.project)?;
    required(&request.session)?;
    match normalize_ingest_keys(request) {
        Ok(()) => {}
        Err(crate::service::ServiceError::InvalidKey) => return Err(ApiError::invalid_key()),
        Err(_) => return Err(ApiError::internal("ingest key validation failed")),
    }
    Ok(())
}

pub(super) async fn ingest(
    State(state): State<RouterState>,
    body: Result<Json<IngestWithRecall>, JsonRejection>,
) -> ApiResult<IngestResponse> {
    let mut payload = json_body(body)?;
    let request = &mut payload.request;
    validate_ingest_request(request)?;
    let _operation = state.operation_lock().read().await;
    let key = SessionKey {
        harness: request.harness.clone(),
        session: request.session.clone(),
    };
    let session_lock = state.lock_session(key).await.map_err(ApiError::internal)?;
    let _session = session_lock.lock().await;
    let _guard = state.registry_lock().lock().await;
    if service_result(
        &state,
        prepare_ingest_session_from_state(&state, request).await,
    )
    .await?
    .is_none()
    {
        return Ok(Json(IngestResponse {
            segments: 0,
            skipped: request.items.len(),
            duplicates: 0,
            keys: Vec::new(),
        }));
    }
    let lineage = service_result(
        &state,
        ancestors_with_cutoffs_from_state(&state, &request.harness, &request.session).await,
    )
    .await?;
    drop(_guard);
    let request = payload.into_classified_request();
    let response = service_result(&state, ingest_with_state(&state, request, lineage).await)
        .await?
        .response;
    Ok(Json(response))
}
