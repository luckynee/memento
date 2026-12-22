use memento_core::protocol::{
    PendingCommandsRequest, PendingCommandsResponse, StoreCommandSummariesRequest,
    StoreCommandSummariesResponse,
};

use super::*;
use crate::sqlite_store::PendingCommandFilter;

const DEFAULT_PENDING_COMMANDS: usize = 12;
const MAX_COMMAND_BATCH: usize = 50;
const COMMAND_LEASE_MINUTES: i64 = 5;

#[derive(Clone, PartialEq, Eq, Hash)]
struct CommandKey {
    harness: String,
    project: String,
    session: String,
    source_id: String,
}

#[derive(Default)]
pub(super) struct CommandLeases {
    expiries: HashMap<CommandKey, DateTime<Utc>>,
}

impl CommandLeases {
    fn drop_expired(&mut self, now: DateTime<Utc>) {
        self.expiries.retain(|_, expires| *expires > now);
    }

    fn leased_items(&self, harness: &str, project: &str) -> HashSet<(String, String)> {
        self.expiries
            .keys()
            .filter(|key| key.harness == harness && key.project == project)
            .map(|key| (key.session.clone(), key.source_id.clone()))
            .collect()
    }
}

pub(super) async fn pending(
    State(state): State<RouterState>,
    body: Result<Json<PendingCommandsRequest>, JsonRejection>,
) -> ApiResult<PendingCommandsResponse> {
    lease_pending(&state, json_body(body)?, Utc::now())
        .await
        .map(Json)
}

pub(super) async fn lease_pending(
    state: &RouterState,
    request: PendingCommandsRequest,
    now: DateTime<Utc>,
) -> Result<PendingCommandsResponse, ApiError> {
    required(&request.harness)?;
    required(&request.project)?;
    let limit = request.limit.unwrap_or(DEFAULT_PENDING_COMMANDS);
    if !(1..=MAX_COMMAND_BATCH).contains(&limit) {
        return Err(ApiError::invalid("limit must be between 1 and 50"));
    }
    let _operation = state.operation_lock().read().await;
    let mut leases = state.command_leases.lock().await;
    leases.drop_expired(now);
    let response = state
        .store()
        .pending_commands(PendingCommandFilter {
            harness: request.harness.clone(),
            project: request.project.clone(),
            since: request.since,
            limit,
            excluded: leases.leased_items(&request.harness, &request.project),
        })
        .await;
    let response = store_result(state, response).await?;
    let expires = now + chrono::Duration::minutes(COMMAND_LEASE_MINUTES);
    for command in &response.commands {
        leases.expiries.insert(
            CommandKey {
                harness: request.harness.clone(),
                project: request.project.clone(),
                session: command.session.clone(),
                source_id: command.source_id.clone(),
            },
            expires,
        );
    }
    Ok(response)
}

pub(super) async fn store_summaries(
    State(state): State<RouterState>,
    body: Result<Json<StoreCommandSummariesRequest>, JsonRejection>,
) -> ApiResult<StoreCommandSummariesResponse> {
    let request = json_body(body)?;
    required(&request.harness)?;
    required(&request.project)?;
    if !(1..=MAX_COMMAND_BATCH).contains(&request.summaries.len()) {
        return Err(ApiError::invalid(
            "summaries must contain between 1 and 50 entries",
        ));
    }
    for item in &request.summaries {
        required(&item.session)?;
        required(&item.source_id)?;
    }
    let keys = request
        .summaries
        .iter()
        .map(|item| CommandKey {
            harness: request.harness.clone(),
            project: request.project.clone(),
            session: item.session.clone(),
            source_id: item.source_id.clone(),
        })
        .collect::<Vec<_>>();
    let _ingest = state.ingest_read().await;
    let mut leases = state.command_leases.lock().await;
    let stored = state
        .store()
        .store_command_summaries(request.harness, request.project, request.summaries)
        .await;
    let stored = store_result(&state, stored).await?;
    for key in &keys {
        leases.expiries.remove(key);
    }
    Ok(Json(StoreCommandSummariesResponse { stored }))
}
