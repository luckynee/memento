use super::*;
use crate::service::{read_activity, recall_with_state};
use memento_core::protocol::RecallRequest;

const MAX_EXCLUDED_IDS: usize = 64;

pub(super) async fn recall(
    State(state): State<RouterState>,
    body: Result<Json<RecallRequest>, JsonRejection>,
) -> ApiResult<memento_core::protocol::RecallResponse> {
    let request = json_body(body)?;
    required(&request.harness)?;
    required(&request.project)?;
    required(&request.session)?;
    required(&request.message)?;
    if request.exclude_ids.len() > MAX_EXCLUDED_IDS {
        return Err(ApiError::invalid("exclude_ids must not exceed 64 entries"));
    }
    let _operation = state.operation_lock().read().await;
    read_activity(
        state.store(),
        state.registry_lock(),
        &request.harness,
        &request.project,
        &request.session,
    )
    .await;
    service_result(&state, recall_with_state(&state, &request).await)
        .await
        .map(Json)
}
