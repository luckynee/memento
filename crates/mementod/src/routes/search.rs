use super::sessions::{ancestors_with_cutoffs, read_activity};
use super::*;

pub(super) async fn search(
    State(state): State<RouterState>,
    body: Result<Json<SearchRequest>, JsonRejection>,
) -> ApiResult<SearchResponse> {
    let request = json_body(body)?;
    required(&request.project)?;
    required(&request.query)?;
    if matches!(request.scope, Scope::Session | Scope::Lineage) {
        required(&request.harness)?;
        required(&request.session)?;
    }
    if request.k > MAX_SEARCH_LIMIT {
        return Err(ApiError::invalid("k must not exceed 50"));
    }
    let _operation = state.operation_lock.read().await;
    if !request.harness.trim().is_empty() && !request.session.trim().is_empty() {
        read_activity(&state, &request.harness, &request.project, &request.session).await;
    }
    if request.kinds.as_ref().is_some_and(Vec::is_empty) {
        return Ok(Json(SearchResponse { hits: Vec::new() }));
    }
    let hits = search_hits(&state, &request).await?;
    Ok(Json(SearchResponse { hits }))
}

async fn search_hits(
    state: &RouterState,
    request: &SearchRequest,
) -> Result<Vec<memento_core::protocol::SearchHit>, ApiError> {
    let mut lineage = match request.scope {
        Scope::Session => Some(vec![Ancestor {
            key: SessionKey {
                harness: request.harness.clone(),
                session: request.session.clone(),
            },
            cutoff: None,
        }]),
        Scope::Lineage => {
            Some(ancestors_with_cutoffs(state, &request.harness, &request.session).await?)
        }
        Scope::Project | Scope::Global => None,
    };
    let records = state
        .app
        .store
        .list_sessions_filtered(ScopeFilter {
            project: (request.scope != Scope::Global).then_some(request.project.clone()),
            ..Default::default()
        })
        .await;
    let records = store_result(state, records).await?;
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
        .collect::<std::collections::HashSet<_>>();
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
    let candidates = state
        .app
        .store
        .hybrid_candidates(&request.query, &filter, 100)
        .await;
    let candidates: Vec<Candidate> = store_result(state, candidates)
        .await?
        .into_iter()
        .filter(|(segment, _)| {
            !hidden.contains(&SessionKey {
                harness: segment.harness.clone(),
                session: segment.session.clone(),
            })
        })
        .map(|(segment, fused_score)| Candidate {
            segment,
            fused_score,
        })
        .collect();
    let keyed = latest_keyed_segments(state, &candidates, &hidden).await?;
    let latest: LatestKeys = keyed
        .iter()
        .map(|(key, segment)| (key.clone(), KeyLatest::from_segment(segment)))
        .collect();
    let hits = rerank_with_currents(
        &request.query,
        candidates,
        &state.app.rerank,
        request.k,
        &latest,
        &keyed,
    );
    Ok(hits)
}

async fn latest_keyed_segments(
    state: &RouterState,
    candidates: &[Candidate],
    hidden: &std::collections::HashSet<SessionKey>,
) -> Result<HashMap<(String, String), Segment>, ApiError> {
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
        let keys: Vec<String> = keys.into_iter().collect();
        let result = state.app.store.keyed_segments(project, Some(&keys)).await;
        let mut segments = store_result(state, result).await?;
        segments.retain(|segment| {
            !hidden.contains(&SessionKey {
                harness: segment.harness.clone(),
                session: segment.session.clone(),
            })
        });
        for (key, current) in latest_per_key(&segments) {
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
