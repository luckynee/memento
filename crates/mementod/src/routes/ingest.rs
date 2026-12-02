use super::sessions::{ancestors_with_cutoffs, refresh_activity};
use super::*;

fn validate_ingest_request(request: &mut IngestRequest) -> Result<(), ApiError> {
    required(&request.harness)?;
    required(&request.project)?;
    required(&request.session)?;
    for item in &mut request.items {
        if let Some(raw) = item.key.take() {
            item.key = Some(normalize_key(&raw).map_err(|_| ApiError::invalid_key())?);
        }
    }
    Ok(())
}

async fn prepare_ingest_session(
    state: &RouterState,
    request: &IngestRequest,
) -> Result<Option<SessionRecord>, ApiError> {
    let existing = state
        .app
        .store
        .get_session(&request.harness, &request.session)
        .await;
    let existing = store_result(state, existing).await?;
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
        return Err(ApiError::cross_project());
    }
    if let Some(mut record) = existing {
        if refresh_activity(&mut record, Utc::now()) {
            let result = state.app.store.upsert_session(record.clone()).await;
            store_result(state, result).await?;
        }
        return Ok(Some(record));
    }
    let record = SessionRecord {
        harness: request.harness.clone(),
        project: request.project.clone(),
        session: request.session.clone(),
        parent: None,
        parent_harness: None,
        parent_cutoff: None,
        retention: Retention::default(),
        title: None,
        created: Some(Utc::now()),
        last_active_at: Some(Utc::now()),
        deleted_at: None,
        deleted_reason: None,
        collected_at: None,
    };
    let result = state.app.store.upsert_session(record.clone()).await;
    store_result(state, result).await?;
    Ok(Some(record))
}

pub(super) fn recalled_question_ids(
    segments: &[Segment],
    recalled_at: DateTime<Utc>,
) -> Vec<uuid::Uuid> {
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

async fn persist_ingest_segments(
    state: &RouterState,
    request: &IngestRequest,
    lineage: &[memento_core::lineage::Ancestor],
    segments: &[Segment],
) -> Result<(usize, usize), ApiError> {
    let mut source_roles: HashMap<String, Role> = request
        .items
        .iter()
        .map(|item| (item.source_id.clone(), item.role))
        .collect();
    for segment in segments {
        let base = base_source_id(&segment.source_id);
        if base != segment.source_id
            && let Some(role) = source_roles.get(base).copied()
        {
            source_roles.insert(segment.source_id.clone(), role);
        }
    }
    let result = state
        .app
        .store
        .ingest_segments(
            segments,
            &source_roles,
            lineage,
            state.app.config.duplicate_cosine_threshold,
            state.app.config.duplicate_jaccard_threshold,
        )
        .await;
    let counts = store_result(state, result).await?;
    delete_stale_ingest_chunks(state, request, segments).await?;
    Ok(counts)
}

async fn delete_stale_ingest_chunks(
    state: &RouterState,
    request: &IngestRequest,
    segments: &[Segment],
) -> Result<(), ApiError> {
    let mut source_counts = BTreeMap::new();
    for segment in segments {
        source_counts.insert(&segment.source_id, segment.chunk_index + 1);
    }
    for (source_id, count) in source_counts {
        let result = state
            .app
            .store
            .delete_stale_chunks(&request.harness, &request.session, source_id, count)
            .await;
        store_result(state, result).await?;
    }
    Ok(())
}

async fn mark_recalled_question(
    state: &RouterState,
    request: &IngestRequest,
) -> Result<(), ApiError> {
    let Some(item) = request
        .items
        .iter()
        .find(|item| item.role == Role::Assistant && item.recalled)
    else {
        return Ok(());
    };
    let result = state
        .app
        .store
        .scroll_segments(&ScopeFilter {
            harness: Some(request.harness.clone()),
            project: Some(request.project.clone()),
            session: Some(request.session.clone()),
            kinds: Some(vec![Kind::UserRequest]),
            ..Default::default()
        })
        .await;
    let stored = store_result(state, result).await?;
    let ids = recalled_question_ids(&stored, item.ts);
    let result = state.app.store.mark_recalled(&ids).await;
    store_result(state, result).await
}

pub(super) async fn ingest(
    State(state): State<RouterState>,
    body: Result<Json<IngestWithRecall>, JsonRejection>,
) -> ApiResult<IngestResponse> {
    let mut payload = json_body(body)?;
    let request = &mut payload.request;
    validate_ingest_request(request)?;
    let _operation = state.operation_lock.read().await;
    let key = SessionKey {
        harness: request.harness.clone(),
        session: request.session.clone(),
    };
    let session_lock = {
        let mut locks = state.session_locks.lock().map_err(ApiError::internal)?;
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
            lock
        } else {
            let lock = Arc::new(Mutex::new(()));
            locks.insert(key, Arc::downgrade(&lock));
            lock
        }
    };
    let _session = session_lock.lock().await;
    let _guard = state.registry_lock.lock().await;
    if prepare_ingest_session(&state, request).await?.is_none() {
        return Ok(Json(IngestResponse {
            segments: 0,
            skipped: request.items.len(),
            duplicates: 0,
            keys: Vec::new(),
        }));
    }
    let lineage = ancestors_with_cutoffs(&state, &request.harness, &request.session).await?;
    drop(_guard);
    let request = payload.into_classified_request();
    let outcome = segment_items(&request, &state.app.policy);
    let keyed_notes = keyed_note_infos(&state, &request, &outcome.segments).await?;
    let (segments, duplicates) =
        persist_ingest_segments(&state, &request, &lineage, &outcome.segments).await?;
    mark_recalled_question(&state, &request).await?;
    Ok(Json(IngestResponse {
        segments,
        skipped: outcome.skipped,
        duplicates,
        keys: keyed_notes,
    }))
}

