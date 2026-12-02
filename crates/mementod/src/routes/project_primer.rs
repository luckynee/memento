use axum::{
    Json,
    extract::{Query, State, rejection::QueryRejection},
};
use chrono::{DateTime, Duration, Utc};
use memento_core::{digest::DigestProfile, protocol::SessionRecord};
use serde::{Deserialize, Serialize};

use super::*;
use crate::service::{read_activity, render_session_digest_for_session};
use crate::store::ScopeFilter;

const DEFAULT_MAX_AGE_HOURS: f64 = 72.0;
const DEFAULT_PROJECT_PRIMER_BUDGET: usize = 4000;
const MAX_CANDIDATE_SESSIONS: usize = 5;

#[derive(Deserialize)]
pub(super) struct ProjectPrimerQuery {
    harness: String,
    project: String,
    session: String,
    budget: Option<usize>,
    max_age_hours: Option<f64>,
}

#[derive(Serialize)]
struct ProjectPrimer {
    harness: String,
    project: String,
    session: String,
    last_active_at: DateTime<Utc>,
    text: String,
    segments: usize,
}

#[derive(Serialize)]
pub(super) struct ProjectPrimerResponse {
    primer: Option<ProjectPrimer>,
}

pub(super) async fn project_primer(
    State(state): State<RouterState>,
    query: Result<Query<ProjectPrimerQuery>, QueryRejection>,
) -> ApiResult<ProjectPrimerResponse> {
    let query = query_params(query)?;
    required(&query.harness)?;
    required(&query.project)?;
    required(&query.session)?;
    let max_age_hours = query.max_age_hours.unwrap_or(DEFAULT_MAX_AGE_HOURS);
    if !max_age_hours.is_finite() || max_age_hours <= 0.0 {
        return Err(ApiError::invalid(
            "max_age_hours must be a positive finite number",
        ));
    }
    let _operation = state.operation_lock.read().await;
    let now = Utc::now();
    let cutoff = age_cutoff(now, max_age_hours);
    let records = state
        .app
        .store
        .list_sessions_filtered(ScopeFilter {
            project: Some(query.project.clone()),
            ..Default::default()
        })
        .await;
    let records = store_result(&state, records).await?;
    let candidates = eligible_sessions(records, &query.harness, &query.session, cutoff);
    for candidate in candidates {
        let scope = ScopeFilter {
            harness: Some(candidate.harness.clone()),
            project: Some(query.project.clone()),
            session: Some(candidate.session.clone()),
            ..Default::default()
        };
        let counts = state.app.store.count_by_kind(&scope).await;
        let counts = store_result(&state, counts).await?;
        let has_non_question_segments = counts
            .iter()
            .filter(|(kind, _)| kind.as_str() != "user_request")
            .any(|(_, count)| *count > 0);
        if !has_non_question_segments {
            continue;
        }
        read_activity(
            state.store(),
            state.registry_lock(),
            &candidate.harness,
            &query.project,
            &candidate.session,
        )
        .await;
        let digest = service_result(
            &state,
            render_session_digest_for_session(
                &state,
                &candidate.harness,
                &query.project,
                &candidate.session,
                Some(query.budget.unwrap_or(DEFAULT_PROJECT_PRIMER_BUDGET)),
                DigestProfile::Default,
            )
            .await,
        )
        .await?;
        if digest.segments == 0 || digest.text.trim().is_empty() {
            return Ok(Json(ProjectPrimerResponse { primer: None }));
        }
        let Some(last_active_at) = candidate.last_active_at else {
            continue;
        };
        return Ok(Json(ProjectPrimerResponse {
            primer: Some(ProjectPrimer {
                harness: candidate.harness,
                project: query.project,
                session: candidate.session,
                last_active_at,
                text: digest.text,
                segments: digest.segments,
            }),
        }));
    }
    Ok(Json(ProjectPrimerResponse { primer: None }))
}

fn age_cutoff(now: DateTime<Utc>, max_age_hours: f64) -> Option<DateTime<Utc>> {
    let milliseconds = max_age_hours * 3_600_000.0;
    if !milliseconds.is_finite() || milliseconds >= i64::MAX as f64 {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "finite value was bounded below i64::MAX above"
    )]
    let milliseconds = Duration::try_milliseconds(milliseconds.ceil() as i64)?;
    now.checked_sub_signed(milliseconds)
}

fn eligible_sessions(
    records: Vec<SessionRecord>,
    current_harness: &str,
    current_session: &str,
    cutoff: Option<DateTime<Utc>>,
) -> Vec<SessionRecord> {
    let mut candidates = records
        .into_iter()
        .filter(|record| {
            record.deleted_at.is_none()
                && record.collected_at.is_none()
                && (record.harness != current_harness || record.session != current_session)
        })
        .filter(|record| {
            record
                .last_active_at
                .is_some_and(|activity| cutoff.is_none_or(|cutoff| activity >= cutoff))
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| {
        right
            .last_active_at
            .cmp(&left.last_active_at)
            .then_with(|| right.harness.cmp(&left.harness))
            .then_with(|| right.session.cmp(&left.session))
    });
    candidates.truncate(MAX_CANDIDATE_SESSIONS);
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(harness: &str, session: &str, active: &str) -> SessionRecord {
        SessionRecord {
            harness: harness.into(),
            project: "project".into(),
            session: session.into(),
            parent: None,
            parent_harness: None,
            parent_cutoff: None,
            retention: Default::default(),
            title: None,
            created: None,
            last_active_at: Some(active.parse().unwrap()),
            deleted_at: None,
            deleted_reason: None,
            collected_at: None,
        }
    }

    #[test]
    fn candidate_selection_excludes_current_deleted_and_collected_sessions() {
        let mut deleted = session("other", "deleted", "2026-11-30T12:00:00Z");
        deleted.deleted_at = Some("2026-11-30T12:00:00Z".parse().unwrap());
        let mut collected = session("other", "collected", "2026-11-30T12:00:00Z");
        collected.collected_at = Some("2026-11-30T12:00:00Z".parse().unwrap());
        let candidates = eligible_sessions(
            vec![
                session("h", "same", "2026-11-30T10:00:00Z"),
                session("other", "same", "2026-11-30T09:00:00Z"),
                deleted,
                collected,
            ],
            "h",
            "same",
            None,
        );
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].harness, "other");
        assert_eq!(candidates[0].session, "same");
    }

    #[test]
    fn candidate_selection_caps_results_at_five() {
        let records = (0..7)
            .map(|index| {
                session(
                    "h",
                    &format!("session-{index}"),
                    &format!("2026-11-30T12:00:{index:02}Z"),
                )
            })
            .collect();
        let candidates = eligible_sessions(records, "current", "current", None);
        assert_eq!(candidates.len(), MAX_CANDIDATE_SESSIONS);
        assert_eq!(candidates[0].session, "session-6");
        assert_eq!(candidates[4].session, "session-2");
    }

    #[test]
    fn cutoff_uses_fractional_hours_and_handles_large_ages() {
        let now: DateTime<Utc> = "2026-11-30T12:00:00Z".parse().unwrap();
        assert_eq!(
            age_cutoff(now, 0.5),
            Some("2026-11-30T11:30:00Z".parse().unwrap())
        );
        assert_eq!(age_cutoff(now, f64::MAX), None);
        assert_eq!(age_cutoff(now, i64::MAX as f64 / 3_600_000.0 - 1.0), None);
    }
}
