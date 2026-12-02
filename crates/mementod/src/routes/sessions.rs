use super::digest::render_session_digest;
use super::*;

pub(super) async fn put_session(
    State(state): State<RouterState>,
    body: Result<Json<SessionUpdate>, JsonRejection>,
) -> ApiResult<SessionRecord> {
    let update = json_body(body)?;
    required(&update.harness)?;
    required(&update.project)?;
    required(&update.session)?;
    if let Some(parent) = &update.parent {
        required(parent)?;
    }
    if let Some(parent_harness) = &update.parent_harness {
        required(parent_harness)?;
    }
    let _guard = state.registry_lock.lock().await;
    let record = merge_session(&state, update).await?;
    Ok(Json(record))
}

pub(super) fn session_key(record: &SessionRecord) -> SessionKey {
    SessionKey {
        harness: record.harness.clone(),
        session: record.session.clone(),
    }
}

pub(super) fn refresh_activity(record: &mut SessionRecord, now: DateTime<Utc>) -> bool {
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
    state: &RouterState,
    harness: &str,
    project: &str,
    session: &str,
) -> anyhow::Result<()> {
    let _guard = state.registry_lock.lock().await;
    if let Some(mut record) = state.app.store.get_session(harness, session).await?
        && record.project == project
        && refresh_activity(&mut record, Utc::now())
    {
        state.app.store.upsert_session(record).await?;
    }
    Ok(())
}

pub async fn read_activity(state: &RouterState, harness: &str, project: &str, session: &str) {
    if let Err(error) = record_activity(state, harness, project, session).await {
        tracing::warn!(?error, "recording read activity failed");
    }
}

pub async fn backfill_activity(store: &Store, now: DateTime<Utc>) -> anyhow::Result<usize> {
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

pub(super) fn stale_sessions(
    records: &[SessionRecord],
    slots: &[ContinuationRecord],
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
        .collect::<BTreeSet<_>>();
    let mut stale = records
        .iter()
        .filter(|record| record.deleted_at.is_none() && record.retention != Retention::Keep)
        .filter(|record| {
            lineage::descendants(&session_key(record), &links)
                .iter()
                .all(|key| !active.contains(key))
        })
        .map(|record| session_key(record))
        .collect::<Vec<_>>();
    stale.sort();
    stale
}

pub(super) async fn maintenance_sweep(
    State(state): State<RouterState>,
    body: Result<Json<SweepRequest>, JsonRejection>,
) -> ApiResult<SweepResponse> {
    let request = json_body(body)?;
    if let Some(project) = &request.project {
        required(project)?;
    }
    Ok(Json(
        sweep_projects(
            &state,
            request.project.as_deref(),
            request.dry_run,
            Utc::now(),
        )
        .await?,
    ))
}

pub(super) async fn sweep_projects(
    state: &RouterState,
    project: Option<&str>,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<SweepResponse, ApiError> {
    let mut response = SweepResponse {
        stale: Vec::new(),
        removed: Vec::new(),
    };
    if state.app.config.stale_secs == 0 {
        return Ok(response);
    }
    let _operation = state.operation_lock.write().await;
    let _guard = state.registry_lock.lock().await;
    let records = state
        .app
        .store
        .list_sessions_filtered(ScopeFilter {
            project: project.map(str::to_owned),
            ..Default::default()
        })
        .await;
    let records = store_result(state, records).await?;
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
        let slots = state.app.store.list_continuations(&project).await;
        let slots = store_result(state, slots)
            .await?
            .into_iter()
            .map(|(_, slot)| slot)
            .collect::<Vec<_>>();
        let stale = stale_sessions(&project_records, &slots, now, state.app.config.stale_secs);
        if !dry_run {
            for mut record in project_records {
                if stale.contains(&session_key(&record)) {
                    record.deleted_at = Some(now);
                    record.deleted_reason = Some("stale".into());
                    let result = state.app.store.upsert_session(record).await;
                    store_result(state, result).await?;
                }
            }
            response
                .removed
                .extend(collect_project(state, &project).await?);
        }
        response.stale.extend(stale);
    }
    Ok(response)
}

pub(super) fn collectible(
    record: &SessionRecord,
    records: &[SessionRecord],
    continuations: &[ContinuationRecord],
    now: chrono::DateTime<Utc>,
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
                && now.signed_duration_since(slot.created) < chrono::Duration::hours(24)
        })
}

