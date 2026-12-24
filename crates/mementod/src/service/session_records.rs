use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use memento_core::{
    lineage::SessionKey,
    protocol::{Retention, SessionRecord},
};
use serde::Deserialize;

use crate::{
    service::{ServiceError, refresh_activity, validate_link},
    store::{ScopeFilter, Store},
};

#[derive(Deserialize)]
pub(crate) struct SessionUpdate {
    pub(crate) harness: String,
    pub(crate) project: String,
    pub(crate) session: String,
    pub(crate) parent: Option<String>,
    pub(crate) parent_harness: Option<String>,
    pub(crate) parent_cutoff: Option<DateTime<Utc>>,
    pub(crate) retention: Option<Retention>,
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) require_parent: bool,
    #[serde(default)]
    pub(crate) parent_if_unset: bool,
    #[serde(default)]
    pub(crate) moved: bool,
}

pub(crate) async fn list_sessions(
    store: &Store,
    harness: Option<String>,
    project: Option<String>,
    include_deleted: bool,
) -> Result<Vec<SessionRecord>, ServiceError> {
    let mut sessions = store
        .list_sessions_filtered(ScopeFilter {
            harness,
            project,
            ..Default::default()
        })
        .await
        .map_err(ServiceError::Store)?;
    if !include_deleted {
        sessions.retain(|record| record.deleted_at.is_none());
    }
    sessions.sort_by(|left, right| {
        left.created
            .cmp(&right.created)
            .then_with(|| left.session.cmp(&right.session))
    });
    Ok(sessions)
}

pub(crate) async fn merge_session(
    store: &Store,
    update: SessionUpdate,
) -> Result<SessionRecord, ServiceError> {
    let existing = store
        .get_session(&update.harness, &update.session)
        .await
        .map_err(ServiceError::Store)?;
    if existing
        .as_ref()
        .is_some_and(|record| record.deleted_at.is_some())
        && let Some(existing) = existing
    {
        return Ok(existing);
    }
    if !update.moved
        && existing
            .as_ref()
            .is_some_and(|record| record.project != update.project)
    {
        return Err(ServiceError::CrossProject);
    }
    let links = store
        .session_links()
        .await
        .map_err(ServiceError::Store)?
        .into_iter()
        .collect::<BTreeMap<_, _>>();
    let original = existing.clone();
    let mut record = existing.unwrap_or_else(|| new_session_record(&update));
    record.project = update.project.clone();
    apply_parent_update(&mut record, &update);
    if record.parent.is_none() {
        record.parent_cutoff = None;
    }
    validate_parent(store, &record, &update, &links).await?;
    if let Some(retention) = update.retention {
        record.retention = retention;
    }
    if let Some(title) = update.title {
        record.title = Some(title);
    }
    refresh_activity(&mut record, Utc::now());
    if original.as_ref() != Some(&record) {
        store
            .upsert_session(record.clone())
            .await
            .map_err(ServiceError::Store)?;
    }
    Ok(record)
}

fn new_session_record(update: &SessionUpdate) -> SessionRecord {
    SessionRecord {
        harness: update.harness.clone(),
        project: update.project.clone(),
        session: update.session.clone(),
        parent: None,
        parent_harness: None,
        parent_cutoff: None,
        retention: Retention::default(),
        title: None,
        created: Some(Utc::now()),
        last_active_at: None,
        deleted_at: None,
        deleted_reason: None,
        collected_at: None,
    }
}

fn apply_parent_update(record: &mut SessionRecord, update: &SessionUpdate) {
    let apply_parent = !update.parent_if_unset
        || record.parent.is_none()
        || update.parent.as_ref().is_some_and(|parent| {
            record.parent.as_ref() == Some(parent)
                && record.parent_harness.as_deref().unwrap_or(&record.harness)
                    == update.parent_harness.as_deref().unwrap_or(&record.harness)
        });
    if apply_parent && let Some(parent) = &update.parent {
        record.parent = Some(parent.clone());
        if !update.parent_if_unset || update.parent_cutoff.is_some() {
            record.parent_cutoff = update.parent_cutoff;
        }
        record.parent_harness = Some(
            update
                .parent_harness
                .clone()
                .unwrap_or_else(|| record.harness.clone()),
        );
    } else if apply_parent
        && !update.parent_if_unset
        && let Some(parent_harness) = &update.parent_harness
    {
        if record.parent_harness.as_deref().unwrap_or(&record.harness) != parent_harness {
            record.parent_cutoff = None;
        }
        record.parent_harness = Some(parent_harness.clone());
        if update.parent_cutoff.is_some() {
            record.parent_cutoff = update.parent_cutoff;
        }
    } else if apply_parent && !update.parent_if_unset && update.parent_cutoff.is_some() {
        record.parent_cutoff = update.parent_cutoff;
    }
}

async fn validate_parent(
    store: &Store,
    record: &SessionRecord,
    update: &SessionUpdate,
    links: &BTreeMap<SessionKey, Option<SessionKey>>,
) -> Result<(), ServiceError> {
    let Some(parent) = &record.parent else {
        if update.require_parent {
            return Err(ServiceError::ParentUnavailable);
        }
        return Ok(());
    };
    let child = SessionKey {
        harness: record.harness.clone(),
        session: record.session.clone(),
    };
    let parent = SessionKey {
        harness: record
            .parent_harness
            .clone()
            .unwrap_or_else(|| record.harness.clone()),
        session: parent.clone(),
    };
    let parent_record = store
        .get_session(&parent.harness, &parent.session)
        .await
        .map_err(ServiceError::Store)?;
    if update.require_parent
        && parent_record
            .as_ref()
            .is_none_or(|parent| parent.deleted_at.is_some())
    {
        return Err(ServiceError::ParentUnavailable);
    }
    if update.parent.is_some()
        && parent_record.is_some_and(|parent| parent.project != record.project)
    {
        return Err(ServiceError::CrossProject);
    }
    validate_link(&child, &parent, links)
}
