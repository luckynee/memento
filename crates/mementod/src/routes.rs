use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    net::SocketAddr,
    sync::{Arc, Weak},
};

use axum::{
    Json, Router,
    extract::{
        ConnectInfo, DefaultBodyLimit, Path, Query, Request, State,
        rejection::{JsonRejection, PathRejection, QueryRejection},
    },
    http::{Method, StatusCode, header::AUTHORIZATION},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use chrono::{DateTime, Duration, Utc};
use memento_core::{
    digest::{DigestInput, DigestProfile, render_digest_with_profile},
    key::{
        KeyLatest, POSSIBLE_PREVIOUS_THRESHOLD, cosine_similarity, latest_per_key, normalize_key,
        preview, similar_keys,
    },
    lineage::{self, Ancestor, SessionKey, SessionLink},
    protocol::{
        ClaimRequest, ClaimResponse, ContinuationRecord, ContinuationRequest, DigestResponse,
        ErrorBody, ErrorDetail, ForgetRequest, ForgetResponse, ForgetScope, IngestRequest,
        IngestResponse, KeyedNote, Kind, PossiblePrevious, ReleaseRequest, ReleaseResponse,
        Retention, Role, Scope, SearchRequest, SearchResponse, SessionRecord, SweepRequest,
        SweepResponse,
    },
    rerank::{Candidate, LatestKeys, RerankConfig, rerank_with_currents},
    segment::{Segment, SegmentPolicy, base_source_id, segment_items},
};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock, oneshot};

use crate::{
    config::Config,
    store::{ScopeFilter, Store},
};

#[derive(Clone)]
pub struct AppState {
    pub store: Arc<Store>,
    pub config: Config,
    pub policy: SegmentPolicy,
    pub rerank: RerankConfig,
}

#[derive(Clone)]
pub struct RouterState {
    app: AppState,
    registry_lock: Arc<Mutex<()>>,
    operation_lock: Arc<RwLock<()>>,
    session_locks: Arc<std::sync::Mutex<HashMap<SessionKey, Weak<Mutex<()>>>>>,
    shutdown: Arc<tokio::sync::Notify>,
}

impl RouterState {
    pub fn new(app: AppState) -> Self {
        Self {
            app,
            registry_lock: Arc::new(Mutex::new(())),
            operation_lock: Arc::new(RwLock::new(())),
            session_locks: Arc::new(std::sync::Mutex::new(HashMap::new())),
            shutdown: Arc::new(tokio::sync::Notify::new()),
        }
    }

    pub async fn shutdown_requested(&self) {
        self.shutdown.notified().await;
    }
}

fn validate_link(
    child: &SessionKey,
    parent: &SessionKey,
    links: &BTreeMap<SessionKey, Option<SessionKey>>,
) -> Result<(), ApiError> {
    if lineage::would_create_cycle(child, parent, |session| {
        links.get(session).cloned().flatten()
    }) {
        return Err(ApiError::cycle());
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
                lineage::LineageError::TooDeep { .. } => ApiError::too_deep(),
                lineage::LineageError::Cycle { .. } => ApiError::cycle(),
            });
        }
    }
    Ok(())
}

pub fn router(state: AppState) -> Router {
    router_with_state(RouterState::new(state))
}

pub async fn run_stale_sweep(state: RouterState, mut shutdown: oneshot::Receiver<()>) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(
        state.app.config.stale_sweep_secs.max(1),
    ));
    interval.tick().await;
    tokio::select! {
        _ = &mut shutdown => return,
        _ = tokio::time::sleep(std::time::Duration::from_secs(1)) => {}
    }
    loop {
        if let Err(error) = sweep_projects(&state, None, false, Utc::now()).await {
            tracing::error!(
                code = error.code,
                message = error.message,
                "background stale sweep failed"
            );
        }
        tokio::select! {
            biased;
            _ = &mut shutdown => return,
            _ = interval.tick() => {}
        }
    }
}

