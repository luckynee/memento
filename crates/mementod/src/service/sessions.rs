use chrono::{DateTime, Duration, Utc};
use std::collections::BTreeMap;

use memento_core::{
    lineage::{self, Ancestor, SessionKey, SessionLink},
    protocol::{IngestRequest, Kind, Retention, SessionRecord},
    segment::Segment,
};
use uuid::Uuid;

use crate::{
    routes::RouterState,
    service::{ServiceError, refresh_activity},
    store::{ScopeFilter, Store},
};

pub(crate) async fn prepare_ingest_session_from_store(
    store: &Store,
    request: &IngestRequest,
) -> Result<Option<SessionRecord>, ServiceError> {
    let existing = store
        .get_session(&request.harness, &request.session)
        .await
        .map_err(ServiceError::Store)?;
    if existing
        .as_ref()
        .is_some_and(|record| record.deleted_at.is_some())
    {
        return Ok(None);
    }
    if existing
        .as_ref()
        .is_some_and(|record| record.project != request.project)
    {
        return Err(ServiceError::CrossProject);
    }
    if let Some(mut record) = existing {
        if refresh_activity(&mut record, Utc::now()) {
            store
                .upsert_session(record.clone())
                .await
                .map_err(ServiceError::Store)?;
        }
        return Ok(Some(record));
    }
    let now = Utc::now();
    let record = SessionRecord {
        harness: request.harness.clone(),
        project: request.project.clone(),
        session: request.session.clone(),
        parent: None,
        parent_harness: None,
        parent_cutoff: None,
        retention: Retention::default(),
        title: None,
        created: Some(now),
        last_active_at: Some(now),
        deleted_at: None,
        deleted_reason: None,
        collected_at: None,
    };
    store
        .upsert_session(record.clone())
        .await
        .map_err(ServiceError::Store)?;
    Ok(Some(record))
}

pub(crate) async fn prepare_ingest_session_from_state(
    state: &RouterState,
    request: &IngestRequest,
) -> Result<Option<SessionRecord>, ServiceError> {
    prepare_ingest_session_from_store(state.store(), request).await
}

pub(crate) async fn render_session_digest_for_session(
    state: &RouterState,
    harness: &str,
    project: &str,
    session: &str,
    budget: Option<usize>,
    profile: memento_core::digest::DigestProfile,
) -> Result<memento_core::protocol::DigestResponse, ServiceError> {
    crate::service::render_session_digest(
        state.store(),
        harness,
        project,
        ancestors_with_cutoffs_from_state(state, harness, session).await?,
        budget,
        profile,
    )
    .await
}

pub(crate) fn recalled_question_ids(segments: &[Segment], recalled_at: DateTime<Utc>) -> Vec<Uuid> {
    let earliest = recalled_at - Duration::minutes(30);
    let latest = segments
        .iter()
        .filter(|segment| {
            segment.kind == Kind::UserRequest && segment.ts >= earliest && segment.ts <= recalled_at
        })
        .max_by(|left, right| {
            left.ts
                .cmp(&right.ts)
                .then(left.source_id.cmp(&right.source_id))
        });
    let Some(latest) = latest else {
        return Vec::new();
    };
    let chunks: Vec<_> = segments
        .iter()
        .filter(|segment| {
            segment.kind == Kind::UserRequest && segment.source_id == latest.source_id
        })
        .collect();
    if !chunks.iter().any(|segment| segment.text.contains('?')) {
        return Vec::new();
    }
    chunks.iter().map(|segment| segment.id).collect()
}

pub(crate) async fn ancestors_with_cutoffs(
    store: &Store,
    harness: &str,
    session: &str,
) -> Result<Vec<Ancestor>, ServiceError> {
    let records = store
        .list_sessions_filtered(ScopeFilter::default())
        .await
        .map_err(ServiceError::Store)?;
    let links = records
        .into_iter()
        .filter_map(|record| {
            let key = SessionKey {
                harness: record.harness.clone(),
                session: record.session.clone(),
            };
            record.parent.map(|parent| {
                (
                    key,
                    (
                        SessionKey {
                            harness: record.parent_harness.unwrap_or(record.harness),
                            session: parent,
                        },
                        record.parent_cutoff,
                    ),
                )
            })
        })
        .collect::<BTreeMap<_, _>>();
    let child = SessionKey {
        harness: harness.to_owned(),
        session: session.to_owned(),
    };
    let ancestors = lineage::ancestors_with_cutoffs(&child, |key| links.get(key).cloned())
        .map_err(ServiceError::StoredLineage)?;
    Ok(ancestors)
}

pub(crate) async fn ancestors_with_cutoffs_from_state(
    state: &RouterState,
    harness: &str,
    session: &str,
) -> Result<Vec<Ancestor>, ServiceError> {
    ancestors_with_cutoffs(state.store(), harness, session).await
}

