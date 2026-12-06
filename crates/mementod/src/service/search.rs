use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use memento_core::{
    key::KeyLatest,
    lineage::{Ancestor, SessionKey},
    protocol::{Scope, SearchHit, SearchRequest},
    rerank::{Candidate, LatestKeys, MemoryPolicy, RerankConfig, RerankOptions, rerank_with},
    segment::Segment,
};

use crate::{routes::RouterState, service::ServiceError, store::ScopeFilter};

pub(crate) async fn search_hits(
    store: &crate::store::Store,
    rerank: &RerankConfig,
    request: &SearchRequest,
    lineage: Option<Vec<Ancestor>>,
) -> Result<Vec<SearchHit>, ServiceError> {
    let records = store
        .list_sessions_filtered(ScopeFilter {
            project: (request.scope != Scope::Global).then_some(request.project.clone()),
            ..Default::default()
        })
        .await
        .map_err(ServiceError::Store)?;
    let hidden = records
        .iter()
        .filter(|record| {
            record.collected_at.is_some()
                || (matches!(request.scope, Scope::Project | Scope::Global)
                    && record.deleted_at.is_some())
        })
        .map(|record| SessionKey {
            harness: record.harness.clone(),
            session: record.session.clone(),
        })
        .collect::<HashSet<_>>();
    let mut lineage = lineage;
    if let Some(keys) = &mut lineage {
        keys.retain(|ancestor| !hidden.contains(&ancestor.key));
        if keys.is_empty() {
            return Ok(Vec::new());
        }
    }
    let filter = ScopeFilter {
        harness: None,
        project: (request.scope != Scope::Global).then_some(request.project.clone()),
        session: None,
        sessions: None,
        lineage,
        kinds: request.kinds.clone(),
    };
    let excluded_sources = request
        .exclude_sources
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>();
    let candidates = store
        .hybrid_candidates(&request.query, &filter, 100)
        .await
        .map_err(ServiceError::Store)?
        .into_iter()
        .filter(|(segment, _)| {
            !hidden.contains(&segment_session_key(segment))
                && !is_excluded_source(segment, request, &excluded_sources)
        })
        .map(|(segment, fused_score)| Candidate {
            segment,
            fused_score,
        })
        .collect::<Vec<_>>();
    let keyed = latest_keyed_segments(store, &candidates, &hidden).await?;
    let latest = keyed
        .iter()
        .map(|(key, segment)| (key.clone(), KeyLatest::from_segment(segment)))
        .collect::<LatestKeys>();
    Ok(rerank_with(
        &request.query,
        candidates,
        request.k,
        &RerankOptions {
            config: rerank,
            policy: &MemoryPolicy::default(),
            latest: &latest,
            currents: &keyed,
            explain: request.explain,
        },
    ))
}

pub(crate) async fn search_with_state(
    state: &RouterState,
    request: &SearchRequest,
    lineage: Option<Vec<Ancestor>>,
) -> Result<Vec<SearchHit>, ServiceError> {
    search_hits(state.store(), &state.app_state().rerank, request, lineage).await
}

fn is_excluded_source(
    segment: &Segment,
    request: &SearchRequest,
    excluded_sources: &HashSet<&str>,
) -> bool {
    segment.harness == request.harness
        && segment.session == request.session
        && excluded_sources.contains(memento_core::segment::base_source_id(&segment.source_id))
}

fn segment_session_key(segment: &Segment) -> SessionKey {
    SessionKey {
        harness: segment.harness.clone(),
        session: segment.session.clone(),
    }
}

async fn latest_keyed_segments(
    store: &crate::store::Store,
    candidates: &[Candidate],
    hidden: &HashSet<SessionKey>,
) -> Result<HashMap<(String, String), Segment>, ServiceError> {
    let mut keys_by_project: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for candidate in candidates {
        if let Some(key) = &candidate.segment.key {
            keys_by_project
                .entry(&candidate.segment.project)
                .or_default()
                .insert(key.clone());
        }
    }
    let mut latest = HashMap::new();
    for (project, keys) in keys_by_project {
        let keys = keys.into_iter().collect::<Vec<_>>();
        let mut segments = store
            .keyed_segments(project, Some(&keys))
            .await
            .map_err(ServiceError::Store)?;
        segments.retain(|segment| !hidden.contains(&segment_session_key(segment)));
        for (key, current) in memento_core::key::latest_per_key(&segments) {
            if let Some(segment) = segments
                .iter()
                .filter(|segment| segment.key.as_deref() == Some(key.as_str()))
                .filter(|segment| current.is_same_note(segment))
                .min_by_key(|segment| segment.chunk_index)
            {
                latest.insert((project.to_owned(), key), segment.clone());
            }
        }
    }
    Ok(latest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segment(harness: &str, session: &str, source_id: &str, chunk_index: u32) -> Segment {
        Segment {
            id: uuid::Uuid::nil(),
            harness: harness.into(),
            project: "p".into(),
            session: session.into(),
            kind: memento_core::protocol::Kind::UserRequest,
            text: "text".into(),
            source_id: source_id.into(),
            chunk_index,
            ts: chrono::DateTime::UNIX_EPOCH,
            tool: None,
            recalled: false,
            key: None,
            path: None,
            paths: Vec::new(),
        }
    }

    #[test]
    fn excluded_source_matches_all_chunks_only_in_requesting_session() {
        let request = SearchRequest {
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            query: "q".into(),
            scope: Scope::Global,
            k: 8,
            kinds: None,
            exclude_sources: vec!["source".into()],
            explain: false,
        };
        let excluded_sources = request
            .exclude_sources
            .iter()
            .map(String::as_str)
            .collect::<HashSet<_>>();
        assert!(is_excluded_source(
            &segment("h", "s", "source", 0),
            &request,
            &excluded_sources
        ));
        assert!(is_excluded_source(
            &segment("h", "s", "source", 1),
            &request,
            &excluded_sources
        ));
        assert!(is_excluded_source(
            &segment("h", "s", "source#decision-0", 0),
            &request,
            &excluded_sources
        ));
        assert!(is_excluded_source(
            &segment("h", "s", "source#decision-12", 0),
            &request,
            &excluded_sources
        ));
        assert!(!is_excluded_source(
            &segment("h", "other", "source", 0),
            &request,
            &excluded_sources
        ));
        assert!(!is_excluded_source(
            &segment("other", "s", "source", 0),
            &request,
            &excluded_sources
        ));
        assert!(!is_excluded_source(
            &segment("h", "s", "different", 0),
            &request,
            &excluded_sources
        ));
        assert!(!is_excluded_source(
            &segment("h", "s", "source", 0),
            &request,
            &HashSet::new()
        ));
    }

    #[test]
    fn segment_session_key_uses_both_identity_fields() {
        let segment = Segment {
            id: uuid::Uuid::nil(),
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            kind: memento_core::protocol::Kind::Decision,
            text: "value".into(),
            source_id: "source".into(),
            chunk_index: 0,
            ts: chrono::DateTime::UNIX_EPOCH,
            tool: None,
            recalled: false,
            key: None,
            path: None,
            paths: Vec::new(),
        };
        assert_eq!(
            segment_session_key(&segment),
            SessionKey {
                harness: "h".into(),
                session: "s".into(),
            }
        );
    }
}
