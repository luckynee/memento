#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use memento_core::{
    protocol::{IngestItem, IngestRequest, Kind, Role, SessionRecord},
    segment::{SegmentPolicy, segment_items},
};
use mementod::{embed::FakeEmbedder, store::Store};
use serde_json::{Value, json};
mod support;
use support::{request as raw_request, start_http_server};

fn segment_request(
    harness: &str,
    project: &str,
    session: &str,
    source_id: &str,
    text: &str,
    kind: Kind,
    timestamp: chrono::DateTime<chrono::Utc>,
) -> Vec<memento_core::segment::Segment> {
    let request = IngestRequest {
        harness: harness.into(),
        project: project.into(),
        session: session.into(),
        items: vec![IngestItem {
            source_id: source_id.into(),
            ts: timestamp,
            role: if kind == Kind::UserRequest {
                Role::User
            } else {
                Role::Assistant
            },
            text: text.into(),
            injected: false,
            recalled: false,
            reasoning: kind == Kind::Reasoning,
            key: None,
            kind_hint: Some(kind),
            tool: None,
        }],
    };
    segment_items(&request, &SegmentPolicy::default()).segments
}

async fn add_session(
    store: &Store,
    harness: &str,
    project: &str,
    session: &str,
    active: chrono::DateTime<chrono::Utc>,
    deleted: bool,
    collected: bool,
) {
    store
        .upsert_session(SessionRecord {
            harness: harness.into(),
            project: project.into(),
            session: session.into(),
            parent: None,
            parent_harness: None,
            parent_cutoff: None,
            retention: Default::default(),
            title: None,
            created: Some(active),
            last_active_at: Some(active),
            deleted_at: deleted.then_some(active),
            deleted_reason: None,
            collected_at: collected.then_some(active),
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn project_primer_obeys_cross_harness_selection_contract() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("adapter-contract.db");
    let store = Arc::new(
        Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
            .await
            .unwrap(),
    );
    store.ensure_schema().await.unwrap();
    let config = mementod::config::Config {
        bind: "127.0.0.1:0".parse().unwrap(),
        sqlite_path: path,
        token: Some("contract-token".into()),
        cache_dir: None,
        duplicate_cosine_threshold: 0.95,
        duplicate_jaccard_threshold: 0.8,
        possible_previous_threshold: memento_core::key::POSSIBLE_PREVIOUS_THRESHOLD,
        stale_secs: 0,
        stale_sweep_secs: 3600,
        idle_exit_secs: 0,
        lock_path: None,
    };
    let (address, server) = start_http_server(config, Arc::clone(&store)).await;
    let test_store = Arc::clone(&store);
    let result = tokio::spawn(async move {
        let now = chrono::Utc::now();
        let common_session = "same-id";
        add_session(
            &test_store,
            "opencode",
            "project",
            common_session,
            now,
            false,
            false,
        )
        .await;
        test_store
            .upsert_segments(&segment_request(
                "opencode",
                "project",
                common_session,
                "current-decision",
                "The current session has its own unrelated decision.",
                Kind::Decision,
                now,
            ))
            .await
            .unwrap();
        add_session(
            &test_store,
            "codex",
            "project",
            common_session,
            now - chrono::Duration::hours(1),
            false,
            false,
        )
        .await;
        test_store
            .upsert_segments(&segment_request(
                "codex",
                "project",
                common_session,
                "candidate-decision",
                "The project decision is to preserve the compact API.",
                Kind::Decision,
                now - chrono::Duration::hours(1),
            ))
            .await
            .unwrap();
        add_session(
            &test_store,
            "claude-code",
            "project",
            "question-only",
            now - chrono::Duration::minutes(2),
            false,
            false,
        )
        .await;
        test_store
            .upsert_segments(&segment_request(
                "claude-code",
                "project",
                "question-only",
                "question",
                "What did we decide?",
                Kind::UserRequest,
                now - chrono::Duration::minutes(2),
            ))
            .await
            .unwrap();
        add_session(
            &test_store,
            "agy",
            "project",
            "old",
            now - chrono::Duration::hours(100),
            false,
            false,
        )
        .await;
        test_store
            .upsert_segments(&segment_request(
                "agy",
                "project",
                "old",
                "old-decision",
                "This old project decision must be excluded.",
                Kind::Decision,
                now - chrono::Duration::hours(100),
            ))
            .await
            .unwrap();
        add_session(&test_store, "agy", "project", "deleted", now, true, false).await;
        test_store
            .upsert_segments(&segment_request(
                "agy",
                "project",
                "deleted",
                "deleted-decision",
                "This deleted project decision must be excluded.",
                Kind::Decision,
                now,
            ))
            .await
            .unwrap();
        add_session(&test_store, "agy", "project", "collected", now, false, true).await;
        test_store
            .upsert_segments(&segment_request(
                "agy",
                "project",
                "collected",
                "collected-decision",
                "This collected project decision must be excluded.",
                Kind::Decision,
                now,
            ))
            .await
            .unwrap();
        add_session(
            &test_store,
            "agy",
            "elsewhere",
            "wrong-project",
            now,
            false,
            false,
        )
        .await;
        test_store
            .upsert_segments(&segment_request(
                "agy",
                "elsewhere",
                "wrong-project",
                "wrong-project-decision",
                "This belongs to another project.",
                Kind::Decision,
                now,
            ))
            .await
            .unwrap();

        let base = "/v1/project-primer?harness=opencode&project=project&session=same-id";
        let narrow_age = raw_request(
            &address,
            "GET",
            &format!("{base}&max_age_hours=0.01"),
            Some("contract-token"),
            "",
        )
        .await;
        assert_eq!(narrow_age.0, 200);
        assert_eq!(narrow_age.1["primer"], Value::Null);

        let default = raw_request(&address, "GET", base, Some("contract-token"), "").await;
        assert_eq!(default.0, 200, "response: {:?}", default.1);
        assert_eq!(default.1["primer"]["harness"], "codex");
        assert_eq!(default.1["primer"]["session"], common_session);
        let default_text = default.1["primer"]["text"].as_str().unwrap();
        assert!(default_text.contains("compact API"));
        assert!(!default_text.contains("current session"));
        assert!(!default_text.contains("another project"));
        assert!(!default_text.contains("deleted project decision"));
        assert!(!default_text.contains("collected project decision"));
        assert!(!default_text.contains("old project decision"));

        let explicit_default_budget = raw_request(
            &address,
            "GET",
            &format!("{base}&budget=4000"),
            Some("contract-token"),
            "",
        )
        .await;
        assert_eq!(explicit_default_budget.0, 200);
        assert_eq!(
            explicit_default_budget.1["primer"]["text"],
            default.1["primer"]["text"]
        );
        let large_budget = raw_request(
            &address,
            "GET",
            &format!("{base}&budget=100000"),
            Some("contract-token"),
            "",
        )
        .await;
        assert_eq!(large_budget.0, 200);
        assert!(large_budget.1["primer"]["text"].as_str().unwrap().len() >= default_text.len());

        let invalid_age = raw_request(
            &address,
            "GET",
            &format!("{base}&max_age_hours=NaN"),
            Some("contract-token"),
            "",
        )
        .await;
        assert_eq!(invalid_age.0, 400);
        let missing_auth = raw_request(&address, "GET", base, None, "").await;
        assert_eq!(missing_auth.0, 401);
        let missing_candidate = raw_request(
            &address,
            "GET",
            "/v1/project-primer?harness=opencode&project=unseen&session=fresh",
            Some("contract-token"),
            "",
        )
        .await;
        assert_eq!(missing_candidate.0, 200);
        assert_eq!(missing_candidate.1, json!({"primer": null}));
    })
    .await;
    server.abort();
    result.unwrap();
}