pub fn router_with_state(state: RouterState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/admin/shutdown", post(admin_shutdown))
        .route("/v1/sessions", get(list_sessions).put(put_session))
        .route("/v1/sessions/release", post(release_session))
        .route("/v1/maintenance/sweep", post(maintenance_sweep))
        .route("/v1/continuations", axum::routing::put(put_continuation))
        .route("/v1/continuations/claim", post(claim_continuation))
        .route(
            "/v1/sessions/{harness}/{session}/lineage",
            get(session_lineage),
        )
        .route(
            "/v1/ingest",
            post(ingest).layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .route("/v1/search", post(search))
        .route("/v1/digest", get(digest))
        .route("/v1/forget", post(forget))
        .route("/v1/stats", get(stats))
        .fallback(not_found)
        .layer(middleware::from_fn_with_state(state.clone(), authorize))
        .with_state(state)
}

struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: &'static str,
}

impl ApiError {
    fn invalid(message: &'static str) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_request",
            message,
        }
    }

    fn invalid_key() -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_key",
            message: "key must be 1 to 64 characters of a-z, 0-9, '.' and '-' after normalization (whitespace, '_', '/' and ':' become '.')",
        }
    }

    fn cycle() -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "cycle",
            message: "session link would create a cycle",
        }
    }

    fn cross_project() -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "cross_project",
            message: "parent and child projects differ",
        }
    }

    fn too_deep() -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "too_deep",
            message: "session lineage exceeds depth limit",
        }
    }

    fn internal(error: impl std::fmt::Debug) -> Self {
        tracing::error!(error = ?error, "internal request failure");
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "internal",
            message: "internal server error",
        }
    }

    async fn store(store: &Store, error: anyhow::Error) -> Self {
        tracing::error!(error = ?error, "store request failure");
        let store_available =
            tokio::time::timeout(std::time::Duration::from_secs(2), store.health())
                .await
                .is_ok_and(|result| result.is_ok());
        if !store_available {
            Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: if matches!(store, Store::Qdrant(_)) {
                    "qdrant_unavailable"
                } else {
                    "store_unavailable"
                },
                message: if matches!(store, Store::Qdrant(_)) {
                    "Qdrant request failed"
                } else {
                    "SQLite request failed"
                },
            }
        } else {
            Self {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                code: "internal",
                message: "internal server error",
            }
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(ErrorBody {
                error: ErrorDetail {
                    code: self.code.into(),
                    message: self.message.into(),
                },
            }),
        )
            .into_response()
    }
}

type ApiResult<T> = Result<Json<T>, ApiError>;

async fn store_result<T>(state: &RouterState, result: anyhow::Result<T>) -> Result<T, ApiError> {
    match result {
        Ok(value) => Ok(value),
        Err(error) => Err(ApiError::store(&state.app.store, error).await),
    }
}

fn json_body<T>(body: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    body.map(|Json(value)| value)
        .map_err(|_| ApiError::invalid("invalid JSON request"))
}

fn query_params<T>(query: Result<Query<T>, QueryRejection>) -> Result<T, ApiError> {
    query
        .map(|Query(value)| value)
        .map_err(|_| ApiError::invalid("invalid query parameters"))
}

fn required(value: &str) -> Result<(), ApiError> {
    if value.trim().is_empty() {
        Err(ApiError::invalid("required field must not be empty"))
    } else {
        Ok(())
    }
}

fn authorized(expected: Option<&str>, header: Option<&str>) -> bool {
    let Some(expected) = expected else {
        return true;
    };
    let Some(actual) = header.and_then(|value| value.strip_prefix("Bearer ")) else {
        return false;
    };
    let expected = expected.as_bytes();
    let actual = actual.as_bytes();
    let mut difference = expected.len() ^ actual.len();
    for index in 0..expected.len().max(actual.len()) {
        difference |= usize::from(
            expected.get(index).copied().unwrap_or_default()
                ^ actual.get(index).copied().unwrap_or_default(),
        );
    }
    difference == 0
}

async fn authorize(State(state): State<RouterState>, request: Request, next: Next) -> Response {
    if request.method() == Method::GET && request.uri().path() == "/health" {
        return next.run(request).await;
    }
    let header = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok());
    if authorized(state.app.config.token.as_deref(), header) {
        next.run(request).await
    } else {
        ApiError {
            status: StatusCode::UNAUTHORIZED,
            code: "unauthorized",
            message: "authentication required",
        }
        .into_response()
    }
}

