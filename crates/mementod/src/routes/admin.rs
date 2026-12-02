use super::sessions::{collect_project, session_key};
use super::*;

pub(super) async fn forget(
    State(state): State<RouterState>,
    body: Result<Json<ForgetRequest>, JsonRejection>,
) -> ApiResult<ForgetResponse> {
    let request = json_body(body)?;
    required(&request.harness)?;
    if let Some(project) = &request.project {
        required(project)?;
    }
    let _operation = state.operation_lock.write().await;
    let _guard = state.registry_lock.lock().await;
    let sessions = match request.scope {
        ForgetScope::Project => {
            required(request.project.as_deref().unwrap_or_default())?;
            None
        }
        ForgetScope::Session | ForgetScope::Lineage => {
            let session = request.session.as_deref().unwrap_or_default();
            required(session)?;
            if request.scope == ForgetScope::Session {
                Some(vec![SessionKey {
                    harness: request.harness.clone(),
                    session: session.to_owned(),
                }])
            } else {
                let links = state.app.store.session_links().await;
                let links = store_result(&state, links)
                    .await?
                    .into_iter()
                    .map(|(key, parent)| SessionLink { key, parent })
                    .collect::<Vec<_>>();
                Some(lineage::descendants(
                    &SessionKey {
                        harness: request.harness.clone(),
                        session: session.to_owned(),
                    },
                    &links,
                ))
            }
        }
    };
    let affected_projects = if let Some(project) = &request.project {
        vec![project.clone()]
    } else {
        let records = state
            .app
            .store
            .list_sessions_filtered(ScopeFilter {
                sessions: sessions.clone(),
                ..Default::default()
            })
            .await;
        store_result(&state, records)
            .await?
            .into_iter()
            .map(|record| record.project)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    };
    let filter = ScopeFilter {
        harness: None,
        project: request.project,
        sessions,
        ..Default::default()
    };
    if request.dry_run {
        let segments = state.app.store.count_segments(&filter).await;
        let would_delete =
            usize::try_from(store_result(&state, segments).await?).map_err(ApiError::internal)?;
        let records = state.app.store.list_sessions_filtered(filter.clone()).await;
        let mut sessions = store_result(&state, records)
            .await?
            .iter()
            .map(session_key)
            .collect::<Vec<_>>();
        sessions.sort();
        sessions.dedup();
        return Ok(Json(ForgetResponse {
            deleted: 0,
            would_delete,
            sessions,
        }));
    }
    let deleted = state.app.store.delete_segments(&filter).await;
    let deleted = store_result(&state, deleted).await?;
    let result = state.app.store.delete_sessions(&filter).await;
    store_result(&state, result).await?;
    if request.scope == ForgetScope::Project {
        let result = state
            .app
            .store
            .delete_project_continuations(filter.project.as_deref().unwrap_or_default())
            .await;
        store_result(&state, result).await?;
    }
    for project in affected_projects {
        collect_project(&state, &project).await?;
    }
    Ok(Json(ForgetResponse {
        deleted: usize::try_from(deleted).map_err(ApiError::internal)?,
        would_delete: 0,
        sessions: Vec::new(),
    }))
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
