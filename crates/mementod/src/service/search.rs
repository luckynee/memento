use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use memento_core::{
    key::KeyLatest,
    lineage::{Ancestor, SessionKey},
    protocol::{DEFAULT_SEARCH_LIMIT, Scope, SearchHit, SearchRequest},
    rerank::{Candidate, LatestKeys, MemoryPolicy, RerankConfig, RerankOptions, rerank_with},
    segment::Segment,
};

use crate::{
    routes::RouterState,
    service::{ServiceError, is_stale_expiry},
    store::ScopeFilter,
};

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
            !is_stale_expiry(record)
                && (record.collected_at.is_some()
                    || (matches!(request.scope, Scope::Project | Scope::Global)
                        && record.deleted_at.is_some()))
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
    let mut hidden_sessions = BTreeMap::<String, BTreeSet<String>>::new();
    for key in &hidden {
        hidden_sessions
            .entry(key.harness.clone())
            .or_default()
            .insert(key.session.clone());
    }
    let filter = ScopeFilter {
        harness: None,
        project: (request.scope != Scope::Global).then_some(request.project.clone()),
        session: None,
        sessions: None,
        lineage,
        kinds: request.kinds.clone(),
        hidden_sessions,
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
        .filter(|(segment, _, _)| {
            !hidden.contains(&segment_session_key(segment))
                && !is_excluded_source(segment, request, &excluded_sources)
        })
        .map(|(segment, fused_score, vector)| Candidate {
            segment,
            fused_score,
            vector: Some(vector.into()),
        })
        .collect::<Vec<_>>();
    let keyed = latest_keyed_segments(store, &candidates, &hidden).await?;
    let latest = keyed
        .iter()
        .map(|(key, segment)| (key.clone(), KeyLatest::from_segment(segment)))
        .collect::<LatestKeys>();
    let hits = rerank_with(
        &request.query,
        candidates,
        search_k_window(request.k),
        &RerankOptions {
            config: rerank,
            policy: &MemoryPolicy::default(),
            latest: &latest,
            currents: &keyed,
            explain: request.explain,
        },
    );
    let deferred = defer_edit_superseded(store, hits).await?;
    Ok(deferred.into_iter().take(request.k).collect())
}

fn search_k_window(k: usize) -> usize {
    k.div_ceil(DEFAULT_SEARCH_LIMIT) * DEFAULT_SEARCH_LIMIT
}

