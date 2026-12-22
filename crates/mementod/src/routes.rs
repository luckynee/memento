use std::{
    collections::{BTreeMap, HashMap, HashSet},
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
use chrono::{DateTime, Utc};
use memento_core::{
    digest::DigestProfile,
    lineage::SessionKey,
    protocol::{
        ClaimRequest, ClaimResponse, ContinuationRecord, ContinuationRequest, ErrorBody,
        ErrorDetail, ForgetRequest, ForgetResponse, ForgetScope, IngestRequest, IngestResponse,
        IngestWithRecall, MAX_SEARCH_LIMIT, ReleaseRequest, ReleaseResponse, Scope, SearchRequest,
        SearchResponse, SessionRecord, SweepRequest, SweepResponse,
    },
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
    pub policy: memento_core::segment::SegmentPolicy,
    pub rerank: memento_core::rerank::RerankConfig,
}

#[derive(Clone)]
pub struct RouterState {
    app: AppState,
    registry_lock: Arc<Mutex<()>>,
    operation_lock: Arc<RwLock<()>>,
    ingest_lock: Arc<RwLock<()>>,
    session_locks: Arc<std::sync::Mutex<HashMap<SessionKey, Weak<Mutex<()>>>>>,
    command_leases: Arc<Mutex<commands::CommandLeases>>,
    shutdown: Arc<tokio::sync::Notify>,
}

impl RouterState {
    pub fn new(app: AppState) -> Self {
        Self {
            app,
            registry_lock: Arc::new(Mutex::new(())),
            operation_lock: Arc::new(RwLock::new(())),
            ingest_lock: Arc::new(RwLock::new(())),
            session_locks: Arc::new(std::sync::Mutex::new(HashMap::new())),
            command_leases: Arc::default(),
            shutdown: Arc::new(tokio::sync::Notify::new()),
        }
    }

    pub async fn shutdown_requested(&self) {
        self.shutdown.notified().await;
    }

    pub(crate) fn store(&self) -> &Store {
        &self.app.store
    }

    pub(crate) fn config(&self) -> &Config {
        &self.app.config
    }

    pub(crate) fn stale_seconds(&self) -> u64 {
        self.app.config.stale_secs
    }

    pub(crate) fn app_state(&self) -> &AppState {
        &self.app
    }

    pub(crate) async fn operation_write(
        &self,
    ) -> (
        tokio::sync::RwLockWriteGuard<'_, ()>,
        tokio::sync::RwLockWriteGuard<'_, ()>,
    ) {
        let ingest = self.ingest_lock.write().await;
        let operation = self.operation_lock.write().await;
        (ingest, operation)
    }

    pub(crate) async fn ingest_read(&self) -> tokio::sync::RwLockReadGuard<'_, ()> {
        self.ingest_lock.read().await
    }

    pub(crate) fn operation_lock(&self) -> &RwLock<()> {
        &self.operation_lock
    }

    pub(crate) fn registry_lock(&self) -> &Mutex<()> {
        &self.registry_lock
    }

    pub(crate) async fn lock_session(
        &self,
        key: SessionKey,
    ) -> Result<
        Arc<Mutex<()>>,
        std::sync::PoisonError<std::sync::MutexGuard<'_, HashMap<SessionKey, Weak<Mutex<()>>>>>,
    > {
        let mut locks = self.session_locks.lock()?;
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
            return Ok(lock);
        }
        let lock = Arc::new(Mutex::new(()));
        locks.insert(key, Arc::downgrade(&lock));
        Ok(lock)
    }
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
        if let Err(error) = sessions::sweep_projects(&state, None, false, Utc::now()).await {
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

async fn store_result<T>(state: &RouterState, result: anyhow::Result<T>) -> Result<T, ApiError> {
    match result {
        Ok(value) => Ok(value),
        Err(error) => Err(ApiError::store(&state.app.store, error).await),
    }
}

async fn service_result<T>(
    state: &RouterState,
    result: Result<T, crate::service::ServiceError>,
) -> Result<T, ApiError> {
    match result {
        Ok(value) => Ok(value),
        Err(crate::service::ServiceError::Store(error)) => {
            Err(ApiError::store(&state.app.store, error).await)
        }
        Err(crate::service::ServiceError::CrossProject) => Err(ApiError::cross_project()),
        Err(crate::service::ServiceError::Cycle) => Err(ApiError::cycle()),
        Err(crate::service::ServiceError::TooDeep) => Err(ApiError::too_deep()),
        Err(crate::service::ServiceError::InvalidKey) => Err(ApiError::invalid_key()),
        Err(crate::service::ServiceError::StoredLineage(error)) => Err(ApiError::internal(error)),
        Err(crate::service::ServiceError::ParentNotFound) => Err(ApiError {
            status: StatusCode::NOT_FOUND,
            code: "not_found",
            message: "parent session not found",
        }),
        Err(crate::service::ServiceError::ParentDeleted) => Err(ApiError {
            status: StatusCode::CONFLICT,
            code: "parent_deleted",
            message: "parent session is deleted",
        }),
        Err(crate::service::ServiceError::ParentUnavailable) => Err(ApiError {
            status: StatusCode::CONFLICT,
            code: "parent_unavailable",
            message: "parent session is missing or deleted",
        }),
    }
}

pub fn router_with_state(state: RouterState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/admin/shutdown", post(admin_shutdown))
        .route(
            "/v1/sessions",
            get(sessions::list_sessions).put(sessions::put_session),
        )
        .route("/v1/sessions/release", post(sessions::release_session))
        .route("/v1/maintenance/sweep", post(sessions::maintenance_sweep))
        .route(
            "/v1/continuations",
            axum::routing::put(sessions::put_continuation),
        )
        .route(
            "/v1/continuations/claim",
            post(sessions::claim_continuation),
        )
        .route(
            "/v1/sessions/{harness}/{session}/lineage",
            get(sessions::session_lineage),
        )
        .route(
            "/v1/ingest",
            post(ingest::ingest).layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .route("/v1/commands/pending", post(commands::pending))
        .route("/v1/commands/summaries", post(commands::store_summaries))
        .route("/v1/search", post(search::search))
        .route("/v1/digest", get(digest::digest))
        .route("/v1/project-primer", get(project_primer::project_primer))
        .route("/v1/forget", post(admin::forget))
        .route("/v1/stats", get(admin::stats))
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
                code: "store_unavailable",
                message: "SQLite request failed",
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
    let store_healthy = state.app.store.health().await.is_ok();
    Json(DaemonHealth {
        ok: store_healthy,
        qdrant: store_healthy,
        version: Some(env!("CARGO_PKG_VERSION").to_string()),
        embedding_model: state.app.store.model_id().to_owned(),
        reembed_pending: state.app.store.reembed_pending().await.ok(),
    })
}

use crate::service::SessionUpdate;

mod admin;
mod commands;
mod digest;
mod ingest;
mod project_primer;
mod search;
mod sessions;

pub async fn backfill_activity(store: &Store, now: DateTime<Utc>) -> anyhow::Result<usize> {
    crate::service::backfill_activity(store, now).await
}

#[cfg(test)]
mod tests {
    include!("routes/tests.rs");
}
