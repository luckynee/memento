use chrono::{DateTime, Duration, Utc};
use memento_core::protocol::SessionRecord;
use tokio::sync::Mutex;

use crate::store::{ScopeFilter, Store};

pub(crate) fn refresh_activity(record: &mut SessionRecord, now: DateTime<Utc>) -> bool {
    if record.deleted_at.is_some()
        || record
            .last_active_at
            .is_some_and(|last| now.signed_duration_since(last) < Duration::minutes(15))
    {
        return false;
    }
    record.last_active_at = Some(now);
    true
}

async fn record_activity(
    store: &Store,
    registry_lock: &Mutex<()>,
    harness: &str,
    project: &str,
    session: &str,
) -> anyhow::Result<()> {
    let _guard = registry_lock.lock().await;
    if let Some(mut record) = store.get_session(harness, session).await?
        && record.project == project
        && refresh_activity(&mut record, Utc::now())
    {
        store.upsert_session(record).await?;
    }
    Ok(())
}

pub(crate) async fn read_activity(
    store: &Store,
    registry_lock: &Mutex<()>,
    harness: &str,
    project: &str,
    session: &str,
) {
    if let Err(error) = record_activity(store, registry_lock, harness, project, session).await {
        tracing::warn!(?error, "recording read activity failed");
    }
}

pub(crate) async fn backfill_activity(store: &Store, now: DateTime<Utc>) -> anyhow::Result<usize> {
    let records = store.list_sessions_filtered(ScopeFilter::default()).await?;
    let mut updated = 0;
    for mut record in records {
        if record.last_active_at.is_none() {
            record.last_active_at = Some(now);
            store.upsert_session(record).await?;
            updated += 1;
        }
    }
    Ok(updated)
}
