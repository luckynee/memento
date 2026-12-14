use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use memento_core::{
    lineage::SessionKey,
    protocol::{ReleaseRequest, ReleaseResponse, SweepResponse},
};

use crate::{
    service::{
        STALE_REASON, ServiceError, collectible, is_stale_expiry, session_key, stale_sessions,
    },
    store::{ScopeFilter, Store},
};

const COLLECTED_RETENTION_DAYS: i64 = 7;

pub(crate) async fn sweep_projects(
    store: &Store,
    stale_secs: u64,
    project: Option<&str>,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<SweepResponse, ServiceError> {
    let mut response = SweepResponse {
        stale: Vec::new(),
        removed: Vec::new(),
    };
    let records = store
        .list_sessions_filtered(ScopeFilter {
            project: project.map(str::to_owned),
            ..Default::default()
        })
        .await
        .map_err(ServiceError::Store)?;
    let projects = records
        .iter()
        .map(|record| record.project.clone())
        .collect::<BTreeSet<_>>();
    for project in projects {
        let project_records = records
            .iter()
            .filter(|record| record.project == project)
            .cloned()
            .collect::<Vec<_>>();
        let slots = store
            .list_continuations(&project)
            .await
            .map_err(ServiceError::Store)?
            .into_iter()
            .map(|(_, slot)| slot)
            .collect::<Vec<_>>();
        let stale = stale_sessions(&project_records, &slots, now, stale_secs);
        if !dry_run {
            mark_stale_sessions(store, project_records, &stale, now).await?;
            response
                .removed
                .extend(collect_project(store, &project).await?);
        }
        response.stale.extend(stale);
    }
    Ok(response)
}

async fn mark_stale_sessions(
    store: &Store,
    project_records: Vec<memento_core::protocol::SessionRecord>,
    stale: &[SessionKey],
    now: DateTime<Utc>,
) -> Result<(), ServiceError> {
    for mut record in project_records {
        if stale.contains(&session_key(&record)) {
            record.deleted_at = Some(now);
            record.deleted_reason = Some(STALE_REASON.into());
            store
                .upsert_session(record)
                .await
                .map_err(ServiceError::Store)?;
        }
    }
    Ok(())
}

pub(crate) async fn collect_project(
    store: &Store,
    project: &str,
) -> Result<Vec<SessionKey>, ServiceError> {
    let mut records = store
        .list_sessions_filtered(ScopeFilter {
            project: Some(project.to_owned()),
            ..Default::default()
        })
        .await
        .map_err(ServiceError::Store)?;
    let mut slots = store
        .list_continuations(project)
        .await
        .map_err(ServiceError::Store)?;
    let now = Utc::now();
    let mut removed = Vec::new();
    loop {
        let continuation_records = slots
            .iter()
            .map(|(_, slot)| slot.clone())
            .collect::<Vec<_>>();
        let Some(index) = records
            .iter()
            .position(|record| collectible(record, &records, &continuation_records, now))
        else {
            break;
        };
        let key = session_key(&records[index]);
        delete_collected_segments(store, project, &records[index]).await?;
        slots = delete_continuations_of(store, slots, &key).await?;
        records[index].collected_at = Some(now);
        store
            .upsert_session(records[index].clone())
            .await
            .map_err(ServiceError::Store)?;
        removed.push(key);
    }
    delete_expired_collected(store, project, records, now).await?;
    Ok(removed)
}

async fn delete_collected_segments(
    store: &Store,
    project: &str,
    record: &memento_core::protocol::SessionRecord,
) -> Result<(), ServiceError> {
    let key = session_key(record);
    let deleted = if is_stale_expiry(record) {
        store.delete_non_durable_segments(project, &key).await
    } else {
        store
            .delete_segments(&ScopeFilter {
                project: Some(project.to_owned()),
                sessions: Some(vec![key]),
                ..Default::default()
            })
            .await
    };
    deleted.map(|_| ()).map_err(ServiceError::Store)
}

async fn delete_continuations_of(
    store: &Store,
    slots: Vec<(String, memento_core::protocol::ContinuationRecord)>,
    key: &SessionKey,
) -> Result<Vec<(String, memento_core::protocol::ContinuationRecord)>, ServiceError> {
    let mut remaining = Vec::new();
    for (id, slot) in slots {
        if (slot.parent_harness == key.harness && slot.parent_session == key.session)
            || slot.claimed_by.as_ref() == Some(key)
        {
            store
                .delete_continuation(id)
                .await
                .map_err(ServiceError::Store)?;
        } else {
            remaining.push((id, slot));
        }
    }
    Ok(remaining)
}

async fn delete_expired_collected(
    store: &Store,
    project: &str,
    records: Vec<memento_core::protocol::SessionRecord>,
    now: DateTime<Utc>,
) -> Result<(), ServiceError> {
    let mut expired = Vec::new();
    for record in records {
        let past_retention = record.collected_at.is_some_and(|collected| {
            now.signed_duration_since(collected) > chrono::Duration::days(COLLECTED_RETENTION_DAYS)
        });
        if past_retention && !holds_retained_segments(store, project, &record).await? {
            expired.push(session_key(&record));
        }
    }
    if expired.is_empty() {
        return Ok(());
    }
    store
        .delete_sessions(&ScopeFilter {
            project: Some(project.to_owned()),
            sessions: Some(expired),
            ..Default::default()
        })
        .await
        .map_err(ServiceError::Store)
}

async fn holds_retained_segments(
    store: &Store,
    project: &str,
    record: &memento_core::protocol::SessionRecord,
) -> Result<bool, ServiceError> {
    if !is_stale_expiry(record) {
        return Ok(false);
    }
    let retained = store
        .count_segments(&ScopeFilter {
            project: Some(project.to_owned()),
            sessions: Some(vec![session_key(record)]),
            ..Default::default()
        })
        .await
        .map_err(ServiceError::Store)?;
    Ok(retained > 0)
}

pub(crate) async fn release_session(
    store: &Store,
    request: ReleaseRequest,
) -> Result<ReleaseResponse, ServiceError> {
    let Some(mut record) = store
        .get_session(&request.harness, &request.session)
        .await
        .map_err(ServiceError::Store)?
    else {
        return Ok(not_released());
    };
    if record.project != request.project {
        return Ok(not_released());
    }
    let reason = request.reason.unwrap_or_else(|| "deleted".into());
    let overrides_stale_expiry = is_stale_expiry(&record) && reason != STALE_REASON;
    if record.deleted_at.is_none() || overrides_stale_expiry {
        record.deleted_at = Some(Utc::now());
        record.deleted_reason = Some(reason);
        record.collected_at = None;
        store
            .upsert_session(record)
            .await
            .map_err(ServiceError::Store)?;
    }
    let removed = collect_project(store, &request.project).await?;
    Ok(ReleaseResponse {
        released: true,
        removed,
    })
}

fn not_released() -> ReleaseResponse {
    ReleaseResponse {
        released: false,
        removed: Vec::new(),
    }
}
