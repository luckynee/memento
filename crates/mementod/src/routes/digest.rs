use super::*;
use crate::service::{read_activity, render_session_digest_from_state};

#[derive(Deserialize)]
pub(super) struct DigestQuery {
    harness: String,
    project: String,
    session: String,
    budget: Option<usize>,
    profile: Option<String>,
}

pub(super) async fn digest(
    State(state): State<RouterState>,
    query: Result<Query<DigestQuery>, QueryRejection>,
) -> ApiResult<memento_core::protocol::DigestResponse> {
    let query = query_params(query)?;
    required(&query.harness)?;
    required(&query.project)?;
    required(&query.session)?;
    let profile = match query.profile.as_deref() {
        None | Some("default") => DigestProfile::Default,
        Some("subagent") => DigestProfile::Subagent,
        Some(_) => {
            return Err(ApiError {
                status: StatusCode::BAD_REQUEST,
                code: "invalid_profile",
                message: "profile must be default or subagent".into(),
            });
        }
    };
    let _operation = state.operation_lock().read().await;
    read_activity(
        state.store(),
        state.registry_lock(),
        &query.harness,
        &query.project,
        &query.session,
    )
    .await;
    Ok(Json(
        service_result(
            &state,
            render_session_digest_from_state(
                &state,
                &query.harness,
                &query.project,
                service_result(
                    &state,
                    crate::service::ancestors_with_cutoffs_from_state(
                        &state,
                        &query.harness,
                        &query.session,
                    )
                    .await,
                )
                .await?,
                query.budget,
                profile,
            )
            .await,
        )
        .await?,
    ))
}