pub(super) async fn collect_project(
    state: &RouterState,
    project: &str,
) -> Result<Vec<SessionKey>, ApiError> {
    let records = state
        .app
        .store
        .list_sessions_filtered(ScopeFilter {
            project: Some(project.to_owned()),
            ..Default::default()
        })
        .await;
    let mut records = store_result(state, records).await?;
    let slots = state.app.store.list_continuations(project).await;
    let mut slots = store_result(state, slots).await?;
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
        let result = state
            .app
            .store
            .delete_segments(&ScopeFilter {
                project: Some(project.to_owned()),
                sessions: Some(vec![key.clone()]),
                ..Default::default()
            })
            .await;
        store_result(state, result).await?;
        let mut remaining = Vec::new();
        for (id, slot) in slots {
            if (slot.parent_harness == key.harness && slot.parent_session == key.session)
                || slot.claimed_by.as_ref() == Some(&key)
            {
                let result = state.app.store.delete_continuation(id).await;
                store_result(state, result).await?;
            } else {
                remaining.push((id, slot));
            }
        }
        slots = remaining;
        records[index].collected_at = Some(now);
        let result = state.app.store.upsert_session(records[index].clone()).await;
        store_result(state, result).await?;
        removed.push(key);
    }
    let expired = records
        .into_iter()
        .filter(|record| {
            record.collected_at.is_some_and(|collected| {
                now.signed_duration_since(collected) > chrono::Duration::days(7)
            })
        })
        .map(|record| session_key(&record))
        .collect::<Vec<_>>();
    if !expired.is_empty() {
        let result = state
            .app
            .store
            .delete_sessions(&ScopeFilter {
                project: Some(project.to_owned()),
                sessions: Some(expired),
                ..Default::default()
            })
            .await;
        store_result(state, result).await?;
    }
    Ok(removed)
}

pub(super) async fn release_session(
    State(state): State<RouterState>,
    body: Result<Json<ReleaseRequest>, JsonRejection>,
) -> ApiResult<ReleaseResponse> {
    let request = json_body(body)?;
    required(&request.harness)?;
    required(&request.project)?;
    required(&request.session)?;
    let _operation = state.operation_lock.write().await;
    let _guard = state.registry_lock.lock().await;
    let record = state
        .app
        .store
        .get_session(&request.harness, &request.session)
        .await;
    let Some(mut record) = store_result(&state, record).await? else {
        return Ok(Json(ReleaseResponse {
            released: false,
            removed: Vec::new(),
        }));
    };
    if record.project != request.project {
        return Ok(Json(ReleaseResponse {
            released: false,
            removed: Vec::new(),
        }));
    }
    if record.deleted_at.is_none() {
        record.deleted_at = Some(Utc::now());
        record.deleted_reason = Some(request.reason.unwrap_or_else(|| "deleted".into()));
        let result = state.app.store.upsert_session(record).await;
        store_result(&state, result).await?;
    }
    let removed = collect_project(&state, &request.project).await?;
    Ok(Json(ReleaseResponse {
        released: true,
        removed,
    }))
}

