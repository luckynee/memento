use super::sessions::{ancestors_with_cutoffs, read_activity};
use super::*;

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
                message: "profile must be default or subagent",
            });
        }
    };
    let _operation = state.operation_lock.read().await;
    read_activity(&state, &query.harness, &query.project, &query.session).await;
    Ok(Json(
        render_session_digest(
            &state,
            &query.harness,
            &query.project,
            &query.session,
            query.budget,
            profile,
        )
        .await?,
    ))
}

pub(super) async fn render_session_digest(
    state: &RouterState,
    harness: &str,
    project: &str,
    session: &str,
    budget: Option<usize>,
    profile: DigestProfile,
) -> Result<DigestResponse, ApiError> {
    let budget = resolve_digest_budget(budget);
    let mut lineage = ancestors_with_cutoffs(state, harness, session).await?;
    let records = state
        .app
        .store
        .list_sessions_filtered(ScopeFilter {
            project: Some(project.to_owned()),
            ..Default::default()
        })
        .await;
    let records = store_result(state, records).await?;
    lineage.retain(|ancestor| {
        !records.iter().any(|record| {
            record.harness == ancestor.key.harness
                && record.session == ancestor.key.session
                && record.collected_at.is_some()
        })
    });
    if lineage.is_empty() {
        return Ok(render_digest_with_profile(
            &DigestInput {
                harness: harness.into(),
                project: project.into(),
                lineage: Vec::new(),
                segments: Vec::new(),
            },
            budget,
            profile,
        ));
    }
    let segments = state
        .app
        .store
        .scroll_segments(&ScopeFilter {
            lineage: Some(lineage.clone()),
            project: Some(project.to_owned()),
            ..Default::default()
        })
        .await;
    let segments = store_result(state, segments).await?;
    Ok(render_digest_with_profile(
        &DigestInput {
            harness: harness.into(),
            project: project.into(),
            lineage: lineage
                .iter()
                .map(|ancestor| ancestor.key.to_string())
                .collect(),
            segments,
        },
        budget,
        profile,
    ))
}