async fn not_found() -> ApiError {
    ApiError {
        status: StatusCode::NOT_FOUND,
        code: "not_found",
        message: "route not found",
    }
}

async fn admin_shutdown(
    State(state): State<RouterState>,
    peer: Option<axum::Extension<ConnectInfo<SocketAddr>>>,
) -> StatusCode {
    if !shutdown_peer_allowed(peer.map(|axum::Extension(ConnectInfo(address))| address)) {
        return StatusCode::FORBIDDEN;
    }
    state.shutdown.notify_one();
    StatusCode::ACCEPTED
}

fn shutdown_peer_allowed(peer: Option<SocketAddr>) -> bool {
    peer.is_some_and(|address| address.ip().is_loopback())
}

#[derive(Serialize)]
struct DaemonHealth {
    ok: bool,
    qdrant: bool,
    version: Option<String>,
    embedding_model: String,
    reembed_pending: Option<u64>,
}

async fn health(State(state): State<RouterState>) -> Json<DaemonHealth> {
    Json(DaemonHealth {
        ok: true,
        qdrant: state.app.store.health().await.is_ok(),
        version: Some(env!("CARGO_PKG_VERSION").to_string()),
        embedding_model: state.app.store.model_id().to_owned(),
        reembed_pending: state.app.store.reembed_pending().await.ok(),
    })
}

#[derive(Deserialize)]
struct SessionUpdate {
    harness: String,
    project: String,
    session: String,
    parent: Option<String>,
    parent_harness: Option<String>,
    parent_cutoff: Option<DateTime<Utc>>,
    retention: Option<Retention>,
    title: Option<String>,
    #[serde(default)]
    require_parent: bool,
    #[serde(default)]
    parent_if_unset: bool,
}