pub(crate) fn validate_link(
    child: &SessionKey,
    parent: &SessionKey,
    links: &BTreeMap<SessionKey, Option<SessionKey>>,
) -> Result<(), ServiceError> {
    if lineage::would_create_cycle(child, parent, |session| {
        links.get(session).cloned().flatten()
    }) {
        return Err(ServiceError::Cycle);
    }
    let mut updated_links = links.clone();
    updated_links.insert(child.clone(), Some(parent.clone()));
    let links = updated_links
        .iter()
        .map(|(key, parent)| SessionLink {
            key: key.clone(),
            parent: parent.clone(),
        })
        .collect::<Vec<_>>();
    for descendant in lineage::descendants(child, &links) {
        if let Err(error) = lineage::ancestors(&descendant, |session| {
            updated_links.get(session).cloned().flatten()
        }) {
            return Err(match error {
                lineage::LineageError::TooDeep { .. } => ServiceError::TooDeep,
                lineage::LineageError::Cycle { .. } => ServiceError::Cycle,
            });
        }
    }
    Ok(())
}

pub(crate) fn stale_sessions(
    records: &[SessionRecord],
    slots: &[memento_core::protocol::ContinuationRecord],
    now: DateTime<Utc>,
    stale_secs: u64,
) -> Vec<SessionKey> {
    if stale_secs == 0 {
        return Vec::new();
    }
    let threshold = i64::try_from(stale_secs)
        .ok()
        .and_then(Duration::try_seconds)
        .and_then(|duration| now.checked_sub_signed(duration))
        .unwrap_or(DateTime::<Utc>::MIN_UTC);
    let records = records
        .iter()
        .filter(|record| record.collected_at.is_none())
        .collect::<Vec<_>>();
    let links = records
        .iter()
        .map(|record| SessionLink {
            key: session_key(record),
            parent: record.parent.as_ref().map(|parent| SessionKey {
                harness: record
                    .parent_harness
                    .clone()
                    .unwrap_or_else(|| record.harness.clone()),
                session: parent.clone(),
            }),
        })
        .collect::<Vec<_>>();
    let active = records
        .iter()
        .filter(|record| {
            record.last_active_at.is_none_or(|last| last >= threshold)
                || slots.iter().any(|slot| {
                    slot.parent_harness == record.harness
                        && slot.parent_session == record.session
                        && slot.claimed_by.is_none()
                        && now.signed_duration_since(slot.created) < Duration::hours(24)
                })
        })
        .map(|record| session_key(record))
        .collect::<std::collections::BTreeSet<_>>();
    let mut stale = records
        .iter()
        .filter(|record| record.deleted_at.is_none() && record.retention != Retention::Keep)
        .filter(|record| {
            lineage::descendants(&session_key(record), &links)
                .iter()
                .all(|descendant| !active.contains(descendant))
        })
        .map(|record| session_key(record))
        .collect::<Vec<_>>();
    stale.sort();
    stale
}

pub(crate) const STALE_REASON: &str = "stale";

pub(crate) fn is_stale_expiry(record: &SessionRecord) -> bool {
    record.deleted_at.is_some() && record.deleted_reason.as_deref() == Some(STALE_REASON)
}

pub(crate) fn session_key(record: &SessionRecord) -> SessionKey {
    SessionKey {
        harness: record.harness.clone(),
        session: record.session.clone(),
    }
}

pub(crate) fn collectible(
    record: &SessionRecord,
    records: &[SessionRecord],
    continuations: &[memento_core::protocol::ContinuationRecord],
    now: DateTime<Utc>,
) -> bool {
    let key = session_key(record);
    record.deleted_at.is_some()
        && record.collected_at.is_none()
        && record.retention != Retention::Keep
        && !records.iter().any(|child| {
            child.collected_at.is_none()
                && child.parent.as_deref() == Some(&key.session)
                && child.parent_harness.as_deref().unwrap_or(&child.harness) == key.harness
        })
        && !continuations.iter().any(|slot| {
            slot.parent_harness == key.harness
                && slot.parent_session == key.session
                && slot.claimed_by.is_none()
                && now.signed_duration_since(slot.created) < Duration::hours(24)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recalled_question_selection_uses_window_kind_and_question_mark() {
        let recalled_at: DateTime<Utc> = "2026-01-01T00:30:00Z".parse().unwrap();
        let segment = Segment {
            id: Uuid::from_u128(1),
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            kind: Kind::UserRequest,
            text: "What happened?".into(),
            source_id: "q".into(),
            chunk_index: 0,
            ts: recalled_at - Duration::minutes(30),
            tool: None,
            recalled: false,
            key: None,
            path: None,
            paths: vec![],
        };
        assert_eq!(
            recalled_question_ids(std::slice::from_ref(&segment), recalled_at),
            vec![segment.id]
        );
        let mut non_question = segment.clone();
        non_question.text = "A plain instruction".into();
        assert!(recalled_question_ids(&[non_question], recalled_at).is_empty());
        let mut old = segment.clone();
        old.ts -= Duration::nanoseconds(1);
        assert!(recalled_question_ids(&[old], recalled_at).is_empty());
        let mut decision = segment.clone();
        decision.kind = Kind::Decision;
        assert!(recalled_question_ids(&[decision], recalled_at).is_empty());
        let mut future = segment;
        future.ts = recalled_at + Duration::nanoseconds(1);
        assert!(recalled_question_ids(&[future], recalled_at).is_empty());
    }
}
