use std::collections::BTreeMap;

use chrono::{Duration, Utc};
use memento_core::{
    lineage::SessionKey,
    protocol::{ClaimRequest, ContinuationRecord, ContinuationRequest, SessionRecord},
};

use crate::{
    service::{ServiceError, SessionUpdate, merge_session, validate_link},
    store::Store,
};

const CONTINUATION_EXPIRY_HOURS: i64 = 24;

pub(crate) struct ClaimedSession {
    pub record: SessionRecord,
    pub parent_harness: String,
    pub parent_session: String,
}

pub(crate) async fn put_continuation(
    store: &Store,
    request: ContinuationRequest,
) -> Result<ContinuationRecord, ServiceError> {
    let parent = store
        .get_session(&request.parent_harness, &request.parent_session)
        .await
        .map_err(ServiceError::Store)?;
    let Some(parent) = parent else {
        return Err(ServiceError::ParentNotFound);
    };
    if parent.project != request.project {
        return Err(ServiceError::CrossProject);
    }
    if parent.deleted_at.is_some() {
        return Err(ServiceError::ParentDeleted);
    }
    let record = ContinuationRecord {
        project: request.project,
        parent_harness: request.parent_harness,
        parent_session: request.parent_session,
        target_harness: request.target_harness,
        created: Utc::now(),
        claimed_by: None,
        claimed_at: None,
    };
    store
        .upsert_continuation(record.clone())
        .await
        .map_err(ServiceError::Store)?;
    Ok(record)
}

pub(crate) async fn claim_continuation(
    store: &Store,
    request: &ClaimRequest,
) -> Result<Option<ClaimedSession>, ServiceError> {
    let caller = SessionKey {
        harness: request.harness.clone(),
        session: request.session.clone(),
    };
    let Some((id, mut pending)) = select_claimable(store, request, &caller).await? else {
        return Ok(None);
    };
    let parent = store
        .get_session(&pending.parent_harness, &pending.parent_session)
        .await
        .map_err(ServiceError::Store)?;
    if parent.is_some_and(|parent| parent.project != request.project) {
        return Err(ServiceError::CrossProject);
    }
    let links = store
        .session_links()
        .await
        .map_err(ServiceError::Store)?
        .into_iter()
        .collect::<BTreeMap<_, _>>();
    let parent_key = SessionKey {
        harness: pending.parent_harness.clone(),
        session: pending.parent_session.clone(),
    };
    validate_link(&caller, &parent_key, &links)?;
    if pending.claimed_by.is_none() {
        pending.claimed_by = Some(caller);
        pending.claimed_at = Some(Utc::now());
        store
            .write_continuation(id, pending.clone())
            .await
            .map_err(ServiceError::Store)?;
    }
    let record = merge_session(
        store,
        SessionUpdate {
            harness: request.harness.clone(),
            project: request.project.clone(),
            session: request.session.clone(),
            parent: Some(pending.parent_session.clone()),
            parent_harness: Some(pending.parent_harness.clone()),
            parent_cutoff: None,
            retention: None,
            title: None,
            require_parent: false,
            parent_if_unset: false,
            moved: false,
        },
    )
    .await?;
    Ok(Some(ClaimedSession {
        record,
        parent_harness: pending.parent_harness,
        parent_session: pending.parent_session,
    }))
}

async fn select_claimable(
    store: &Store,
    request: &ClaimRequest,
    caller: &SessionKey,
) -> Result<Option<(String, ContinuationRecord)>, ServiceError> {
    let mut records = store
        .list_continuations(&request.project)
        .await
        .map_err(ServiceError::Store)?;
    records.retain(|(_, pending)| {
        pending.target_harness.is_none()
            || pending.target_harness.as_deref() == Some(&request.harness)
    });
    records.sort_by_key(|(_, pending)| {
        (
            pending.claimed_by.as_ref() != Some(caller),
            pending.target_harness.is_none(),
        )
    });
    for (id, pending) in records {
        if Utc::now().signed_duration_since(pending.claimed_at.unwrap_or(pending.created))
            >= Duration::hours(CONTINUATION_EXPIRY_HOURS)
        {
            store
                .delete_continuation(id)
                .await
                .map_err(ServiceError::Store)?;
            continue;
        }
        if pending
            .claimed_by
            .as_ref()
            .is_some_and(|claimed| claimed != caller)
        {
            continue;
        }
        return Ok(Some((id, pending)));
    }
    Ok(None)
}
