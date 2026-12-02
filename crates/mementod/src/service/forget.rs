use std::collections::BTreeSet;

use memento_core::{
    lineage::{self, SessionKey, SessionLink},
    protocol::{ForgetRequest, ForgetScope},
};

use crate::{
    service::{ServiceError, collect_project, session_key},
    store::{ScopeFilter, Store},
};

pub(crate) struct ForgetOutcome {
    pub deleted: u64,
    pub would_delete: u64,
    pub sessions: Vec<SessionKey>,
}

pub(crate) async fn forget(
    store: &Store,
    request: &ForgetRequest,
) -> Result<ForgetOutcome, ServiceError> {
    let sessions = scoped_sessions(store, request).await?;
    let affected_projects = affected_projects(store, request, sessions.clone()).await?;
    let filter = ScopeFilter {
        harness: None,
        project: request.project.clone(),
        sessions,
        ..Default::default()
    };
    if request.dry_run {
        return preview(store, &filter).await;
    }
    let deleted = store
        .delete_segments(&filter)
        .await
        .map_err(ServiceError::Store)?;
    store
        .delete_sessions(&filter)
        .await
        .map_err(ServiceError::Store)?;
    if request.scope == ForgetScope::Project {
        store
            .delete_project_continuations(filter.project.as_deref().unwrap_or_default())
            .await
            .map_err(ServiceError::Store)?;
    }
    for project in affected_projects {
        collect_project(store, &project).await?;
    }
    Ok(ForgetOutcome {
        deleted,
        would_delete: 0,
        sessions: Vec::new(),
    })
}

async fn scoped_sessions(
    store: &Store,
    request: &ForgetRequest,
) -> Result<Option<Vec<SessionKey>>, ServiceError> {
    let session = request.session.as_deref().unwrap_or_default();
    let key = SessionKey {
        harness: request.harness.clone(),
        session: session.to_owned(),
    };
    match request.scope {
        ForgetScope::Project => Ok(None),
        ForgetScope::Session => Ok(Some(vec![key])),
        ForgetScope::Lineage => {
            let links = store
                .session_links()
                .await
                .map_err(ServiceError::Store)?
                .into_iter()
                .map(|(key, parent)| SessionLink { key, parent })
                .collect::<Vec<_>>();
            Ok(Some(lineage::descendants(&key, &links)))
        }
    }
}

async fn affected_projects(
    store: &Store,
    request: &ForgetRequest,
    sessions: Option<Vec<SessionKey>>,
) -> Result<Vec<String>, ServiceError> {
    if let Some(project) = &request.project {
        return Ok(vec![project.clone()]);
    }
    let records = store
        .list_sessions_filtered(ScopeFilter {
            sessions,
            ..Default::default()
        })
        .await
        .map_err(ServiceError::Store)?;
    Ok(records
        .into_iter()
        .map(|record| record.project)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect())
}

async fn preview(store: &Store, filter: &ScopeFilter) -> Result<ForgetOutcome, ServiceError> {
    let would_delete = store
        .count_segments(filter)
        .await
        .map_err(ServiceError::Store)?;
    let mut sessions = store
        .list_sessions_filtered(filter.clone())
        .await
        .map_err(ServiceError::Store)?
        .iter()
        .map(session_key)
        .collect::<Vec<_>>();
    sessions.sort();
    sessions.dedup();
    Ok(ForgetOutcome {
        deleted: 0,
        would_delete,
        sessions,
    })
}