async fn merge_session(
    state: &RouterState,
    update: SessionUpdate,
) -> Result<SessionRecord, ApiError> {
    let existing = state
        .app
        .store
        .get_session(&update.harness, &update.session)
        .await;
    let existing = store_result(state, existing).await?;
    if existing
        .as_ref()
        .is_some_and(|record| record.deleted_at.is_some())
        && let Some(existing) = existing
    {
        return Ok(existing);
    }
    if existing
        .as_ref()
        .is_some_and(|record| record.project != update.project)
    {
        return Err(ApiError::cross_project());
    }
    let links = state.app.store.session_links().await;
    let links = store_result(state, links)
        .await?
        .into_iter()
        .collect::<BTreeMap<_, _>>();
    let original = existing.clone();
    let mut record = existing.unwrap_or_else(|| SessionRecord {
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
    });
    record.project = update.project;
    let apply_parent = !update.parent_if_unset
        || record.parent.is_none()
        || update.parent.as_ref().is_some_and(|parent| {
            record.parent.as_ref() == Some(parent)
                && record.parent_harness.as_deref().unwrap_or(&record.harness)
                    == update.parent_harness.as_deref().unwrap_or(&record.harness)
        });
    if apply_parent && let Some(parent) = update.parent {
        record.parent = Some(parent);
        if !update.parent_if_unset || update.parent_cutoff.is_some() {
            record.parent_cutoff = update.parent_cutoff;
        }
        record.parent_harness = Some(
            update
                .parent_harness
                .unwrap_or_else(|| record.harness.clone()),
        );
    } else if apply_parent
        && !update.parent_if_unset
        && let Some(parent_harness) = update.parent_harness
    {
        if record.parent_harness.as_deref().unwrap_or(&record.harness) != parent_harness {
            record.parent_cutoff = None;
        }
        record.parent_harness = Some(parent_harness);
        if update.parent_cutoff.is_some() {
            record.parent_cutoff = update.parent_cutoff;
        }
    } else if apply_parent && !update.parent_if_unset && update.parent_cutoff.is_some() {
        record.parent_cutoff = update.parent_cutoff;
    }
    if record.parent.is_none() {
        record.parent_cutoff = None;
    }
    if let Some(parent) = &record.parent {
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
        let parent_record = state
            .app
            .store
            .get_session(&parent.harness, &parent.session)
            .await;
        let parent_record = store_result(state, parent_record).await?;
        if update.require_parent
            && parent_record
                .as_ref()
                .is_none_or(|parent| parent.deleted_at.is_some())
        {
            return Err(ApiError {
                status: StatusCode::CONFLICT,
                code: "parent_unavailable",
                message: "parent session is missing or deleted",
            });
        }
        if parent_record.is_some_and(|parent| parent.project != record.project) {
            return Err(ApiError::cross_project());
        }
        validate_link(&child, &parent, &links)?;
    } else if update.require_parent {
        return Err(ApiError {
            status: StatusCode::CONFLICT,
            code: "parent_unavailable",
            message: "parent session is missing or deleted",
        });
    }
    if let Some(retention) = update.retention {
        record.retention = retention;
    }
    if let Some(title) = update.title {
        record.title = Some(title);
    }
    refresh_activity(&mut record, Utc::now());
    if original.as_ref() != Some(&record) {
        let result = state.app.store.upsert_session(record.clone()).await;
        store_result(state, result).await?;
    }
    Ok(record)
}

