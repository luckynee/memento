use memento_core::{
    digest::{DigestInput, DigestProfile, render_digest_with_profile},
    protocol::{DigestResponse, resolve_digest_budget},
};

use crate::{
    routes::RouterState,
    service::{ServiceError, is_stale_expiry},
    store::{ScopeFilter, Store},
};

pub(crate) async fn render_session_digest(
    store: &Store,
    harness: &str,
    project: &str,
    lineage: Vec<memento_core::lineage::Ancestor>,
    budget: Option<usize>,
    profile: DigestProfile,
) -> Result<DigestResponse, ServiceError> {
    let budget = resolve_digest_budget(budget);
    let records = store
        .list_sessions_filtered(ScopeFilter {
            project: Some(project.to_owned()),
            ..Default::default()
        })
        .await
        .map_err(ServiceError::Store)?;
    let lineage = lineage
        .into_iter()
        .filter(|ancestor| {
            !records.iter().any(|record| {
                record.harness == ancestor.key.harness
                    && record.session == ancestor.key.session
                    && record.collected_at.is_some()
                    && !is_stale_expiry(record)
            })
        })
        .collect::<Vec<_>>();
    let requested_session_in_project = lineage.first().is_some_and(|requested| {
        records.iter().any(|record| {
            record.harness == requested.key.harness && record.session == requested.key.session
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
    let segments = store
        .scroll_segments(&ScopeFilter {
            lineage: Some(lineage.clone()),
            project: (!requested_session_in_project).then(|| project.to_owned()),
            ..Default::default()
        })
        .await
        .map_err(ServiceError::Store)?;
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

pub(crate) async fn render_session_digest_from_state(
    state: &RouterState,
    harness: &str,
    project: &str,
    lineage: Vec<memento_core::lineage::Ancestor>,
    budget: Option<usize>,
    profile: DigestProfile,
) -> Result<DigestResponse, ServiceError> {
    render_session_digest(state.store(), harness, project, lineage, budget, profile).await
}