async fn put_session(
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

fn session_key(record: &SessionRecord) -> SessionKey {
    SessionKey {
        harness: record.harness.clone(),
        session: record.session.clone(),
    }
}

fn refresh_activity(record: &mut SessionRecord, now: DateTime<Utc>) -> bool {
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

async fn read_activity(state: &RouterState, harness: &str, project: &str, session: &str) {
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

fn stale_sessions(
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

async fn maintenance_sweep(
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

async fn sweep_projects(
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

fn collectible(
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

async fn collect_project(state: &RouterState, project: &str) -> Result<Vec<SessionKey>, ApiError> {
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

async fn release_session(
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
    {
        return Ok(existing.expect("deleted session exists"));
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

async fn put_continuation(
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

async fn claim_continuation(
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
struct SessionQuery {
    harness: Option<String>,
    project: Option<String>,
    #[serde(default)]
    include_deleted: bool,
}

#[derive(Serialize)]
struct SessionsResponse {
    sessions: Vec<SessionRecord>,
}

async fn list_sessions(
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

async fn ancestors_with_cutoffs(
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
struct LineageResponse {
    lineage: Vec<SessionKey>,
}

async fn session_lineage(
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

fn recalled_question_ids(segments: &[Segment], recalled_at: DateTime<Utc>) -> Vec<uuid::Uuid> {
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

async fn ingest(
    State(state): State<RouterState>,
    body: Result<Json<IngestRequest>, JsonRejection>,
) -> ApiResult<IngestResponse> {
    let mut request = json_body(body)?;
    required(&request.harness)?;
    required(&request.project)?;
    required(&request.session)?;
    for item in &mut request.items {
        if let Some(raw) = item.key.take() {
            item.key = Some(normalize_key(&raw).map_err(|_| ApiError::invalid_key())?);
        }
    }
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
    let existing = state
        .app
        .store
        .get_session(&request.harness, &request.session)
        .await;
    let existing = store_result(&state, existing).await?;
    if existing
        .as_ref()
        .is_some_and(|record| record.deleted_at.is_some())
    {
        return Ok(Json(IngestResponse {
            segments: 0,
            skipped: request.items.len(),
            duplicates: 0,
            keys: Vec::new(),
        }));
    }
    if existing
        .as_ref()
        .is_some_and(|record| record.project != request.project)
    {
        return Err(ApiError::cross_project());
    }
    if existing.is_none() {
        let result = state
            .app
            .store
            .upsert_session(SessionRecord {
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
            })
            .await;
        store_result(&state, result).await?;
    } else if let Some(mut record) = existing
        && refresh_activity(&mut record, Utc::now())
    {
        let result = state.app.store.upsert_session(record).await;
        store_result(&state, result).await?;
    }
    let lineage = ancestors_with_cutoffs(&state, &request.harness, &request.session).await?;
    drop(_guard);
    let outcome = segment_items(&request, &state.app.policy);
    let keyed_notes = keyed_note_infos(&state, &request, &outcome.segments).await?;
    let mut source_roles: HashMap<String, Role> = request
        .items
        .iter()
        .map(|item| (item.source_id.clone(), item.role))
        .collect();
    for segment in &outcome.segments {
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
            &outcome.segments,
            &source_roles,
            &lineage,
            state.app.config.duplicate_cosine_threshold,
            state.app.config.duplicate_jaccard_threshold,
        )
        .await;
    let (segments, duplicates) = store_result(&state, result).await?;
    let mut source_counts = BTreeMap::new();
    for segment in &outcome.segments {
        source_counts.insert(&segment.source_id, segment.chunk_index + 1);
    }
    for (source_id, count) in source_counts {
        let result = state
            .app
            .store
            .delete_stale_chunks(&request.harness, &request.session, source_id, count)
            .await;
        store_result(&state, result).await?;
    }
    if let Some(item) = request
        .items
        .iter()
        .find(|item| item.role == Role::Assistant && item.recalled)
    {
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
        let stored = store_result(&state, result).await?;
        let ids = recalled_question_ids(&stored, item.ts);
        let result = state.app.store.mark_recalled(&ids).await;
        store_result(&state, result).await?;
    }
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

async fn search(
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
    if request.k > 50 {
        return Err(ApiError::invalid("k must not exceed 50"));
    }
    let _operation = state.operation_lock.read().await;
    if !request.harness.trim().is_empty() && !request.session.trim().is_empty() {
        read_activity(&state, &request.harness, &request.project, &request.session).await;
    }
    if request.kinds.as_ref().is_some_and(Vec::is_empty) {
        return Ok(Json(SearchResponse { hits: Vec::new() }));
    }
    let mut lineage = match request.scope {
        Scope::Session => Some(vec![Ancestor {
            key: SessionKey {
                harness: request.harness.clone(),
                session: request.session.clone(),
            },
            cutoff: None,
        }]),
        Scope::Lineage => {
            Some(ancestors_with_cutoffs(&state, &request.harness, &request.session).await?)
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
    let records = store_result(&state, records).await?;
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
            return Ok(Json(SearchResponse { hits: Vec::new() }));
        }
    }
    let filter = ScopeFilter {
        harness: None,
        project: (request.scope != Scope::Global).then_some(request.project),
        session: None,
        sessions: None,
        lineage,
        kinds: request.kinds,
    };
    let candidates = state
        .app
        .store
        .hybrid_candidates(&request.query, &filter, 100)
        .await;
    let candidates: Vec<Candidate> = store_result(&state, candidates)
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
    let keyed = latest_keyed_segments(&state, &candidates, &hidden).await?;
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
    Ok(Json(SearchResponse { hits }))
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

#[derive(Deserialize)]
struct DigestQuery {
    harness: String,
    project: String,
    session: String,
    budget: Option<usize>,
    profile: Option<String>,
}

async fn digest(
    State(state): State<RouterState>,
    query: Result<Query<DigestQuery>, QueryRejection>,
) -> ApiResult<memento_core::protocol::DigestResponse> {
    let query = query_params(query)?;
    required(&query.harness)?;
    required(&query.project)?;
    required(&query.session)?;
    let profile = match query.profile.as_deref() {
        None | Some("default") => DigestProfile::Default,
        Some("subagent") => DigestProfile::Subagent,
        Some(_) => {
            return Err(ApiError {
                status: StatusCode::BAD_REQUEST,
                code: "invalid_profile",
                message: "profile must be default or subagent",
            });
        }
    };
    let _operation = state.operation_lock.read().await;
    read_activity(&state, &query.harness, &query.project, &query.session).await;
    Ok(Json(
        render_session_digest(
            &state,
            &query.harness,
            &query.project,
            &query.session,
            query.budget,
            profile,
        )
        .await?,
    ))
}

async fn render_session_digest(
    state: &RouterState,
    harness: &str,
    project: &str,
    session: &str,
    budget: Option<usize>,
    profile: DigestProfile,
) -> Result<DigestResponse, ApiError> {
    let mut lineage = ancestors_with_cutoffs(state, harness, session).await?;
    let records = state
        .app
        .store
        .list_sessions_filtered(ScopeFilter {
            project: Some(project.to_owned()),
            ..Default::default()
        })
        .await;
    let records = store_result(state, records).await?;
    lineage.retain(|ancestor| {
        !records.iter().any(|record| {
            record.harness == ancestor.key.harness
                && record.session == ancestor.key.session
                && record.collected_at.is_some()
        })
    });
    if lineage.is_empty() {
        return Ok(render_digest_with_profile(
            &DigestInput {
                harness: harness.into(),
                project: project.into(),
                lineage: Vec::new(),
                segments: Vec::new(),
            },
            budget.unwrap_or(12000).clamp(1000, 100000),
            profile,
        ));
    }
    let segments = state
        .app
        .store
        .scroll_segments(&ScopeFilter {
            lineage: Some(lineage.clone()),
            project: Some(project.to_owned()),
            ..Default::default()
        })
        .await;
    let segments = store_result(state, segments).await?;
    Ok(render_digest_with_profile(
        &DigestInput {
            harness: harness.into(),
            project: project.into(),
            lineage: lineage
                .iter()
                .map(|ancestor| ancestor.key.to_string())
                .collect(),
            segments,
        },
        budget.unwrap_or(12000).clamp(1000, 100000),
        profile,
    ))
}

async fn forget(
    State(state): State<RouterState>,
    body: Result<Json<ForgetRequest>, JsonRejection>,
) -> ApiResult<ForgetResponse> {
    let request = json_body(body)?;
    required(&request.harness)?;
    if let Some(project) = &request.project {
        required(project)?;
    }
    let _operation = state.operation_lock.write().await;
    let _guard = state.registry_lock.lock().await;
    let sessions = match request.scope {
        ForgetScope::Project => {
            required(request.project.as_deref().unwrap_or_default())?;
            None
        }
        ForgetScope::Session | ForgetScope::Lineage => {
            let session = request.session.as_deref().unwrap_or_default();
            required(session)?;
            if request.scope == ForgetScope::Session {
                Some(vec![SessionKey {
                    harness: request.harness.clone(),
                    session: session.to_owned(),
                }])
            } else {
                let links = state.app.store.session_links().await;
                let links = store_result(&state, links)
                    .await?
                    .into_iter()
                    .map(|(key, parent)| SessionLink { key, parent })
                    .collect::<Vec<_>>();
                Some(lineage::descendants(
                    &SessionKey {
                        harness: request.harness.clone(),
                        session: session.to_owned(),
                    },
                    &links,
                ))
            }
        }
    };
    let affected_projects = if let Some(project) = &request.project {
        vec![project.clone()]
    } else {
        let records = state
            .app
            .store
            .list_sessions_filtered(ScopeFilter {
                sessions: sessions.clone(),
                ..Default::default()
            })
            .await;
        store_result(&state, records)
            .await?
            .into_iter()
            .map(|record| record.project)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    };
    let filter = ScopeFilter {
        harness: None,
        project: request.project,
        sessions,
        ..Default::default()
    };
    if request.dry_run {
        let segments = state.app.store.count_segments(&filter).await;
        let would_delete =
            usize::try_from(store_result(&state, segments).await?).map_err(ApiError::internal)?;
        let records = state.app.store.list_sessions_filtered(filter.clone()).await;
        let mut sessions = store_result(&state, records)
            .await?
            .iter()
            .map(session_key)
            .collect::<Vec<_>>();
        sessions.sort();
        sessions.dedup();
        return Ok(Json(ForgetResponse {
            deleted: 0,
            would_delete,
            sessions,
        }));
    }
    let deleted = state.app.store.delete_segments(&filter).await;
    let deleted = store_result(&state, deleted).await?;
    let result = state.app.store.delete_sessions(&filter).await;
    store_result(&state, result).await?;
    if request.scope == ForgetScope::Project {
        let result = state
            .app
            .store
            .delete_project_continuations(filter.project.as_deref().unwrap_or_default())
            .await;
        store_result(&state, result).await?;
    }
    for project in affected_projects {
        collect_project(&state, &project).await?;
    }
    Ok(Json(ForgetResponse {
        deleted: usize::try_from(deleted).map_err(ApiError::internal)?,
        would_delete: 0,
        sessions: Vec::new(),
    }))
}

#[derive(Deserialize)]
struct StatsQuery {
    harness: Option<String>,
    project: Option<String>,
    session: Option<String>,
}

#[derive(Serialize)]
struct StatsResponse {
    total: u64,
    by_kind: BTreeMap<String, u64>,
}

async fn stats(
    State(state): State<RouterState>,
    query: Result<Query<StatsQuery>, QueryRejection>,
) -> ApiResult<StatsResponse> {
    let query = query_params(query)?;
    if let Some(harness) = &query.harness {
        required(harness)?;
    }
    if let Some(session) = &query.session {
        required(session)?;
    }
    let by_kind = state
        .app
        .store
        .count_by_kind(&ScopeFilter {
            harness: query.harness,
            project: query.project,
            session: query.session,
            ..Default::default()
        })
        .await;
    let by_kind = store_result(&state, by_kind).await?;
    Ok(Json(StatsResponse {
        total: by_kind.values().sum(),
        by_kind,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recalled_question_selection_uses_window_kind_and_question_mark() {
        let recalled_at: DateTime<Utc> = "2026-01-01T00:30:00Z".parse().unwrap();
        let segment = Segment {
            id: uuid::Uuid::from_u128(1),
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

    #[tokio::test]
    async fn stale_sweep_stops_after_cancellation() {
        let client = qdrant_client::Qdrant::from_url("http://127.0.0.1:6334")
            .build()
            .unwrap();
        let state = RouterState::new(AppState {
            store: Arc::new(Store::new(
                client,
                "sweep_test",
                Arc::new(crate::embed::FakeEmbedder),
            )),
            config: Config {
                bind: "127.0.0.1:0".parse().unwrap(),
                store: "qdrant".into(),
                sqlite_path: Default::default(),
                qdrant_url: "http://127.0.0.1:6334".into(),
                token: None,
                collection_prefix: "sweep_test".into(),
                cache_dir: None,
                duplicate_cosine_threshold: 0.95,
                duplicate_jaccard_threshold: 0.8,
                stale_secs: 1,
                stale_sweep_secs: 3600,
                idle_exit_secs: 0,
                lock_path: None,
            },
            policy: Default::default(),
            rerank: Default::default(),
        });
        let (sender, receiver) = oneshot::channel();
        let sweep = tokio::spawn(run_stale_sweep(state, receiver));
        tokio::task::yield_now().await;
        sender.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), sweep)
            .await
            .unwrap()
            .unwrap();
    }

    #[test]
    fn bearer_authentication() {
        assert!(authorized(None, None));
        assert!(!authorized(Some("token"), None));
        assert!(!authorized(Some("token"), Some("Bearer wrong")));
        assert!(!authorized(Some("token"), Some("Basic token")));
        assert!(authorized(Some("token"), Some("Bearer token")));
    }

    #[test]
    fn shutdown_requires_loopback_peer() {
        assert!(shutdown_peer_allowed(Some(
            "127.0.0.1:1234".parse().unwrap()
        )));
        assert!(shutdown_peer_allowed(Some("[::1]:1234".parse().unwrap())));
        assert!(!shutdown_peer_allowed(Some(
            "192.0.2.1:1234".parse().unwrap()
        )));
        assert!(!shutdown_peer_allowed(None));
    }

    #[test]
    fn error_mapping_does_not_expose_details() {
        let error = ApiError::internal("sensitive internal detail");
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(error.code, "internal");
        assert!(!error.message.contains("sensitive"));
        assert_eq!(ApiError::cycle().status, StatusCode::CONFLICT);
        assert_eq!(ApiError::invalid("bad").status, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn link_depth_accounts_for_existing_descendants() {
        let key = |number: usize| SessionKey {
            harness: "h".into(),
            session: number.to_string(),
        };
        let mut links = BTreeMap::new();
        for number in 1..64 {
            links.insert(key(number), Some(key(number - 1)));
        }
        assert_eq!(
            validate_link(&key(64), &key(63), &links)
                .err()
                .unwrap()
                .code,
            "too_deep"
        );
        links.remove(&key(63));
        assert!(validate_link(&key(63), &key(62), &links).is_ok());
        links.insert(key(63), Some(key(62)));
        assert_eq!(
            validate_link(&key(0), &key(64), &links).err().unwrap().code,
            "too_deep"
        );
    }

    fn record(harness: &str, session: &str, parent: Option<(&str, &str)>) -> SessionRecord {
        SessionRecord {
            harness: harness.into(),
            project: "project".into(),
            session: session.into(),
            parent: parent.map(|(_, session)| session.into()),
            parent_harness: parent.map(|(harness, _)| harness.into()),
            parent_cutoff: None,
            retention: Retention::Continuation,
            title: None,
            created: Some(Utc::now()),
            last_active_at: None,
            deleted_at: Some(Utc::now()),
            deleted_reason: None,
            collected_at: None,
        }
    }

    #[test]
    fn activity_is_throttled_and_deleted_records_are_untouched() {
        let now = Utc::now();
        let mut session = record("h", "s", None);
        session.deleted_at = None;
        session.last_active_at = Some(now - Duration::minutes(16));
        assert!(refresh_activity(&mut session, now));
        assert_eq!(session.last_active_at, Some(now));
        assert!(!refresh_activity(&mut session, now + Duration::minutes(14)));
        assert!(refresh_activity(&mut session, now + Duration::minutes(15)));
        session.deleted_at = Some(now);
        assert!(!refresh_activity(&mut session, now + Duration::days(1)));
    }

    #[test]
    fn stale_selection_protects_active_descendants_and_pending_slots() {
        let now = Utc::now();
        let mut parent = record("opencode", "parent", None);
        let mut child = record("codex", "child", Some(("opencode", "parent")));
        parent.deleted_at = None;
        child.deleted_at = None;
        parent.last_active_at = Some(now - Duration::days(8));
        child.last_active_at = Some(now);
        let records = vec![parent.clone(), child.clone()];
        assert!(stale_sessions(&records, &[], now, 7 * 86_400).is_empty());
        child.last_active_at = Some(now - Duration::days(8));
        let records = vec![parent.clone(), child.clone()];
        assert_eq!(stale_sessions(&records, &[], now, 7 * 86_400).len(), 2);
        assert!(stale_sessions(&records, &[], now, 0).is_empty());
        let slot = ContinuationRecord {
            project: "project".into(),
            parent_harness: "codex".into(),
            parent_session: "child".into(),
            target_harness: None,
            created: now,
            claimed_by: None,
            claimed_at: None,
        };
        assert!(stale_sessions(&records, &[slot], now, 7 * 86_400).is_empty());
        child.retention = Retention::Keep;
        assert_eq!(
            stale_sessions(&[parent.clone(), child], &[], now, 7 * 86_400),
            vec![session_key(&parent)]
        );
    }

    #[test]
    fn collection_respects_dependents_retention_and_pending_slots() {
        let now = Utc::now();
        let parent = record("opencode", "parent", None);
        let mut child = record("codex", "child", Some(("opencode", "parent")));
        assert!(collectible(
            &parent,
            std::slice::from_ref(&parent),
            &[],
            now
        ));
        child.deleted_at = None;
        assert!(!collectible(
            &parent,
            &[parent.clone(), child.clone()],
            &[],
            now
        ));
        child.deleted_at = Some(now);
        assert!(!collectible(
            &parent,
            &[parent.clone(), child.clone()],
            &[],
            now
        ));
        child.collected_at = Some(now);
        assert!(collectible(&parent, &[parent.clone(), child], &[], now));
        let mut kept = parent.clone();
        kept.retention = Retention::Keep;
        assert!(!collectible(&kept, std::slice::from_ref(&kept), &[], now));
        let slot = ContinuationRecord {
            project: "project".into(),
            parent_harness: "opencode".into(),
            parent_session: "parent".into(),
            target_harness: None,
            created: now,
            claimed_by: None,
            claimed_at: None,
        };
        assert!(!collectible(
            &parent,
            std::slice::from_ref(&parent),
            &[slot],
            now
        ));
    }
}