pub(super) async fn put_continuation(
    State(state): State<RouterState>,
    body: Result<Json<ContinuationRequest>, JsonRejection>,
) -> ApiResult<ContinuationRecord> {
    let request = json_body(body)?;
    required(&request.project)?;
    required(&request.parent_harness)?;
    required(&request.parent_session)?;
    if let Some(target) = &request.target_harness {
        required(target)?;
    }
    let _guard = state.registry_lock.lock().await;
    let parent = state
        .app
        .store
        .get_session(&request.parent_harness, &request.parent_session)
        .await;
    let Some(parent) = store_result(&state, parent).await? else {
        return Err(ApiError {
            status: StatusCode::NOT_FOUND,
            code: "not_found",
            message: "parent session not found",
        });
    };
    if parent.project != request.project {
        return Err(ApiError::cross_project());
    }
    if parent.deleted_at.is_some() {
        return Err(ApiError {
            status: StatusCode::CONFLICT,
            code: "parent_deleted",
            message: "parent session is deleted",
        });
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
    let result = state.app.store.upsert_continuation(record.clone()).await;
    store_result(&state, result).await?;
    Ok(Json(record))
}

pub(super) async fn claim_continuation(
    State(state): State<RouterState>,
    body: Result<Json<ClaimRequest>, JsonRejection>,
) -> ApiResult<ClaimResponse> {
    let request = json_body(body)?;
    required(&request.project)?;
    required(&request.harness)?;
    required(&request.session)?;
    let _operation = state.operation_lock.read().await;
    let _guard = state.registry_lock.lock().await;
    let caller = SessionKey {
        harness: request.harness.clone(),
        session: request.session.clone(),
    };
    let records = state.app.store.list_continuations(&request.project).await;
    let mut records = store_result(&state, records).await?;
    records.retain(|(_, pending)| {
        pending.target_harness.is_none()
            || pending.target_harness.as_deref() == Some(&request.harness)
    });
    records.sort_by_key(|(_, pending)| {
        (
            pending.claimed_by.as_ref() != Some(&caller),
            pending.target_harness.is_none(),
        )
    });
    let mut selected = None;
    for (id, pending) in records {
        if Utc::now().signed_duration_since(pending.claimed_at.unwrap_or(pending.created))
            >= chrono::Duration::hours(24)
        {
            let result = state.app.store.delete_continuation(id).await;
            store_result(&state, result).await?;
            continue;
        }
        if pending
            .claimed_by
            .as_ref()
            .is_some_and(|claimed| claimed != &caller)
        {
            continue;
        }
        selected = Some((id, pending));
        break;
    }
    let Some((id, mut pending)) = selected else {
        return Ok(Json(unclaimed()));
    };
    let parent = state
        .app
        .store
        .get_session(&pending.parent_harness, &pending.parent_session)
        .await;
    if store_result(&state, parent)
        .await?
        .is_some_and(|parent| parent.project != request.project)
    {
        return Err(ApiError::cross_project());
    }
    let links = state.app.store.session_links().await;
    let links = store_result(&state, links).await?.into_iter().collect();
    validate_link(
        &caller,
        &SessionKey {
            harness: pending.parent_harness.clone(),
            session: pending.parent_session.clone(),
        },
        &links,
    )?;
    if pending.claimed_by.is_none() {
        pending.claimed_by = Some(caller);
        pending.claimed_at = Some(Utc::now());
        let result = state
            .app
            .store
            .write_continuation(id, pending.clone())
            .await;
        store_result(&state, result).await?;
    }
    let record = merge_session(
        &state,
        SessionUpdate {
            harness: request.harness,
            project: request.project.clone(),
            session: request.session,
            parent: Some(pending.parent_session.clone()),
            parent_harness: Some(pending.parent_harness.clone()),
            parent_cutoff: None,
            retention: None,
            title: None,
            require_parent: false,
            parent_if_unset: false,
        },
    )
    .await?;
    drop(_guard);
    let digest = render_session_digest(
        &state,
        &record.harness,
        &record.project,
        &record.session,
        None,
        DigestProfile::Default,
    )
    .await?;
    Ok(Json(ClaimResponse {
        claimed: true,
        parent_harness: Some(pending.parent_harness),
        parent: Some(pending.parent_session),
        digest: Some(digest.text),
    }))
}

fn unclaimed() -> ClaimResponse {
    ClaimResponse {
        claimed: false,
        parent_harness: None,
        parent: None,
        digest: None,
    }
}

#[derive(Deserialize)]
pub(super) struct SessionQuery {
    harness: Option<String>,
    project: Option<String>,
    #[serde(default)]
    include_deleted: bool,
}

#[derive(Serialize)]
pub(super) struct SessionsResponse {
    sessions: Vec<SessionRecord>,
}

pub(super) async fn list_sessions(
    State(state): State<RouterState>,
    query: Result<Query<SessionQuery>, QueryRejection>,
) -> ApiResult<SessionsResponse> {
    let query = query_params(query)?;
    if let Some(harness) = &query.harness {
        required(harness)?;
    }
    let sessions = state
        .app
        .store
        .list_sessions_filtered(ScopeFilter {
            harness: query.harness,
            project: query.project,
            ..Default::default()
        })
        .await;
    let mut sessions = store_result(&state, sessions).await?;
    if !query.include_deleted {
        sessions.retain(|record| record.deleted_at.is_none());
    }
    sessions.sort_by(|left, right| {
        left.created
            .cmp(&right.created)
            .then_with(|| left.session.cmp(&right.session))
    });
    Ok(Json(SessionsResponse { sessions }))
}

async fn ancestors(
    state: &RouterState,
    harness: &str,
    session: &str,
) -> Result<Vec<SessionKey>, ApiError> {
    Ok(ancestors_with_cutoffs(state, harness, session)
        .await?
        .into_iter()
        .map(|ancestor| ancestor.key)
        .collect())
}

pub(super) async fn ancestors_with_cutoffs(
    state: &RouterState,
    harness: &str,
    session: &str,
) -> Result<Vec<Ancestor>, ApiError> {
    let records = state
        .app
        .store
        .list_sessions_filtered(ScopeFilter::default())
        .await;
    let links = store_result(state, records)
        .await?
        .into_iter()
        .filter_map(|record| {
            let key = session_key(&record);
            record.parent.map(|session| {
                (
                    key,
                    (
                        SessionKey {
                            harness: record.parent_harness.unwrap_or(record.harness),
                            session,
                        },
                        record.parent_cutoff,
                    ),
                )
            })
        })
        .collect::<BTreeMap<_, _>>();
    lineage::ancestors_with_cutoffs(
        &SessionKey {
            harness: harness.into(),
            session: session.into(),
        },
        |session| links.get(session).cloned(),
    )
    .map_err(ApiError::internal)
}

#[derive(Serialize)]
pub(super) struct LineageResponse {
    lineage: Vec<SessionKey>,
}

pub(super) async fn session_lineage(
    State(state): State<RouterState>,
    path: Result<Path<(String, String)>, PathRejection>,
) -> ApiResult<LineageResponse> {
    let Path((harness, session)) = path.map_err(|_| ApiError::invalid("invalid path"))?;
    required(&harness)?;
    required(&session)?;
    Ok(Json(LineageResponse {
        lineage: ancestors(&state, &harness, &session).await?,
    }))
}
