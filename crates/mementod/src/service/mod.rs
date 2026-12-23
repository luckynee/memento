mod activity;
mod continuations;
mod digest;
mod forget;
mod ingest;
mod maintenance;
mod recall;
mod search;
mod session_records;
mod sessions;

pub(crate) use activity::{backfill_activity, read_activity, refresh_activity};
pub(crate) use continuations::{claim_continuation, put_continuation};
pub(crate) use digest::{render_session_digest, render_session_digest_from_state};
pub(crate) use forget::forget;
pub(crate) use ingest::{ingest_with_state, normalize_ingest_keys};
pub(crate) use maintenance::{collect_project, release_session, sweep_projects};
pub(crate) use recall::recall_with_state;
pub(crate) use search::search_with_state;
pub(crate) use session_records::{SessionUpdate, list_sessions, merge_session};
pub(crate) use sessions::{
    STALE_REASON, ancestors_with_cutoffs_from_state, collectible, is_stale_expiry,
    prepare_ingest_session_from_state, recalled_question_ids, render_session_digest_for_session,
    session_key, stale_sessions, validate_link,
};

#[derive(Debug)]
pub enum ServiceError {
    Store(anyhow::Error),
    CrossProject,
    Cycle,
    TooDeep,
    InvalidKey,
    ParentNotFound,
    ParentDeleted,
    ParentUnavailable,
    StoredLineage(memento_core::lineage::LineageError),
}
