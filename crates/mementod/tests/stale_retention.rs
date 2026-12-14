#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use memento_core::{
    lineage::SessionKey,
    protocol::{Kind, Retention, SessionRecord},
    segment::Segment,
};
use mementod::{
    config::Config,
    embed::FakeEmbedder,
    store::{ScopeFilter, Store},
};
use serde_json::{Value, json};
use uuid::Uuid;
mod support;
use support::{request, start_http_server};

const PROJECT: &str = "retention-project";
const HARNESS: &str = "h";
const STALE_DAYS: i64 = 30;
const DURABLE_TEXTS: [&str; 4] = [
    "retentionmarker decision use sqlite storage",
    "retentionmarker constraint never push on fridays",
    "retentionmarker deploy target is staging",
    "retentionmarker release plan is weekly",
];

struct Harness {
    address: String,
    store: Arc<Store>,
    server: tokio::task::JoinHandle<()>,
    _directory: tempfile::TempDir,
}

impl Harness {
    async fn start() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("retention.db");
        let store = Arc::new(
            Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
                .await
                .unwrap(),
        );
        store.ensure_schema().await.unwrap();
        let config = Config {
            bind: "127.0.0.1:0".parse().unwrap(),
            sqlite_path: path,
            token: None,
            cache_dir: None,
            duplicate_cosine_threshold: 0.95,
            duplicate_jaccard_threshold: 0.8,
            possible_previous_threshold: memento_core::key::POSSIBLE_PREVIOUS_THRESHOLD,
            stale_secs: u64::try_from(STALE_DAYS * 86_400).unwrap(),
            stale_sweep_secs: 3600,
            idle_exit_secs: 0,
            lock_path: None,
        };
        let (address, server) = start_http_server(config, Arc::clone(&store)).await;
        Self {
            address,
            store,
            server,
            _directory: directory,
        }
    }

    async fn call(&self, method: &str, path: &str, body: Value) -> Value {
        let (status, body) = request(&self.address, method, path, None, &body.to_string()).await;
        assert_eq!(status, 200, "{method} {path}: {body}");
        body
    }

    async fn add_session(&self, session: &str, last_active_at: DateTime<Utc>) {
        self.store
            .upsert_session(SessionRecord {
                harness: HARNESS.into(),
                project: PROJECT.into(),
                session: session.into(),
                parent: None,
                parent_harness: None,
                parent_cutoff: None,
                retention: Retention::Continuation,
                title: None,
                created: Some(last_active_at),
                last_active_at: Some(last_active_at),
                deleted_at: None,
                deleted_reason: None,
                collected_at: None,
            })
            .await
            .unwrap();
    }

    async fn add_mixed_segments(&self, session: &str, id_base: u128) {
        let ts = Utc::now() - Duration::days(STALE_DAYS + 2);
        let mut segments = vec![
            segment(session, Kind::Decision, None, DURABLE_TEXTS[0]),
            segment(session, Kind::Constraint, None, DURABLE_TEXTS[1]),
            segment(
                session,
                Kind::AssistantNote,
                Some("deploy.target"),
                DURABLE_TEXTS[2],
            ),
            segment(
                session,
                Kind::Decision,
                Some("release.plan"),
                DURABLE_TEXTS[3],
            ),
        ];
        segments.extend(transient_segments(session));
        for (offset, segment) in (0_u128..).zip(segments.iter_mut()) {
            segment.id = Uuid::from_u128(id_base + offset);
            segment.source_id = format!("{session}-source-{offset}");
            segment.ts = ts + Duration::seconds(i64::try_from(offset).unwrap());
        }
        self.store.upsert_segments(&segments).await.unwrap();
    }

    async fn session_texts(&self, session: &str) -> Vec<String> {
        let mut texts = self
            .store
            .scroll_segments(&ScopeFilter {
                project: Some(PROJECT.into()),
                sessions: Some(vec![key(session)]),
                ..Default::default()
            })
            .await
            .unwrap()
            .into_iter()
            .map(|segment| segment.text)
            .collect::<Vec<_>>();
        texts.sort();
        texts
    }

    async fn sweep(&self) -> Value {
        self.call(
            "POST",
            "/v1/maintenance/sweep",
            json!({ "project": PROJECT }),
        )
        .await
    }

    async fn search_hits(&self, scope: &str, session: &str) -> Vec<Value> {
        self.call(
            "POST",
            "/v1/search",
            json!({
                "harness": HARNESS, "project": PROJECT, "session": "requester",
                "query": "retentionmarker", "scope": scope, "k": 50
            }),
        )
        .await["hits"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|hit| hit["session"] == session)
            .cloned()
            .collect()
    }

    async fn record(&self, session: &str) -> Option<SessionRecord> {
        self.store.get_session(HARNESS, session).await.unwrap()
    }

    async fn age_collection(&self, session: &str) {
        let mut record = self.record(session).await.unwrap();
        record.collected_at = Some(Utc::now() - Duration::days(8));
        self.store.upsert_session(record).await.unwrap();
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn key(session: &str) -> SessionKey {
    SessionKey {
        harness: HARNESS.into(),
        session: session.into(),
    }
}

fn segment(session: &str, kind: Kind, key: Option<&str>, text: &str) -> Segment {
    Segment {
        id: Uuid::nil(),
        harness: HARNESS.into(),
        project: PROJECT.into(),
        session: session.into(),
        kind,
        text: text.into(),
        source_id: String::new(),
        chunk_index: 0,
        ts: DateTime::UNIX_EPOCH,
        tool: None,
        recalled: false,
        key: key.map(str::to_owned),
        path: None,
        paths: Vec::new(),
    }
}

fn transient_segments(session: &str) -> Vec<Segment> {
    [
        (Kind::UserRequest, "retentionmarker please check the build"),
        (
            Kind::AssistantNote,
            "retentionmarker the build output was long",
        ),
        (Kind::Task, "retentionmarker task list update"),
        (Kind::Command, "retentionmarker cargo test --workspace"),
        (Kind::FileChange, "retentionmarker edited src/lib.rs"),
        (Kind::FileRef, "retentionmarker read src/main.rs"),
    ]
    .into_iter()
    .map(|(kind, text)| segment(session, kind, None, text))
    .collect()
}

fn sorted_durable_texts() -> Vec<String> {
    let mut texts = DURABLE_TEXTS.map(str::to_owned).to_vec();
    texts.sort();
    texts
}

fn session_keys(value: &Value) -> Vec<String> {
    let mut sessions = value
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["session"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    sessions.sort();
    sessions
}

#[tokio::test]
async fn stale_collection_keeps_durable_segments_searchable() {
    let harness = Harness::start().await;
    let old = Utc::now() - Duration::days(STALE_DAYS + 1);
    harness.add_session("stale", old).await;
    harness.add_mixed_segments("stale", 1_000).await;
    harness.add_session("live", Utc::now()).await;
    let mut newer_plan = segment(
        "live",
        Kind::Decision,
        Some("release.plan"),
        "retentionmarker release plan is daily",
    );
    newer_plan.id = Uuid::from_u128(9_000);
    newer_plan.source_id = "live-plan".into();
    newer_plan.ts = Utc::now();
    harness.store.upsert_segments(&[newer_plan]).await.unwrap();

    let sweep = harness.sweep().await;
    assert_eq!(session_keys(&sweep["stale"]), vec!["stale"]);
    assert_eq!(session_keys(&sweep["removed"]), vec!["stale"]);
    assert_eq!(harness.session_texts("stale").await, sorted_durable_texts());
    let record = harness.record("stale").await.unwrap();
    assert_eq!(record.deleted_reason.as_deref(), Some("stale"));
    assert!(record.collected_at.is_some());

    for scope in ["project", "global"] {
        let hits = harness.search_hits(scope, "stale").await;
        let mut texts = hits
            .iter()
            .map(|hit| hit["text"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        texts.sort();
        assert_eq!(texts, sorted_durable_texts(), "{scope}");
        let by_text = |text: &str| hits.iter().find(|hit| hit["text"] == text).unwrap();
        assert_eq!(by_text(DURABLE_TEXTS[2])["key"], "deploy.target");
        assert!(by_text(DURABLE_TEXTS[2]).get("superseded").is_none());
        assert_eq!(by_text(DURABLE_TEXTS[3])["key"], "release.plan");
        assert_eq!(by_text(DURABLE_TEXTS[3])["superseded"], true);
    }

    let digest_path = format!("/v1/digest?harness={HARNESS}&project={PROJECT}&session=stale");
    let digest = harness.call("GET", &digest_path, json!(null)).await;
    let text = digest["text"].as_str().unwrap();
    assert!(text.contains(DURABLE_TEXTS[1]));
    assert!(!text.contains("cargo test --workspace"));
    assert_eq!(harness.call("GET", &digest_path, json!(null)).await, digest);

    let listed = harness
        .call(
            "GET",
            &format!("/v1/sessions?project={PROJECT}"),
            json!(null),
        )
        .await;
    assert_eq!(session_keys(&listed["sessions"]), vec!["live"]);
    let listed = harness
        .call(
            "GET",
            &format!("/v1/sessions?project={PROJECT}&include_deleted=true"),
            json!(null),
        )
        .await;
    let stale_entry = listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["session"] == "stale")
        .unwrap();
    assert_eq!(stale_entry["deleted_reason"], "stale");
    assert!(stale_entry["collected_at"].is_string());

    let repeated = harness.sweep().await;
    assert_eq!(repeated["stale"], json!([]));
    assert_eq!(repeated["removed"], json!([]));
    assert_eq!(harness.session_texts("stale").await, sorted_durable_texts());

    harness.age_collection("stale").await;
    let after_retention = harness.sweep().await;
    assert_eq!(after_retention["removed"], json!([]));
    assert!(harness.record("stale").await.is_some());
    assert_eq!(harness.session_texts("stale").await, sorted_durable_texts());
    assert_eq!(harness.search_hits("project", "stale").await.len(), 4);
}

#[tokio::test]
async fn stale_session_retained_for_a_kept_child_stays_searchable() {
    let harness = Harness::start().await;
    let old = Utc::now() - Duration::days(STALE_DAYS + 1);
    harness.add_session("parent", old).await;
    harness.add_mixed_segments("parent", 1_000).await;
    let mut child = SessionRecord {
        harness: HARNESS.into(),
        project: PROJECT.into(),
        session: "kept-child".into(),
        parent: Some("parent".into()),
        parent_harness: Some(HARNESS.into()),
        parent_cutoff: None,
        retention: Retention::Keep,
        title: None,
        created: Some(old),
        last_active_at: Some(old),
        deleted_at: None,
        deleted_reason: None,
        collected_at: None,
    };
    harness.store.upsert_session(child.clone()).await.unwrap();

    let sweep = harness.sweep().await;
    assert_eq!(session_keys(&sweep["stale"]), vec!["parent"]);
    assert_eq!(sweep["removed"], json!([]));
    assert_eq!(harness.session_texts("parent").await.len(), 10);
    assert_eq!(harness.search_hits("project", "parent").await.len(), 10);

    child.retention = Retention::Continuation;
    child.deleted_at = Some(Utc::now());
    child.deleted_reason = Some("deleted".into());
    harness.store.upsert_session(child).await.unwrap();
    let sweep = harness.sweep().await;
    assert_eq!(
        session_keys(&sweep["removed"]),
        vec!["kept-child", "parent"]
    );
    assert_eq!(
        harness.session_texts("parent").await,
        sorted_durable_texts()
    );
}

#[tokio::test]
async fn explicit_removal_deletes_every_segment_including_retained_ones() {
    let harness = Harness::start().await;
    let old = Utc::now() - Duration::days(STALE_DAYS + 1);
    for (session, id_base) in [("forgotten", 1_000), ("released", 2_000)] {
        harness.add_session(session, old).await;
        harness.add_mixed_segments(session, id_base).await;
    }
    harness.add_session("transient-only", old).await;
    let mut transient = transient_segments("transient-only");
    for (offset, segment) in (0_u128..).zip(transient.iter_mut()) {
        segment.id = Uuid::from_u128(3_000 + offset);
        segment.source_id = format!("transient-only-{offset}");
    }
    harness.store.upsert_segments(&transient).await.unwrap();
    harness.add_session("explicit", Utc::now()).await;
    harness.add_mixed_segments("explicit", 4_000).await;

    let released = harness
        .call(
            "POST",
            "/v1/sessions/release",
            json!({ "harness": HARNESS, "project": PROJECT, "session": "explicit" }),
        )
        .await;
    assert_eq!(released["released"], true);
    assert!(harness.session_texts("explicit").await.is_empty());
    assert_eq!(
        harness
            .record("explicit")
            .await
            .unwrap()
            .deleted_reason
            .as_deref(),
        Some("deleted")
    );

    let sweep = harness.sweep().await;
    assert_eq!(
        session_keys(&sweep["removed"]),
        vec!["forgotten", "released", "transient-only"]
    );
    assert!(harness.session_texts("transient-only").await.is_empty());
    for session in ["forgotten", "released"] {
        assert_eq!(harness.session_texts(session).await, sorted_durable_texts());
    }

    let released = harness
        .call(
            "POST",
            "/v1/sessions/release",
            json!({ "harness": HARNESS, "project": PROJECT, "session": "released" }),
        )
        .await;
    assert_eq!(session_keys(&released["removed"]), vec!["released"]);
    assert!(harness.session_texts("released").await.is_empty());
    let record = harness.record("released").await.unwrap();
    assert_eq!(record.deleted_reason.as_deref(), Some("deleted"));
    assert!(record.collected_at.is_some());
    assert!(harness.search_hits("project", "released").await.is_empty());

    let forgotten = harness
        .call(
            "POST",
            "/v1/forget",
            json!({
                "harness": HARNESS, "project": PROJECT,
                "session": "forgotten", "scope": "session"
            }),
        )
        .await;
    assert_eq!(forgotten["deleted"], 4);
    assert!(harness.session_texts("forgotten").await.is_empty());
    assert!(harness.record("forgotten").await.is_none());

    for session in ["released", "transient-only", "explicit"] {
        harness.age_collection(session).await;
    }
    harness.sweep().await;
    for session in ["released", "transient-only", "explicit"] {
        assert!(harness.record(session).await.is_none(), "{session}");
    }
}