async fn defer_edit_superseded(
    store: &crate::store::Store,
    hits: Vec<SearchHit>,
) -> Result<Vec<SearchHit>, ServiceError> {
    let superseded = store
        .edit_superseded_ids(hits.iter().map(|hit| hit.id).collect())
        .await
        .map_err(ServiceError::Store)?;
    if superseded.is_empty() {
        return Ok(hits);
    }
    Ok(hits
        .chunks(DEFAULT_SEARCH_LIMIT)
        .flat_map(|block| {
            let (deferred, kept): (Vec<_>, Vec<_>) = block
                .iter()
                .cloned()
                .partition(|hit| superseded.contains(&hit.id));
            kept.into_iter().chain(deferred)
        })
        .collect())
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
    use crate::embed::FakeEmbedder;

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

    #[test]
    fn search_k_window_rounds_up_to_eight_hit_blocks() {
        assert_eq!(search_k_window(8), 8);
        assert_eq!(search_k_window(9), 16);
        assert_eq!(search_k_window(50), 56);
        assert_eq!(search_k_window(0), 0);
    }

    #[tokio::test]
    async fn edit_superseded_deferral_preserves_eight_hit_prefix_across_k_values() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::sqlite(
            directory.path().join("deferred-prefix.db"),
            std::sync::Arc::new(FakeEmbedder),
        )
        .await
        .unwrap();
        store.ensure_schema().await.unwrap();
        let mut superseded_candidate = segment("h", "s", "superseded", 0);
        superseded_candidate.id = uuid::Uuid::from_u128(1);
        store
            .upsert_segments(&[superseded_candidate])
            .await
            .unwrap();
        let db = rusqlite::Connection::open(directory.path().join("deferred-prefix.db")).unwrap();
        db.execute(
            "UPDATE segments SET edit_superseded=1 WHERE id=?1",
            [uuid::Uuid::from_u128(1).to_string()],
        )
        .unwrap();
        drop(db);
        let hits = (0..56)
            .map(|index| {
                let mut candidate = segment("h", "s", &format!("source-{index}"), 0);
                candidate.id = uuid::Uuid::from_u128(index + 1);
                memento_core::protocol::SearchHit {
                    id: candidate.id,
                    harness: candidate.harness,
                    session: candidate.session,
                    kind: candidate.kind,
                    text: candidate.text,
                    ts: candidate.ts,
                    score: 1.0 - index as f32 / 100.0,
                    path: candidate.path,
                    key: None,
                    superseded: false,
                    explain: None,
                }
            })
            .collect::<Vec<_>>();
        let old_k8 = hits[..8]
            .iter()
            .skip(1)
            .chain(std::iter::once(&hits[0]))
            .map(|hit| hit.id)
            .collect::<Vec<_>>();
        let output_k8 = defer_edit_superseded(&store, hits[..8].to_vec())
            .await
            .unwrap();
        let output_k50 = defer_edit_superseded(&store, hits.clone()).await.unwrap();
        assert_eq!(
            output_k8.iter().map(|hit| hit.id).collect::<Vec<_>>(),
            old_k8
        );
        assert_eq!(
            output_k8.iter().map(|hit| hit.id).collect::<Vec<_>>(),
            output_k50[..8].iter().map(|hit| hit.id).collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn hidden_sessions_are_filtered_before_project_global_and_lineage_limits() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::sqlite(
            directory.path().join("hidden-search.db"),
            std::sync::Arc::new(FakeEmbedder),
        )
        .await
        .unwrap();
        store.ensure_schema().await.unwrap();
        let now = chrono::Utc::now();
        let mut segments = Vec::new();
        for index in 0..51 {
            let harness = if index % 2 == 0 { "opencode" } else { "codex" };
            let session = format!("hidden-{index}");
            store
                .upsert_session(memento_core::protocol::SessionRecord {
                    harness: harness.into(),
                    project: "p".into(),
                    session: session.clone(),
                    parent: None,
                    parent_harness: None,
                    parent_cutoff: None,
                    retention: Default::default(),
                    title: None,
                    created: None,
                    last_active_at: None,
                    deleted_at: Some(now),
                    deleted_reason: None,
                    collected_at: None,
                })
                .await
                .unwrap();
            let mut candidate = segment(harness, &session, "hidden-source", 0);
            candidate.id = uuid::Uuid::from_u128(index + 1);
            candidate.text = "distinctive retrieval target".into();
            segments.push(candidate);
        }
        let mut visible = segment("visible-harness", "hidden-0", "visible-source", 0);
        visible.id = uuid::Uuid::from_u128(u128::MAX);
        visible.text = "distinctive retrieval target".into();
        let visible_id = visible.id;
        segments.push(visible);

        let retained = memento_core::lineage::SessionKey {
            harness: "opencode".into(),
            session: "retained-parent".into(),
        };
        store
            .upsert_session(memento_core::protocol::SessionRecord {
                harness: retained.harness.clone(),
                project: "p".into(),
                session: retained.session.clone(),
                parent: None,
                parent_harness: None,
                parent_cutoff: None,
                retention: Default::default(),
                title: None,
                created: None,
                last_active_at: None,
                deleted_at: Some(now),
                deleted_reason: None,
                collected_at: None,
            })
            .await
            .unwrap();
        let mut ancestor_segment =
            segment(&retained.harness, &retained.session, "lineage-source", 0);
        ancestor_segment.id = uuid::Uuid::from_u128(u128::MAX - 1);
        ancestor_segment.text = "lineage-only retrieval marker".into();
        let ancestor_id = ancestor_segment.id;
        segments.push(ancestor_segment);
        store.upsert_segments(&segments).await.unwrap();

        for scope in [Scope::Project, Scope::Global] {
            let request = SearchRequest {
                harness: "opencode".into(),
                project: "p".into(),
                session: "requester".into(),
                query: "distinctive retrieval target".into(),
                scope,
                k: 8,
                kinds: None,
                exclude_sources: Vec::new(),
                explain: true,
            };
            let hits = search_hits(&store, &RerankConfig::default(), &request, None)
                .await
                .unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].id, visible_id);
            assert_eq!(hits[0].explain.as_ref().unwrap().fused_score, 1.0);
        }

        let request = SearchRequest {
            harness: "opencode".into(),
            project: "p".into(),
            session: "child".into(),
            query: "lineage-only retrieval marker".into(),
            scope: Scope::Lineage,
            k: 8,
            kinds: None,
            exclude_sources: Vec::new(),
            explain: false,
        };
        let hits = search_hits(
            &store,
            &RerankConfig::default(),
            &request,
            Some(vec![Ancestor {
                key: retained,
                cutoff: None,
            }]),
        )
        .await
        .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, ancestor_id);
    }
}