async fn keyed_note_infos(
    state: &RouterState,
    request: &IngestRequest,
    segments: &[Segment],
) -> Result<Vec<KeyedNote>, ApiError> {
    let mut written_keys: Vec<&str> = segments
        .iter()
        .filter_map(|segment| segment.key.as_deref())
        .collect();
    written_keys.sort_unstable();
    written_keys.dedup();
    if written_keys.is_empty() {
        return Ok(Vec::new());
    }
    let result = state.app.store.keyed_segments(&request.project, None).await;
    let project_keyed = store_result(state, result).await?;
    let mut all_keys: Vec<String> = project_keyed
        .iter()
        .filter_map(|segment| segment.key.clone())
        .collect();
    all_keys.sort();
    all_keys.dedup();
    let written_sources: std::collections::HashSet<(&str, &str, &str)> = segments
        .iter()
        .map(|segment| {
            (
                segment.harness.as_str(),
                segment.session.as_str(),
                segment.source_id.as_str(),
            )
        })
        .collect();
    let mut infos = Vec::new();
    for key in written_keys {
        let earlier: Vec<&Segment> = project_keyed
            .iter()
            .filter(|segment| segment.key.as_deref() == Some(key))
            .filter(|segment| {
                !written_sources.contains(&(
                    segment.harness.as_str(),
                    segment.session.as_str(),
                    segment.source_id.as_str(),
                ))
            })
            .collect();
        let replaced = earlier
            .iter()
            .map(|segment| (&segment.harness, &segment.session, &segment.source_id))
            .collect::<std::collections::HashSet<_>>()
            .len();
        let replaced_preview = latest_note_text(&earlier).map(|text| preview(&text, 80));
        let possible_previous = if earlier.is_empty() {
            possible_previous_note(state, key, segments, &project_keyed, &written_sources).await?
        } else {
            None
        };
        infos.push(KeyedNote {
            key: key.to_owned(),
            replaced,
            replaced_preview,
            similar: similar_keys(key, &all_keys),
            possible_previous,
        });
    }
    Ok(infos)
}

async fn possible_previous_note(
    state: &RouterState,
    key: &str,
    written: &[Segment],
    project_keyed: &[Segment],
    written_sources: &std::collections::HashSet<(&str, &str, &str)>,
) -> Result<Option<PossiblePrevious>, ApiError> {
    let Some(new_text) = written
        .iter()
        .filter(|segment| segment.key.as_deref() == Some(key))
        .min_by_key(|segment| segment.chunk_index)
        .map(|segment| segment.text.clone())
    else {
        return Ok(None);
    };
    let mut by_key: BTreeMap<&str, Vec<&Segment>> = BTreeMap::new();
    for segment in project_keyed {
        let Some(existing_key) = segment.key.as_deref() else {
            continue;
        };
        let is_written = written_sources.contains(&(
            segment.harness.as_str(),
            segment.session.as_str(),
            segment.source_id.as_str(),
        ));
        if existing_key != key && !is_written {
            by_key.entry(existing_key).or_default().push(segment);
        }
    }
    let candidates: Vec<(&str, String)> = by_key
        .into_iter()
        .filter_map(|(existing_key, group)| {
            latest_note_text(&group).map(|text| (existing_key, text))
        })
        .collect();
    if candidates.is_empty() {
        return Ok(None);
    }
    let mut texts = vec![new_text];
    texts.extend(candidates.iter().map(|(_, text)| text.clone()));
    let result = state.app.store.embed_documents(texts).await;
    let vectors = store_result(state, result).await?;
    let Some((new_vector, candidate_vectors)) = vectors.split_first() else {
        return Ok(None);
    };
    let mut best: Option<(f32, &str, &str)> = None;
    for ((candidate_key, text), vector) in candidates.iter().zip(candidate_vectors) {
        let score = cosine_similarity(new_vector, vector);
        if score < POSSIBLE_PREVIOUS_THRESHOLD {
            continue;
        }
        if best.is_none_or(|(best_score, _, _)| score > best_score) {
            best = Some((score, candidate_key, text));
        }
    }
    Ok(best.map(|(_, candidate_key, text)| PossiblePrevious {
        key: candidate_key.to_owned(),
        preview: preview(text, 80),
    }))
}

fn latest_note_text(segments: &[&Segment]) -> Option<String> {
    let latest = latest_per_key(segments.iter().copied())
        .into_values()
        .next()?;
    segments
        .iter()
        .filter(|segment| latest.is_same_note(segment))
        .min_by_key(|segment| segment.chunk_index)
        .map(|segment| segment.text.clone())
}
