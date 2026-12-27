#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use memento_core::recall::MIN_RECALL_CONFIDENCE;
use mementod::{
    config::Config,
    embed::FakeEmbedder,
    routes::{AppState, backfill_activity, router},
    store::Store,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
mod support;
use support::{request, start_http_server};

#[tokio::test]
async fn route_workflow() {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(
        Store::sqlite(directory.path().join("routes.db"), Arc::new(FakeEmbedder))
            .await
            .unwrap(),
    );
    store.ensure_schema().await.unwrap();
    let config = Config {
        bind: "127.0.0.1:0".parse().unwrap(),
        sqlite_path: directory.path().join("routes.db"),
        token: Some("test-token".into()),
        cache_dir: None,
        duplicate_cosine_threshold: 0.95,
        duplicate_jaccard_threshold: 0.8,
        possible_previous_threshold: memento_core::key::POSSIBLE_PREVIOUS_THRESHOLD,
        stale_secs: 7 * 86_400,
        stale_sweep_secs: 3600,
        idle_exit_secs: 0,
        lock_path: None,
    };
    let (address, server) = start_http_server(config, Arc::clone(&store)).await;
    let test_store = Arc::clone(&store);
    let result = tokio::spawn(async move { run_workflow(&address, &test_store).await }).await;
    server.abort();
    result.unwrap();
}

#[tokio::test]
async fn digest_and_scroll_match_sqlite_after_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("parity.db");
    let sqlite = Arc::new(
        Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
            .await
            .unwrap(),
    );
    sqlite.ensure_schema().await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let app = router(AppState {
        store: sqlite.clone(),
        config: Config {
            bind: listener.local_addr().unwrap(),
            sqlite_path: path.clone(),
            token: None,
            cache_dir: None,
            duplicate_cosine_threshold: 0.95,
            duplicate_jaccard_threshold: 0.8,
            possible_previous_threshold: memento_core::key::POSSIBLE_PREVIOUS_THRESHOLD,
            stale_secs: 0,
            stale_sweep_secs: 3600,
            idle_exit_secs: 0,
            lock_path: None,
        },
        policy: Default::default(),
        rerank: Default::default(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let result = tokio::spawn(async move {
            for (method, path, body) in [
                (
                    "POST",
                    "/v1/ingest",
                    json!({"harness":"h","project":"p","session":"parent","items":[
                        {"source_id":"before","ts":"2026-01-01T00:00:00Z","role":"user","text":"before cutoff"},
                        {"source_id":"after","ts":"2026-01-01T00:02:00Z","role":"user","text":"after cutoff"}
                    ]}),
                ),
                (
                    "PUT",
                    "/v1/sessions",
                    json!({"harness":"h","project":"p","session":"child","parent":"parent","parent_cutoff":"2026-01-01T00:01:00Z"}),
                ),
                (
                    "POST",
                    "/v1/ingest",
                    json!({"harness":"h","project":"p","session":"child","items":[
                        {"source_id":"child","ts":"2026-01-01T00:03:00Z","role":"user","text":"child request"}
                    ]}),
                ),
            ] {
                assert_eq!(request(&address, method, path, None, &body.to_string()).await.0, 200);
            }
    let first = request(
            &address,
            "GET",
            "/v1/digest?harness=h&project=p&session=child",
            None,
            "",
        )
        .await;
        let second = request(
            &address,
            "GET",
            "/v1/digest?harness=h&project=p&session=child",
            None,
            "",
        )
        .await;
        assert_eq!(first.0, 200);
        assert_eq!(first, second);
        let text = first.1["text"].as_str().unwrap();
        assert!(text.contains("before cutoff"));
        assert!(!text.contains("after cutoff"));
        let filter = mementod::store::ScopeFilter {
            project: Some("p".into()),
            ..Default::default()
        };
        let before_reopen = sqlite.scroll_segments(&filter).await.unwrap();
        let reopened = Store::sqlite(path.clone(), Arc::new(FakeEmbedder)).await.unwrap();
        assert_eq!(before_reopen, reopened.scroll_segments(&filter).await.unwrap());
    })
    .await;
    server.abort();
    result.unwrap();
}

#[tokio::test]
async fn search_excludes_all_chunks_of_current_source_and_caps_exclusions() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("exclude.db");
    let store = Arc::new(
        Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
            .await
            .unwrap(),
    );
    store.ensure_schema().await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let app = router(AppState {
        store: store.clone(),
        config: Config {
            bind: listener.local_addr().unwrap(),
            sqlite_path: path,
            token: None,
            cache_dir: None,
            duplicate_cosine_threshold: 0.95,
            duplicate_jaccard_threshold: 0.8,
            possible_previous_threshold: memento_core::key::POSSIBLE_PREVIOUS_THRESHOLD,
            stale_secs: 0,
            stale_sweep_secs: 3600,
            idle_exit_secs: 0,
            lock_path: None,
        },
        policy: Default::default(),
        rerank: Default::default(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for (session, text) in [
        (
            "requester",
            "A long unique current prompt with project-z flow visualizer scenario.",
        ),
        (
            "another",
            "A long unique current prompt with project-z flow visualizer scenario.",
        ),
    ] {
        let body = json!({
            "harness":"opencode","project":"p","session":session,
            "items":[{"source_id":"same-source","ts":"2026-01-01T00:00:00Z","role":"user","text":text}]
        });
        assert_eq!(
            request(&address, "POST", "/v1/ingest", None, &body.to_string())
                .await
                .0,
            200
        );
    }
    let base = json!({
        "harness":"opencode","project":"p","session":"requester",
        "query":"project-z flow visualizer scenario","scope":"global","k":50
    });
    let empty = request(&address, "POST", "/v1/search", None, &base.to_string())
        .await
        .1;
    let mut excluded = base.clone();
    excluded["exclude_sources"] = json!(["same-source"]);
    let filtered = request(&address, "POST", "/v1/search", None, &excluded.to_string())
        .await
        .1;
    let original = empty["hits"].as_array().unwrap();
    let remaining = filtered["hits"].as_array().unwrap();
    assert!(original.iter().any(|hit| hit["session"] == "requester"));
    assert!(original.iter().any(|hit| hit["session"] == "another"));
    assert!(!remaining.iter().any(|hit| hit["session"] == "requester"));
    assert!(remaining.iter().any(|hit| hit["session"] == "another"));
    excluded["exclude_sources"] = json!(
        (0..17)
            .map(|index| format!("source-{index}"))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        request(&address, "POST", "/v1/search", None, &excluded.to_string())
            .await
            .0,
        400
    );
    server.abort();
}

#[tokio::test]
async fn sqlite_route_workflow() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("routes.db");
    let store = Arc::new(
        Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
            .await
            .unwrap(),
    );
    store.ensure_schema().await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let app = router(AppState {
        store: Arc::clone(&store),
        config: Config {
            bind: listener.local_addr().unwrap(),
            sqlite_path: path.clone(),
            token: Some("test-token".into()),
            cache_dir: None,
            duplicate_cosine_threshold: 0.95,
            duplicate_jaccard_threshold: 0.8,
            possible_previous_threshold: memento_core::key::POSSIBLE_PREVIOUS_THRESHOLD,
            stale_secs: 7 * 86_400,
            stale_sweep_secs: 3600,
            idle_exit_secs: 0,
            lock_path: None,
        },
        policy: Default::default(),
        rerank: Default::default(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let test_store = Arc::clone(&store);
    let result = tokio::spawn(async move { run_workflow(&address, &test_store).await }).await;
    server.abort();
    let _ = server.await;
    result.unwrap();
    drop(store);
}

#[tokio::test]
async fn recalled_assistant_demotes_latest_question_in_window() {
    let store = Arc::new(
        Store::sqlite(":memory:".into(), Arc::new(FakeEmbedder))
            .await
            .unwrap(),
    );
    store.ensure_schema().await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let app = router(AppState {
        store: store.clone(),
        config: Config {
            bind: listener.local_addr().unwrap(),
            sqlite_path: Default::default(),
            token: None,
            cache_dir: None,
            duplicate_cosine_threshold: 1.1,
            duplicate_jaccard_threshold: 1.1,
            possible_previous_threshold: memento_core::key::POSSIBLE_PREVIOUS_THRESHOLD,
            stale_secs: 0,
            stale_sweep_secs: 3600,
            idle_exit_secs: 0,
            lock_path: None,
        },
        policy: Default::default(),
        rerank: Default::default(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let cases = [
        (
            "split",
            json!([
                {"source_id":"question","ts":"2026-01-01T00:00:00Z","role":"user","text":format!("{} What happened?", "detail ".repeat(200))},
                {"source_id":"decision","ts":"2026-01-01T00:00:10Z","role":"user","kind_hint":"decision","text":"Keep this decision?"}
            ]),
            json!([
                {"source_id":"answer","ts":"2026-01-01T00:01:00Z","role":"assistant","text":"answer","recalled":true}
            ]),
        ),
        (
            "plain",
            json!([
                {"source_id":"older","ts":"2026-01-01T00:00:00Z","role":"user","text":"An older question?"},
                {"source_id":"plain","ts":"2026-01-01T00:01:00Z","role":"user","text":"Do the work <system-reminder>hidden?</system-reminder>"}
            ]),
            json!([
                {"source_id":"answer","ts":"2026-01-01T00:02:00Z","role":"assistant","text":"answer","recalled":true}
            ]),
        ),
        (
            "same",
            json!([
                {"source_id":"same-question","ts":"2026-01-01T00:00:00Z","role":"user","text":"What was chosen?"},
                {"source_id":"answer","ts":"2026-01-01T00:01:00Z","role":"assistant","text":"answer","recalled":true}
            ]),
            json!([]),
        ),
        (
            "unflagged",
            json!([
                {"source_id":"unflagged-question","ts":"2026-01-01T00:00:00Z","role":"user","text":"No recall happened?"},
                {"source_id":"answer","ts":"2026-01-01T00:01:00Z","role":"assistant","text":"answer"}
            ]),
            json!([]),
        ),
        (
            "expired",
            json!([
                {"source_id":"expired-question","ts":"2026-01-01T00:00:00Z","role":"user","text":"Too old?"}
            ]),
            json!([
                {"source_id":"answer","ts":"2026-01-01T00:30:01Z","role":"assistant","text":"answer","recalled":true}
            ]),
        ),
    ];
    for (session, first, second) in cases {
        for items in [first, second] {
            if items.as_array().unwrap().is_empty() {
                continue;
            }
            let body = json!({"harness":"h","project":"p","session":session,"items":items});
            assert_eq!(
                request(&address, "POST", "/v1/ingest", None, &body.to_string())
                    .await
                    .0,
                200
            );
        }
    }
    let provenance = json!({
        "harness":"opencode","project":"p","session":"provenance",
        "items":[
            {"source_id":"scoped-question","ts":"2026-01-01T00:00:00Z","role":"user","text":"What was configured?"},
            {"source_id":"scoped-echo","ts":"2026-01-01T00:00:02Z","role":"assistant","text":"SQLite preserves deterministic identifiers, indexed decisions, transcripts, vectors, and cross-harness lineage."},
            {"source_id":"unmatched-text","ts":"2026-01-01T00:00:03Z","role":"assistant","text":"New work."}
        ],
        "recall":[{
            "source_ids":["scoped-echo"],
            "text":"SQLite preserves deterministic identifiers, indexed decisions, transcripts, vectors, and cross-harness lineage. transient-reference-only"
        }]
    });
    assert_eq!(
        request(
            &address,
            "POST",
            "/v1/ingest",
            None,
            &provenance.to_string()
        )
        .await
        .0,
        200
    );
    let segments = store.scroll_segments(&Default::default()).await.unwrap();
    for source in ["scoped-question", "scoped-echo"] {
        assert!(
            segments
                .iter()
                .find(|s| s.source_id == source)
                .unwrap()
                .recalled
        );
    }
    assert!(
        segments
            .iter()
            .all(|segment| !segment.text.contains("transient-reference-only"))
    );
    let question: Vec<_> = segments
        .iter()
        .filter(|s| s.source_id == "question")
        .collect();
    assert!(question.len() > 1);
    assert!(question.iter().all(|s| s.recalled));
    assert!(
        segments
            .iter()
            .find(|s| s.source_id == "same-question")
            .unwrap()
            .recalled
    );
    for source in [
        "decision",
        "older",
        "plain",
        "unflagged-question",
        "expired-question",
        "unmatched-text",
    ] {
        assert!(
            !segments
                .iter()
                .find(|s| s.source_id == source)
                .unwrap()
                .recalled,
            "{source}"
        );
    }
    server.abort();
}

#[tokio::test]
async fn moved_session_keeps_cross_project_segments_and_collects_them() {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(
        Store::sqlite(directory.path().join("moved.db"), Arc::new(FakeEmbedder))
            .await
            .unwrap(),
    );
    store.ensure_schema().await.unwrap();
    let (address, server) = start_http_server(
        Config {
            bind: "127.0.0.1:0".parse().unwrap(),
            sqlite_path: directory.path().join("moved.db"),
            token: None,
            cache_dir: None,
            duplicate_cosine_threshold: 0.95,
            duplicate_jaccard_threshold: 0.8,
            possible_previous_threshold: memento_core::key::POSSIBLE_PREVIOUS_THRESHOLD,
            stale_secs: 7 * 86_400,
            stale_sweep_secs: 3600,
            idle_exit_secs: 0,
            lock_path: None,
        },
        Arc::clone(&store),
    )
    .await;
    let ingest =
        |project: &'static str, session: &'static str, source: &'static str, text: &'static str| {
            json!({
                "harness":"h","project":project,"session":session,
                "items":[{"source_id":source,"ts":"2026-01-01T00:00:00Z","role":"user","text":text}]
            })
        };
    let parent = request(
        &address,
        "POST",
        "/v1/ingest",
        None,
        &ingest(
            "old",
            "parent",
            "parent-fact",
            "parent fact from the old project",
        )
        .to_string(),
    )
    .await;
    assert_eq!(parent.0, 200);
    assert_eq!(
        request(
            &address,
            "PUT",
            "/v1/sessions",
            None,
            &json!({"harness":"h","project":"old","session":"chat","parent":"parent"}).to_string(),
        )
        .await
        .0,
        200
    );
    assert_eq!(
        request(
            &address,
            "POST",
            "/v1/ingest",
            None,
            &ingest("old", "chat", "old-fact", "unique old project memory").to_string(),
        )
        .await
        .0,
        200
    );
    let rejected_ingest = request(
        &address,
        "POST",
        "/v1/ingest",
        None,
        &ingest(
            "new",
            "chat",
            "rejected-fact",
            "rejected cross project memory",
        )
        .to_string(),
    )
    .await;
    assert_eq!(rejected_ingest.1["error"]["code"], "cross_project");
    let rejected_move = request(
        &address,
        "PUT",
        "/v1/sessions",
        None,
        &json!({"harness":"h","project":"new","session":"chat"}).to_string(),
    )
    .await;
    assert_eq!(rejected_move.1["error"]["code"], "cross_project");
    let moved = request(
        &address,
        "PUT",
        "/v1/sessions",
        None,
        &json!({"harness":"h","project":"new","session":"chat","moved":true}).to_string(),
    )
    .await;
    assert_eq!(moved.0, 200);
    assert_eq!(moved.1["project"], "new");
    assert_eq!(
        request(
            &address,
            "POST",
            "/v1/ingest",
            None,
            &ingest("new", "chat", "new-fact", "unique new project memory").to_string(),
        )
        .await
        .0,
        200
    );
    let old_ingest = request(
        &address,
        "POST",
        "/v1/ingest",
        None,
        &ingest("old", "chat", "old-again", "another old project memory").to_string(),
    )
    .await;
    assert_eq!(old_ingest.1["error"]["code"], "cross_project");

    for (project, expected, unexpected) in [
        (
            "old",
            "unique old project memory",
            "unique new project memory",
        ),
        (
            "new",
            "unique new project memory",
            "unique old project memory",
        ),
    ] {
        let search = request(
            &address,
            "POST",
            "/v1/search",
            None,
            &json!({
                "harness":"h","project":project,"session":"chat",
                "query":"unique project memory","scope":"project","k":50
            })
            .to_string(),
        )
        .await;
        let text = search.1["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| hit["text"].as_str().unwrap_or_default())
            .collect::<String>();
        assert!(text.contains(expected));
        assert!(!text.contains(unexpected));
    }
    let digest = request(
        &address,
        "GET",
        "/v1/digest?harness=h&project=new&session=chat",
        None,
        "",
    )
    .await;
    assert_eq!(digest.0, 200);
    assert!(
        digest.1["text"]
            .as_str()
            .unwrap()
            .contains("unique old project memory")
    );
    assert!(
        digest.1["text"]
            .as_str()
            .unwrap()
            .contains("unique new project memory")
    );
    assert!(
        digest.1["text"]
            .as_str()
            .unwrap()
            .contains("parent fact from the old project")
    );
    let session_search = request(
        &address,
        "POST",
        "/v1/search",
        None,
        &json!({
            "harness":"h","project":"new","session":"chat",
            "query":"unique project memory","scope":"session","k":50
        })
        .to_string(),
    )
    .await;
    let text = session_search.1["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| hit["text"].as_str().unwrap_or_default())
        .collect::<String>();
    assert!(text.contains("unique old project memory"));
    assert!(text.contains("unique new project memory"));

    let released = request(
        &address,
        "POST",
        "/v1/sessions/release",
        None,
        &json!({"harness":"h","project":"new","session":"chat","reason":"deleted"}).to_string(),
    )
    .await;
    assert_eq!(released.0, 200);
    let remaining = store
        .scroll_segments(&mementod::store::ScopeFilter {
            sessions: Some(vec![memento_core::lineage::SessionKey {
                harness: "h".into(),
                session: "chat".into(),
            }]),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(remaining.is_empty());
    server.abort();
}

#[tokio::test]
async fn shutdown_endpoint_requires_token_and_loopback() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("shutdown.db");
    let store = Arc::new(
        Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
            .await
            .unwrap(),
    );
    store.ensure_schema().await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let state = mementod::routes::RouterState::new(AppState {
        store: store.clone(),
        config: Config {
            bind: listener.local_addr().unwrap(),
            sqlite_path: path.clone(),
            token: Some("test-token".into()),
            cache_dir: None,
            duplicate_cosine_threshold: 0.95,
            duplicate_jaccard_threshold: 0.8,
            possible_previous_threshold: memento_core::key::POSSIBLE_PREVIOUS_THRESHOLD,
            stale_secs: 0,
            stale_sweep_secs: 3600,
            idle_exit_secs: 0,
            lock_path: None,
        },
        policy: Default::default(),
        rerank: Default::default(),
    });
    let app = mementod::routes::router_with_state(state.clone());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    assert_eq!(
        request(&address, "POST", "/admin/shutdown", None, "")
            .await
            .0,
        401
    );
    assert_eq!(
        request(&address, "POST", "/admin/shutdown", Some("wrong"), "")
            .await
            .0,
        401
    );
    assert_eq!(
        request(&address, "POST", "/admin/shutdown", Some("test-token"), "")
            .await
            .0,
        202
    );
    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        state.shutdown_requested(),
    )
    .await
    .unwrap();
    server.abort();
    let _ = server.await;
    drop(state);
    drop(store);
}

async fn run_workflow(address: &str, store: &Store) {
    let call = |method: &'static str, path: &'static str, body: Value| async move {
        request(address, method, path, Some("test-token"), &body.to_string()).await
    };
    let (status, health) = request(address, "GET", "/health", None, "").await;
    assert_eq!(status, 200);
    assert_eq!(health["embedding_model"], store.model_id());
    assert_eq!(health["reembed_pending"], 0);
    let (status, body) = request(address, "GET", "/v1/stats?harness=h", None, "").await;
    assert_eq!(status, 401);
    assert_eq!(body["error"]["code"], "unauthorized");
    let (status, body) = request(address, "POST", "/v1/search", Some("test-token"), "{").await;
    assert_eq!(status, 400);
    assert_eq!(body["error"]["code"], "invalid_request");
    let (status, body) = request(
        address,
        "POST",
        "/v1/recall",
        Some("test-token"),
        &json!({"harness":"h","project":"p","session":"s","message":"unrelated zyxwvutsrqponmlkjihgfedcba"}).to_string(),
    )
    .await;
    assert_eq!(status, 200);
    assert!(body["recall"].is_null());
    let (status, body) = request(
        address,
        "POST",
        "/v1/recall",
        Some("test-token"),
        &json!({"harness":"h","project":"p","session":"s","message":"  "}).to_string(),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(body["error"]["code"], "invalid_request");
    let (status, body) = request(
        address,
        "GET",
        "/v1/digest?harness=h&project=p&session=s&budget=bad",
        Some("test-token"),
        "",
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(body["error"]["code"], "invalid_request");
    let (status, body) = request(address, "GET", "/missing", Some("test-token"), "").await;
    assert_eq!(status, 404);
    assert_eq!(body["error"]["code"], "not_found");
    assert_eq!(call("GET", "/v1/stats?harness=h", json!(null)).await.0, 200);
    let parent = json!({
        "harness":"h","project":"p","session":"parent","items":[
            {"source_id":"a","ts":"2026-11-18T10:00:00Z","role":"user","text":"Please fix unique_identifier"},
            {"source_id":"b","ts":"2026-11-18T10:00:01Z","role":"tool","tool":{"name":"edit","input":{"filePath":"src/example.rs"},"output":"","ok":true}}
        ]
    });
    assert_eq!(call("POST", "/v1/ingest", parent).await.1["segments"], 2);
    let link = json!({"harness":"h","project":"p","session":"child","parent":"parent","title":"first","retention":"keep"});
    let (status, linked) = call("PUT", "/v1/sessions", link).await;
    assert_eq!(status, 200);
    let created = linked["created"].clone();
    let merged = call(
        "PUT",
        "/v1/sessions",
        json!({"harness":"h","project":"p","session":"child","title":"second"}),
    )
    .await
    .1;
    assert_eq!(merged["parent"], "parent");
    assert_eq!(merged["retention"], "keep");
    assert_eq!(merged["created"], created);
    let (status, cycle) = call(
        "PUT",
        "/v1/sessions",
        json!({"harness":"h","project":"p","session":"parent","parent":"child"}),
    )
    .await;
    assert_eq!(status, 409);
    assert_eq!(cycle["error"]["code"], "cycle");
    let lineage = call("GET", "/v1/sessions/h/child/lineage", json!(null))
        .await
        .1;
    assert_eq!(
        lineage["lineage"],
        json!([{"harness":"h","session":"child"}, {"harness":"h","session":"parent"}])
    );
    let search = json!({"harness":"h","project":"p","session":"child","query":"unique_identifier","scope":"lineage"});
    let hits = call("POST", "/v1/search", search.clone()).await.1;
    assert!(
        hits["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["session"] == "parent"
                && hit["text"].as_str().unwrap().contains("unique_identifier"))
    );
    let mut session_search = search;
    session_search["scope"] = json!("session");
    assert_eq!(
        call("POST", "/v1/search", session_search).await.1["hits"],
        json!([])
    );
    let digest = call(
        "GET",
        "/v1/digest?harness=h&project=p&session=child",
        json!(null),
    )
    .await
    .1;
    assert!(
        digest["text"]
            .as_str()
            .unwrap()
            .contains("Please fix unique_identifier")
    );
    assert!(digest["text"].as_str().unwrap().contains("src/example.rs"));
    let child = json!({"harness":"h","project":"p","session":"child","items":[{"source_id":"c","ts":"2026-11-18T10:00:02Z","role":"user","text":"child request"}]});
    assert_eq!(call("POST", "/v1/ingest", child).await.1["segments"], 1);
    let stats = call("GET", "/v1/stats?harness=h&project=p", json!(null))
        .await
        .1;
    assert_eq!(stats["total"], 3);
    assert_eq!(stats["by_kind"]["user_request"], 2);
    assert_eq!(stats["by_kind"]["file_change"], 1);
    let forgotten = call(
        "POST",
        "/v1/forget",
        json!({"harness":"h","session":"child","scope":"lineage"}),
    )
    .await
    .1;
    assert_eq!(forgotten["deleted"], 1);
    let sessions = call("GET", "/v1/sessions?harness=h&project=p", json!(null))
        .await
        .1;
    assert_eq!(sessions["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(sessions["sessions"][0]["session"], "parent");
    let stats = call("GET", "/v1/stats?harness=h", json!(null)).await.1;
    assert_eq!(stats["total"], 2);
    cross_harness_workflow(address, store).await;
    regression_workflow(address, store).await;
    continuation_slots_workflow(address, store).await;
    fork_cutoff_workflow(address).await;
    conditional_fork_workflow(address).await;
    release_workflow(address).await;
    stale_workflow(address, store).await;
}

async fn conditional_fork_workflow(address: &str) {
    let call = |method: &'static str, path: &'static str, body: Value| async move {
        request(address, method, path, Some("test-token"), &body.to_string()).await
    };
    let fork = json!({
        "harness":"codex","project":"conditional-fork","session":"conditional-child",
        "parent":"unknown-fork-parent","parent_harness":"codex",
        "parent_cutoff":"2026-11-20T10:00:00Z","parent_if_unset":true
    });
    let linked = call("PUT", "/v1/sessions", fork.clone()).await;
    assert_eq!(linked.0, 200);
    assert_eq!(linked.1["parent"], "unknown-fork-parent");
    assert_eq!(linked.1["parent_cutoff"], "2026-11-20T10:00:00Z");
    let repeated = call("PUT", "/v1/sessions", fork.clone()).await;
    assert_eq!(repeated.1["parent_cutoff"], linked.1["parent_cutoff"]);
    let mut without_cutoff = fork.clone();
    without_cutoff
        .as_object_mut()
        .unwrap()
        .remove("parent_cutoff");
    assert_eq!(
        call("PUT", "/v1/sessions", without_cutoff).await.1["parent_cutoff"],
        linked.1["parent_cutoff"]
    );
    assert_eq!(
        call(
            "PUT",
            "/v1/sessions",
            json!({"project":"conditional-fork","harness":"opencode","session":"conditional-claimed"})
        )
        .await
        .0,
        200
    );
    assert_eq!(
        call(
            "PUT",
            "/v1/continuations",
            json!({"project":"conditional-fork","parent_harness":"opencode","parent_session":"conditional-claimed"})
        )
        .await
        .0,
        200
    );
    let claim = call(
        "POST",
        "/v1/continuations/claim",
        json!({"project":"conditional-fork","harness":"codex","session":"conditional-child"}),
    )
    .await;
    assert_eq!(claim.1["claimed"], true);
    let mut update = fork;
    update["title"] = json!("updated");
    let preserved = call("PUT", "/v1/sessions", update).await;
    assert_eq!(preserved.0, 200);
    assert_eq!(preserved.1["parent"], "conditional-claimed");
    assert_eq!(preserved.1["parent_harness"], "opencode");
    assert!(preserved.1["parent_cutoff"].is_null());
    assert_eq!(preserved.1["title"], "updated");
}

async fn fork_cutoff_workflow(address: &str) {
    let call = |method: &'static str, path: &'static str, body: Value| async move {
        request(address, method, path, Some("test-token"), &body.to_string()).await
    };
    let parent = json!({
        "harness":"fork-test","project":"fork-project","session":"parent","items":[
            {"source_id":"before","ts":"2026-11-18T10:00:00Z","role":"user","text":"forkmarker before cutoff"},
            {"source_id":"equal","ts":"2026-11-18T10:01:00Z","role":"user","text":"forkmarker equal cutoff"},
            {"source_id":"after","ts":"2026-11-18T10:02:00Z","role":"user","text":"forkmarker after cutoff"}
        ]
    });
    assert_eq!(call("POST", "/v1/ingest", parent).await.0, 200);
    let link = json!({
        "harness":"fork-test","project":"fork-project","session":"child",
        "parent":"parent","parent_cutoff":"2026-11-18T10:01:00Z"
    });
    let linked = call("PUT", "/v1/sessions", link.clone()).await;
    assert_eq!(linked.0, 200);
    assert_eq!(linked.1["parent_cutoff"], "2026-11-18T10:01:00Z");
    let merged = call(
        "PUT",
        "/v1/sessions",
        json!({
            "harness":"fork-test","project":"fork-project","session":"child","title":"fork"
        }),
    )
    .await;
    assert_eq!(merged.1["parent_cutoff"], "2026-11-18T10:01:00Z");
    let search = |session: &str, scope: &str| {
        json!({
            "harness":"fork-test","project":"fork-project","session":session,
            "query":"forkmarker","scope":scope,"k":50
        })
    };
    let fork_hits = call("POST", "/v1/search", search("child", "lineage"))
        .await
        .1;
    let texts = fork_hits["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| hit["text"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(texts.contains(&"forkmarker before cutoff"));
    assert!(texts.contains(&"forkmarker equal cutoff"));
    assert!(!texts.contains(&"forkmarker after cutoff"));
    let parent_hits = call("POST", "/v1/search", search("parent", "session"))
        .await
        .1;
    assert!(
        parent_hits["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["text"] == "forkmarker after cutoff")
    );
    let digest = call(
        "GET",
        "/v1/digest?harness=fork-test&project=fork-project&session=child",
        json!(null),
    )
    .await
    .1;
    let text = digest["text"].as_str().unwrap();
    assert!(text.contains("forkmarker before cutoff"));
    assert!(text.contains("forkmarker equal cutoff"));
    assert!(!text.contains("forkmarker after cutoff"));
    for scope in ["project", "global"] {
        let hits = call("POST", "/v1/search", search("child", scope)).await.1;
        assert!(
            hits["hits"]
                .as_array()
                .unwrap()
                .iter()
                .any(|hit| hit["text"] == "forkmarker after cutoff")
        );
    }
    let nested = call(
        "PUT",
        "/v1/sessions",
        json!({
            "harness":"fork-test","project":"fork-project","session":"nested","parent":"child",
            "parent_cutoff":"2026-11-18T10:00:30Z"
        }),
    )
    .await;
    assert_eq!(nested.0, 200);
    let nested_hits = call("POST", "/v1/search", search("nested", "lineage"))
        .await
        .1;
    assert!(
        nested_hits["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["text"] == "forkmarker before cutoff")
    );
    assert!(
        !nested_hits["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["text"] == "forkmarker equal cutoff")
    );
    let child_ingest = call("POST", "/v1/ingest", json!({
        "harness":"fork-test","project":"fork-project","session":"child","items":[
            {"source_id":"own","ts":"2026-11-18T10:03:00Z","role":"user","text":"forkmarker after cutoff"}
        ]
    })).await;
    assert_eq!(child_ingest.1["segments"], 1);
    assert_eq!(child_ingest.1["duplicates"], 0);
    let relinked = call(
        "PUT",
        "/v1/sessions",
        json!({
            "harness":"fork-test","project":"fork-project","session":"child","parent":"parent"
        }),
    )
    .await;
    assert!(relinked.1["parent_cutoff"].is_null());
    assert_eq!(call("PUT", "/v1/sessions", link).await.0, 200);
    assert_eq!(
        call(
            "PUT",
            "/v1/continuations",
            json!({
                "project":"fork-project","parent_harness":"fork-test","parent_session":"parent"
            })
        )
        .await
        .0,
        200
    );
    let claim = call(
        "POST",
        "/v1/continuations/claim",
        json!({
            "project":"fork-project","harness":"fork-test","session":"child"
        }),
    )
    .await;
    assert_eq!(claim.1["claimed"], true);
    assert!(
        claim.1["digest"]
            .as_str()
            .unwrap()
            .contains("forkmarker after cutoff")
    );
    let record = call(
        "GET",
        "/v1/sessions?harness=fork-test&project=fork-project",
        json!(null),
    )
    .await
    .1;
    assert!(
        record["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|record| record["session"] == "child")
            .unwrap()["parent_cutoff"]
            .is_null()
    );
}

async fn stale_workflow(address: &str, store: &Store) {
    use chrono::{Duration, Utc};

    let call = |method: &'static str, path: &'static str, body: Value| async move {
        request(address, method, path, Some("test-token"), &body.to_string()).await
    };
    let project = "stale-project";
    for session in [
        json!({"harness":"h","project":project,"session":"stale-parent"}),
        json!({"harness":"other","project":project,"session":"stale-child","parent":"stale-parent","parent_harness":"h"}),
        json!({"harness":"h","project":project,"session":"kept","retention":"keep"}),
        json!({"harness":"h","project":project,"session":"pending"}),
        json!({"harness":"h","project":project,"session":"active-parent"}),
        json!({"harness":"other","project":project,"session":"active-child","parent":"active-parent","parent_harness":"h"}),
    ] {
        assert_eq!(call("PUT", "/v1/sessions", session).await.0, 200);
    }
    for (harness, session) in [
        ("h", "stale-parent"),
        ("other", "stale-child"),
        ("h", "kept"),
        ("h", "pending"),
        ("h", "active-parent"),
    ] {
        let mut record = store.get_session(harness, session).await.unwrap().unwrap();
        record.last_active_at = Some(Utc::now() - Duration::days(8));
        store.upsert_session(record).await.unwrap();
    }
    assert_eq!(
        call(
            "PUT",
            "/v1/continuations",
            json!({
                "project":project,"parent_harness":"h","parent_session":"pending"
            })
        )
        .await
        .0,
        200
    );
    let dry = call(
        "POST",
        "/v1/maintenance/sweep",
        json!({"project":project,"dry_run":true}),
    )
    .await;
    assert_eq!(dry.0, 200);
    assert_eq!(dry.1["stale"].as_array().unwrap().len(), 2);
    assert_eq!(dry.1["removed"], json!([]));
    assert!(
        store
            .get_session("h", "stale-parent")
            .await
            .unwrap()
            .unwrap()
            .deleted_at
            .is_none()
    );
    let sweep = call("POST", "/v1/maintenance/sweep", json!({"project":project})).await;
    assert_eq!(sweep.0, 200);
    assert_eq!(
        sweep.1["removed"],
        json!([
            {"harness":"other","session":"stale-child"},
            {"harness":"h","session":"stale-parent"}
        ])
    );
    assert_eq!(
        store
            .get_session("h", "stale-parent")
            .await
            .unwrap()
            .unwrap()
            .deleted_reason
            .as_deref(),
        Some("stale")
    );
    for session in ["kept", "pending", "active-parent"] {
        assert!(
            store
                .get_session("h", session)
                .await
                .unwrap()
                .unwrap()
                .deleted_at
                .is_none()
        );
    }
    let mut backfill = store.get_session("h", "kept").await.unwrap().unwrap();
    backfill.last_active_at = None;
    store.upsert_session(backfill).await.unwrap();
    let now = Utc::now();
    assert_eq!(backfill_activity(store, now).await.unwrap(), 1);
    assert_eq!(backfill_activity(store, now).await.unwrap(), 0);
    assert_eq!(
        store
            .get_session("h", "kept")
            .await
            .unwrap()
            .unwrap()
            .last_active_at,
        Some(now)
    );
    let old = Utc::now() - Duration::hours(1);
    let mut active = store
        .get_session("other", "active-child")
        .await
        .unwrap()
        .unwrap();
    active.last_active_at = Some(old);
    store.upsert_session(active).await.unwrap();
    assert_eq!(call("POST", "/v1/search", json!({
        "harness":"other","project":project,"session":"active-child","query":"anything","kinds":[]
    })).await.0, 200);
    let after_search = store
        .get_session("other", "active-child")
        .await
        .unwrap()
        .unwrap()
        .last_active_at
        .unwrap();
    assert!(after_search > old);
    assert_eq!(
        call(
            "POST",
            "/v1/ingest",
            json!({
                "harness":"other","project":project,"session":"active-child","items":[]
            })
        )
        .await
        .0,
        200
    );
    assert_eq!(
        store
            .get_session("other", "active-child")
            .await
            .unwrap()
            .unwrap()
            .last_active_at,
        Some(after_search)
    );
    let mut active = store
        .get_session("other", "active-child")
        .await
        .unwrap()
        .unwrap();
    active.last_active_at = Some(old);
    store.upsert_session(active).await.unwrap();
    assert_eq!(
        call(
            "POST",
            "/v1/ingest",
            json!({
                "harness":"other","project":project,"session":"active-child","items":[]
            })
        )
        .await
        .0,
        200
    );
    assert!(
        store
            .get_session("other", "active-child")
            .await
            .unwrap()
            .unwrap()
            .last_active_at
            .unwrap()
            > old
    );
    assert_eq!(
        call(
            "POST",
            "/v1/continuations/claim",
            json!({
                "project":project,"harness":"new","session":"claimant"
            })
        )
        .await
        .1["claimed"],
        true
    );
    assert!(
        store
            .get_session("new", "claimant")
            .await
            .unwrap()
            .unwrap()
            .last_active_at
            .is_some()
    );
}

async fn release_workflow(address: &str) {
    let call = |method: &'static str, path: &'static str, body: Value| async move {
        request(address, method, path, Some("test-token"), &body.to_string()).await
    };
    let parent = json!({"harness":"opencode","project":"gc-project","session":"parent"});
    let child = json!({"harness":"codex","project":"gc-project","session":"child","parent":"parent","parent_harness":"opencode","require_parent":true});
    assert_eq!(call("PUT", "/v1/sessions", parent.clone()).await.0, 200);
    assert_eq!(call("PUT", "/v1/sessions", child).await.0, 200);
    let ingest = json!({"harness":"opencode","project":"gc-project","session":"parent","items":[{"source_id":"item","ts":"2026-11-18T10:00:00Z","role":"user","text":"unique parent memory"}]});
    assert_eq!(call("POST", "/v1/ingest", ingest.clone()).await.0, 200);
    let release = call("POST", "/v1/sessions/release", json!({"harness":"opencode","project":"gc-project","session":"parent","reason":"test-reason"})).await;
    assert_eq!(release.1["released"], true);
    assert_eq!(release.1["removed"], json!([]));
    let deleted = request(
        address,
        "GET",
        "/v1/sessions?harness=opencode&project=gc-project&include_deleted=true",
        Some("test-token"),
        "",
    )
    .await;
    assert_eq!(deleted.1["sessions"][0]["deleted_reason"], "test-reason");
    let digest = request(
        address,
        "GET",
        "/v1/digest?harness=codex&project=gc-project&session=child",
        Some("test-token"),
        "",
    )
    .await;
    assert!(
        digest.1["text"]
            .as_str()
            .unwrap()
            .contains("unique parent memory")
    );
    let list = request(
        address,
        "GET",
        "/v1/sessions?harness=opencode&project=gc-project",
        Some("test-token"),
        "",
    )
    .await;
    assert_eq!(list.1["sessions"], json!([]));
    let update = call(
        "PUT",
        "/v1/sessions",
        json!({"harness":"opencode","project":"gc-project","session":"parent","title":"changed"}),
    )
    .await;
    assert!(update.1["title"].is_null());
    assert_eq!(call("POST", "/v1/ingest", ingest).await.1["segments"], 0);
    let strict = call("PUT", "/v1/sessions", json!({"harness":"opencode","project":"gc-project","session":"fork","parent":"parent","require_parent":true})).await;
    assert_eq!(strict.0, 409);
    assert_eq!(strict.1["error"]["code"], "parent_unavailable");
    let continuation = call(
        "PUT",
        "/v1/continuations",
        json!({"project":"gc-project","parent_harness":"opencode","parent_session":"parent"}),
    )
    .await;
    assert_eq!(continuation.1["error"]["code"], "parent_deleted");
    let search = call("POST", "/v1/search", json!({"harness":"codex","project":"gc-project","session":"child","query":"unique parent memory","scope":"project"})).await;
    assert_eq!(search.1["hits"], json!([]));
    let forget = call(
        "POST",
        "/v1/forget",
        json!({"harness":"codex","project":"gc-project","session":"child","scope":"session"}),
    )
    .await;
    assert_eq!(forget.0, 200);
    let list = request(
        address,
        "GET",
        "/v1/sessions?harness=opencode&project=gc-project&include_deleted=true",
        Some("test-token"),
        "",
    )
    .await;
    assert!(list.1["sessions"][0]["collected_at"].is_string());
}

async fn regression_workflow(address: &str, store: &Store) {
    use chrono::Utc;
    use memento_core::{lineage::SessionKey, protocol::ContinuationRecord};

    let call = |method: &'static str, path: &'static str, body: Value| async move {
        request(address, method, path, Some("test-token"), &body.to_string()).await
    };
    assert_eq!(
        call(
            "PUT",
            "/v1/sessions",
            json!({"harness":"reg","project":"one","session":"parent"})
        )
        .await
        .0,
        200
    );
    let invalid_link = call(
        "PUT",
        "/v1/sessions",
        json!({"harness":"reg","project":"two","session":"child","parent":"parent"}),
    )
    .await;
    assert_eq!(
        (invalid_link.0, &invalid_link.1["error"]["code"]),
        (409, &json!("cross_project"))
    );
    let changed_project = call(
        "PUT",
        "/v1/sessions",
        json!({"harness":"reg","project":"two","session":"parent"}),
    )
    .await;
    assert_eq!(changed_project.1["error"]["code"], "cross_project");
    let invalid_pending = call(
        "PUT",
        "/v1/continuations",
        json!({"project":"two","parent_harness":"reg","parent_session":"parent"}),
    )
    .await;
    assert_eq!(
        (invalid_pending.0, &invalid_pending.1["error"]["code"]),
        (409, &json!("cross_project"))
    );
    store
        .upsert_continuation(ContinuationRecord {
            project: "two".into(),
            parent_harness: "reg".into(),
            parent_session: "parent".into(),
            target_harness: None,
            created: Utc::now(),
            claimed_by: None,
            claimed_at: None,
        })
        .await
        .unwrap();
    let invalid_claim = call(
        "POST",
        "/v1/continuations/claim",
        json!({"project":"two","harness":"reg","session":"child"}),
    )
    .await;
    assert_eq!(
        (invalid_claim.0, &invalid_claim.1["error"]["code"]),
        (409, &json!("cross_project"))
    );
    assert_eq!(
        call(
            "PUT",
            "/v1/continuations",
            json!({"project":"one","parent_harness":"reg","parent_session":"parent"})
        )
        .await
        .0,
        200
    );
    let claim = json!({"project":"one","harness":"reg","session":"continuation"});
    let first = call("POST", "/v1/continuations/claim", claim.clone()).await;
    assert_eq!(first.1["claimed"], true);
    let retained = store
        .list_continuations("one")
        .await
        .unwrap()
        .pop()
        .unwrap()
        .1;
    assert_eq!(
        retained.claimed_by,
        Some(SessionKey {
            harness: "reg".into(),
            session: "continuation".into()
        })
    );
    assert!(retained.claimed_at.is_some());
    assert_eq!(
        call(
            "POST",
            "/v1/continuations/claim",
            json!({"project":"one","harness":"reg","session":"another"})
        )
        .await
        .1,
        json!({"claimed":false})
    );
    let content = |project: &str, session: &str, source: &str, text: &str| {
        json!({
            "harness":"reg", "project":project, "session":session,
            "items":[{"source_id":source,"ts":"2026-11-18T10:00:00Z","role":"user","text":text}]
        })
    };
    assert_eq!(
        call(
            "POST",
            "/v1/ingest",
            content("one", "parent", "fresh", "A newly added digest message")
        )
        .await
        .1["segments"],
        1
    );
    let repeated = call("POST", "/v1/continuations/claim", claim).await;
    assert_eq!(repeated.1["claimed"], true);
    assert!(
        repeated.1["digest"]
            .as_str()
            .unwrap()
            .contains("A newly added digest message")
    );

    let long = (0..500).map(|i| format!("word{i} ")).collect::<String>();
    assert!(
        call(
            "POST",
            "/v1/ingest",
            content("chunks", "s", "source", &long)
        )
        .await
        .1["segments"]
            .as_u64()
            .unwrap()
            > 1
    );
    assert_eq!(
        call(
            "POST",
            "/v1/ingest",
            content("chunks", "s", "source", "short replacement words here")
        )
        .await
        .1["segments"],
        1
    );
    let chunks = store
        .scroll_segments(&mementod::store::ScopeFilter {
            project: Some("chunks".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].text, "short replacement words here");
    let phrase = "The quick brown fox jumps over the lazy dog today";
    assert_eq!(
        call(
            "POST",
            "/v1/ingest",
            content("dedupe", "dedupe-session", "first", phrase)
        )
        .await
        .1["segments"],
        1
    );
    let unlinked = call(
        "POST",
        "/v1/ingest",
        content("dedupe", "unlinked", "unlinked-source", phrase),
    )
    .await;
    assert_eq!(unlinked.0, 200);
    assert_eq!(unlinked.1["segments"], 1);
    assert_eq!(unlinked.1["duplicates"], 0);
    let unlinked_digest = call(
        "GET",
        "/v1/digest?harness=reg&project=dedupe&session=unlinked",
        json!(null),
    )
    .await;
    assert!(unlinked_digest.1["text"].as_str().unwrap().contains(phrase));
    assert_eq!(
        call(
            "PUT",
            "/v1/sessions",
            json!({"harness":"other","project":"dedupe","session":"echo-child","parent_harness":"reg","parent":"dedupe-session"})
        )
        .await
        .0,
        200
    );
    let echo = json!({"harness":"other","project":"dedupe","session":"echo-child","items":[
        {"source_id":"echo","ts":"2026-11-18T10:00:00Z","role":"user","text":phrase}
    ]});
    let child_echo = call("POST", "/v1/ingest", echo).await;
    assert_eq!(child_echo.0, 200);
    assert_eq!(child_echo.1["segments"], 0);
    assert_eq!(child_echo.1["duplicates"], 1);
    for scope in ["session", "lineage"] {
        let search = call(
            "POST",
            "/v1/search",
            json!({"harness":"reg","project":"other-project","session":"unlinked","query":phrase,"scope":scope}),
        )
        .await;
        assert_eq!(search.0, 200);
        assert_eq!(search.1["hits"], json!([]));
        let forgotten = call(
            "POST",
            "/v1/forget",
            json!({"harness":"reg","project":"other-project","session":"unlinked","scope":scope}),
        )
        .await;
        assert_eq!(forgotten.0, 200);
        assert_eq!(forgotten.1["deleted"], 0);
    }
    assert!(
        store
            .get_session("reg", "unlinked")
            .await
            .unwrap()
            .is_some()
    );
    let unlinked_digest = call(
        "GET",
        "/v1/digest?harness=reg&project=dedupe&session=unlinked",
        json!(null),
    )
    .await;
    assert!(unlinked_digest.1["text"].as_str().unwrap().contains(phrase));
    let assistant = json!({"harness":"reg","project":"dedupe","session":"dedupe-session","items":[
        {"source_id":"assistant","ts":"2026-11-18T10:00:00Z","role":"assistant","kind_hint":"decision","text":phrase}
    ]});
    let user_decision = json!({"harness":"reg","project":"dedupe","session":"dedupe-session","items":[
        {"source_id":"user-decision","ts":"2026-11-18T10:00:00Z","role":"user","kind_hint":"decision","text":phrase}
    ]});
    assert_eq!(call("POST", "/v1/ingest", assistant).await.1["segments"], 1);
    assert_eq!(
        call("POST", "/v1/ingest", user_decision).await.1["segments"],
        1
    );
    let duplicate = call(
        "POST",
        "/v1/ingest",
        content("dedupe", "dedupe-session", "second", phrase),
    )
    .await
    .1;
    assert_eq!(duplicate["segments"], 0);
    assert_eq!(duplicate["duplicates"], 1);
    assert_eq!(
        call(
            "POST",
            "/v1/ingest",
            content("dedupe", "dedupe-session", "first", phrase)
        )
        .await
        .1["segments"],
        1
    );
    assert_eq!(
        call(
            "POST",
            "/v1/ingest",
            content("another-project", "s2", "third", phrase)
        )
        .await
        .1["segments"],
        1
    );
    let tool = json!({"harness":"reg","project":"dedupe","session":"dedupe-session","items":[
        {"source_id":"tool1","ts":"2026-11-18T10:00:00Z","role":"tool","tool":{"name":"read","input":{"path":"same"},"ok":true}},
        {"source_id":"tool2","ts":"2026-11-18T10:00:00Z","role":"tool","tool":{"name":"read","input":{"path":"same"},"ok":true}}
    ]});
    assert_eq!(call("POST", "/v1/ingest", tool).await.1["segments"], 2);
}

async fn cross_harness_workflow(address: &str, store: &Store) {
    use chrono::{Duration, Utc};
    use memento_core::protocol::ContinuationRecord;

    let call = |method: &'static str, path: &'static str, body: Value| async move {
        request(address, method, path, Some("test-token"), &body.to_string()).await
    };
    let ingest = |harness: &str, project: &str, session: &str, text: &str| {
        json!({
            "harness": harness, "project": project, "session": session,
            "items": [{"source_id":"same","ts":"2026-11-18T10:00:00Z","role":"user","text":text}]
        })
    };
    assert_eq!(
        call(
            "POST",
            "/v1/ingest",
            ingest("opencode", "cross", "same", "crossparent unique_marker")
        )
        .await
        .0,
        200
    );
    assert_eq!(
        call(
            "POST",
            "/v1/ingest",
            ingest("claude-code", "cross", "same", "crosschild unique_marker")
        )
        .await
        .0,
        200
    );
    assert_eq!(
        call(
            "POST",
            "/v1/ingest",
            ingest("codex", "other", "other", "global_marker unique_marker")
        )
        .await
        .0,
        200
    );
    let linked = call(
        "PUT",
        "/v1/sessions",
        json!({
            "harness":"claude-code","project":"cross","session":"same",
            "parent_harness":"opencode","parent":"same"
        }),
    )
    .await;
    assert_eq!(linked.0, 200);
    assert_eq!(linked.1["parent_harness"], "opencode");
    let merged = call(
        "PUT",
        "/v1/sessions",
        json!({
            "harness":"claude-code","project":"cross","session":"same","title":"kept"
        }),
    )
    .await;
    assert_eq!(merged.1["parent_harness"], "opencode");
    assert_eq!(
        call(
            "PUT",
            "/v1/sessions",
            json!({
                "harness":"opencode","project":"cross","session":"same",
                "parent_harness":"claude-code","parent":"same"
            })
        )
        .await
        .0,
        409
    );
    let lineage = call("GET", "/v1/sessions/claude-code/same/lineage", json!(null))
        .await
        .1;
    assert_eq!(
        lineage["lineage"],
        json!([
            {"harness":"claude-code","session":"same"},
            {"harness":"opencode","session":"same"}
        ])
    );
    let search = |scope| json!({"harness":"claude-code","project":"cross","session":"same","query":"unique_marker","scope":scope});
    let lineage_hits = call("POST", "/v1/search", search("lineage")).await.1;
    assert_eq!(lineage_hits["hits"].as_array().unwrap().len(), 2);
    assert!(
        lineage_hits["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["text"].as_str().unwrap().contains("crossparent"))
    );
    assert_eq!(
        call("POST", "/v1/search", search("session")).await.1["hits"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        call(
            "POST",
            "/v1/ingest",
            ingest("opencode", "cross", "other", "decoy unique_marker")
        )
        .await
        .0,
        200
    );
    assert_eq!(
        call(
            "POST",
            "/v1/ingest",
            ingest("codex", "cross", "same", "decoy unique_marker")
        )
        .await
        .0,
        200
    );
    assert_eq!(
        call("POST", "/v1/search", search("lineage")).await.1["hits"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        call("POST", "/v1/search", search("project")).await.1["hits"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert_eq!(
        call("POST", "/v1/search", search("global")).await.1["hits"]
            .as_array()
            .unwrap()
            .len(),
        7
    );
    let project_hits = call(
        "POST",
        "/v1/search",
        json!({"harness":"","project":"cross","session":"","query":"unique_marker","scope":"project"}),
    )
    .await;
    assert_eq!(project_hits.0, 200);
    assert_eq!(project_hits.1["hits"].as_array().unwrap().len(), 4);
    assert!(
        project_hits.1["hits"]
            .as_array()
            .unwrap()
            .iter()
            .all(|hit| {
                hit["harness"]
                    .as_str()
                    .is_some_and(|harness| !harness.is_empty())
                    && hit["session"]
                        .as_str()
                        .is_some_and(|session| !session.is_empty())
            })
    );
    assert_eq!(
        call(
            "POST",
            "/v1/search",
            json!({"harness":"","project":"cross","session":"","query":"unique_marker","scope":"global"})
        )
        .await
        .1["hits"]
            .as_array()
            .unwrap()
            .len(),
        7
    );
    for scope in ["session", "lineage"] {
        assert_eq!(
            call(
                "POST",
                "/v1/search",
                json!({"harness":"","project":"cross","session":"","query":"unique_marker","scope":scope})
            )
            .await
            .0,
            400
        );
    }
    assert_eq!(
        call("GET", "/v1/sessions?project=cross", json!(null))
            .await
            .1["sessions"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert_eq!(
        call("GET", "/v1/stats?project=cross", json!(null)).await.1["total"],
        4
    );
    assert_eq!(
        call("GET", "/v1/stats?project=cross&session=same", json!(null))
            .await
            .1["total"],
        3
    );
    assert_eq!(
        call(
            "GET",
            "/v1/stats?harness=opencode&project=cross&session=same",
            json!(null)
        )
        .await
        .1["total"],
        1
    );
    let digest = call(
        "GET",
        "/v1/digest?harness=claude-code&project=cross&session=same",
        json!(null),
    )
    .await
    .1;
    let text = digest["text"].as_str().unwrap();
    assert!(text.contains("claude-code/same <- opencode/same"));
    assert!(text.contains("crossparent") && text.contains("crosschild"));

    assert_eq!(
        call(
            "PUT",
            "/v1/continuations",
            json!({"project":"cross","parent_harness":"none","parent_session":"missing"})
        )
        .await
        .0,
        404
    );
    let pending = json!({"project":"cross","parent_harness":"opencode","parent_session":"same","target_harness":"codex"});
    assert_eq!(
        call("PUT", "/v1/continuations", pending.clone()).await.0,
        200
    );
    assert_eq!(
        call(
            "POST",
            "/v1/continuations/claim",
            json!({"project":"cross","harness":"claude-code","session":"new"})
        )
        .await
        .1,
        json!({"claimed":false})
    );
    let claimed = call(
        "POST",
        "/v1/continuations/claim",
        json!({"project":"cross","harness":"codex","session":"new"}),
    )
    .await;
    assert_eq!(claimed.0, 200);
    assert_eq!(claimed.1["claimed"], true);
    assert_eq!(claimed.1["parent_harness"], "opencode");
    assert_eq!(claimed.1["parent"], "same");
    assert!(
        claimed.1["digest"]
            .as_str()
            .unwrap()
            .contains("crossparent")
    );
    assert_eq!(
        call(
            "POST",
            "/v1/continuations/claim",
            json!({"project":"cross","harness":"codex","session":"new"})
        )
        .await
        .1["claimed"],
        true
    );
    assert_eq!(call("PUT", "/v1/continuations", json!({"project":"cross","parent_harness":"opencode","parent_session":"same","target_harness":"claude-code"})).await.0, 200);
    assert_eq!(
        call("PUT", "/v1/continuations", pending.clone()).await.0,
        200
    );
    let (first, second) = tokio::join!(
        call(
            "POST",
            "/v1/continuations/claim",
            json!({"project":"cross","harness":"codex","session":"race1"})
        ),
        call(
            "POST",
            "/v1/continuations/claim",
            json!({"project":"cross","harness":"codex","session":"race2"})
        )
    );
    assert_eq!(
        usize::from(first.1["claimed"] == true) + usize::from(second.1["claimed"] == true),
        1
    );
    store
        .upsert_continuation(ContinuationRecord {
            project: "cross".into(),
            parent_harness: "opencode".into(),
            parent_session: "same".into(),
            target_harness: None,
            created: Utc::now() - Duration::hours(25),
            claimed_by: None,
            claimed_at: None,
        })
        .await
        .unwrap();
    assert_eq!(
        call(
            "POST",
            "/v1/continuations/claim",
            json!({"project":"cross","harness":"codex","session":"expired"})
        )
        .await
        .1,
        json!({"claimed":false})
    );
    assert!(
        store
            .list_continuations("cross")
            .await
            .unwrap()
            .iter()
            .all(|(_, record)| record.target_harness.is_some())
    );

    assert_eq!(
        call(
            "PUT",
            "/v1/continuations",
            json!({"project":"cross","parent_harness":"claude-code","parent_session":"same"})
        )
        .await
        .0,
        200
    );
    assert_eq!(
        call(
            "POST",
            "/v1/continuations/claim",
            json!({"project":"cross","harness":"opencode","session":"same"})
        )
        .await
        .0,
        409
    );
    assert!(
        store
            .list_continuations("cross")
            .await
            .unwrap()
            .iter()
            .any(|(_, record)| record.target_harness.is_none())
    );

    let preview = call(
        "POST",
        "/v1/forget",
        json!({"harness":"claude-code","session":"same","scope":"lineage","dry_run":true}),
    )
    .await
    .1;
    assert_eq!(preview["deleted"], 0);
    assert_eq!(preview["would_delete"], 1);
    assert!(
        preview["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|session| { session["harness"] == "claude-code" && session["session"] == "same" })
    );
    assert!(
        store
            .get_session("claude-code", "same")
            .await
            .unwrap()
            .is_some()
    );

    let forgotten = call(
        "POST",
        "/v1/forget",
        json!({"harness":"claude-code","session":"same","scope":"lineage"}),
    )
    .await
    .1;
    assert_eq!(forgotten["deleted"], 1);
    assert!(
        store
            .get_session("opencode", "same")
            .await
            .unwrap()
            .is_some()
    );
    assert!(store.get_session("codex", "new").await.unwrap().is_some());
    assert!(
        store
            .get_session("claude-code", "same")
            .await
            .unwrap()
            .is_none()
    );
    let forgotten = call(
        "POST",
        "/v1/forget",
        json!({"harness":"opencode","session":"same","scope":"lineage"}),
    )
    .await
    .1;
    assert_eq!(forgotten["deleted"], 1);
    assert!(store.get_session("codex", "new").await.unwrap().is_none());
    assert!(store.get_session("codex", "other").await.unwrap().is_some());
}

async fn continuation_slots_workflow(address: &str, store: &Store) {
    use chrono::{Duration, Utc};
    use memento_core::protocol::ContinuationRecord;

    let call = |method: &'static str, path: &'static str, body: Value| async move {
        request(address, method, path, Some("test-token"), &body.to_string()).await
    };
    for session in ["parent-a", "parent-b"] {
        assert_eq!(
            call(
                "PUT",
                "/v1/sessions",
                json!({"harness":"opencode","project":"slots","session":session})
            )
            .await
            .0,
            200
        );
    }
    let pending = |parent, target: Option<&str>| json!({"project":"slots","parent_harness":"opencode","parent_session":parent,"target_harness":target});
    let claim = |harness, session| json!({"project":"slots","harness":harness,"session":session});
    for target in ["claude-code", "codex"] {
        assert_eq!(
            call(
                "PUT",
                "/v1/continuations",
                pending("parent-a", Some(target))
            )
            .await
            .0,
            200
        );
    }
    assert_eq!(
        call(
            "PUT",
            "/v1/continuations",
            pending("parent-b", Some("codex"))
        )
        .await
        .0,
        200
    );
    for (harness, parent) in [("claude-code", "parent-a"), ("codex", "parent-b")] {
        let response = call("POST", "/v1/continuations/claim", claim(harness, "first")).await;
        assert_eq!(response.1["claimed"], true);
        assert_eq!(response.1["parent"], parent);
    }
    assert_eq!(
        call("PUT", "/v1/continuations", pending("parent-a", None))
            .await
            .0,
        200
    );
    let fallback = call(
        "POST",
        "/v1/continuations/claim",
        claim("codex", "fallback"),
    )
    .await;
    assert_eq!(fallback.1["claimed"], true);
    assert_eq!(fallback.1["parent"], "parent-a");
    assert_eq!(
        call(
            "PUT",
            "/v1/continuations",
            pending("parent-b", Some("codex"))
        )
        .await
        .0,
        200
    );
    let repeated = call(
        "POST",
        "/v1/continuations/claim",
        claim("codex", "fallback"),
    )
    .await;
    assert_eq!(repeated.1["parent"], "parent-a");
    assert_eq!(
        call("PUT", "/v1/continuations", pending("parent-a", None))
            .await
            .0,
        200
    );
    let preferred = call(
        "POST",
        "/v1/continuations/claim",
        claim("codex", "preferred"),
    )
    .await;
    assert_eq!(preferred.1["parent"], "parent-b");
    let fallback = call(
        "POST",
        "/v1/continuations/claim",
        claim("claude-code", "fallback"),
    )
    .await;
    assert_eq!(fallback.1["parent"], "parent-a");

    store
        .upsert_continuation(ContinuationRecord {
            project: "slots".into(),
            parent_harness: "opencode".into(),
            parent_session: "parent-b".into(),
            target_harness: Some("codex".into()),
            created: Utc::now() - Duration::hours(25),
            claimed_by: None,
            claimed_at: None,
        })
        .await
        .unwrap();
    assert_eq!(
        call("PUT", "/v1/continuations", pending("parent-a", None))
            .await
            .0,
        200
    );
    let expired = call(
        "POST",
        "/v1/continuations/claim",
        claim("codex", "expired-target"),
    )
    .await;
    assert_eq!(expired.1["parent"], "parent-a");
    assert!(
        store
            .list_continuations("slots")
            .await
            .unwrap()
            .iter()
            .all(|(_, record)| record.target_harness.as_deref() != Some("codex"))
    );
    assert!(
        store
            .list_continuations("slots")
            .await
            .unwrap()
            .iter()
            .any(|(_, record)| record.target_harness.as_deref() == Some("claude-code"))
    );
    assert_eq!(
        call(
            "PUT",
            "/v1/continuations",
            pending("parent-a", Some("legacy"))
        )
        .await
        .0,
        200
    );
    assert_eq!(
        store
            .list_continuations("slots")
            .await
            .unwrap()
            .iter()
            .filter(|(_, record)| record.target_harness.as_deref() == Some("legacy"))
            .count(),
        1
    );
    assert_eq!(
        call(
            "POST",
            "/v1/continuations/claim",
            claim("legacy", "replacement")
        )
        .await
        .1["parent"],
        "parent-a"
    );
    assert_eq!(
        call(
            "POST",
            "/v1/forget",
            json!({"harness":"opencode","project":"slots","scope":"project"})
        )
        .await
        .0,
        200
    );
    assert!(store.list_continuations("slots").await.unwrap().is_empty());
}

fn key_test_config(address: std::net::SocketAddr) -> Config {
    Config {
        bind: address,
        sqlite_path: Default::default(),
        token: None,
        cache_dir: None,
        duplicate_cosine_threshold: 0.95,
        duplicate_jaccard_threshold: 0.8,
        possible_previous_threshold: memento_core::key::POSSIBLE_PREVIOUS_THRESHOLD,
        stale_secs: 0,
        stale_sweep_secs: 3600,
        idle_exit_secs: 0,
        lock_path: None,
    }
}

async fn note(
    address: &str,
    source: &str,
    ts: &str,
    kind: &str,
    key: Option<&str>,
    text: &str,
) -> (u16, Value) {
    let mut item = json!({
        "source_id": source, "ts": ts, "role": "assistant", "text": text, "kind_hint": kind
    });
    if let Some(key) = key {
        item["key"] = json!(key);
    }
    let body = json!({"harness":"h","project":"p","session":"notes","items":[item]});
    request(address, "POST", "/v1/ingest", None, &body.to_string()).await
}

async fn search(address: &str, query: &str, k: usize, kinds: Option<Value>) -> Vec<Value> {
    let mut body = json!({"harness":"h","project":"p","session":"notes","query":query,"scope":"project","k":k});
    if let Some(kinds) = kinds {
        body["kinds"] = kinds;
    }
    let (status, response) = request(address, "POST", "/v1/search", None, &body.to_string()).await;
    assert_eq!(status, 200);
    response["hits"].as_array().unwrap().clone()
}

async fn run_key_route_scenarios(address: &str) {
    let (status, error) = note(
        address,
        "bad",
        "2026-01-01T00:00:00Z",
        "decision",
        Some("bad$key"),
        "x",
    )
    .await;
    assert_eq!(
        (status, error["error"]["code"].as_str()),
        (400, Some("invalid_key"))
    );

    let (status, first) = note(
        address,
        "version",
        "2026-01-01T00:00:00Z",
        "decision",
        Some("release version"),
        "release version is 1.0",
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(first["keys"][0]["key"], "release.version");
    assert_eq!(first["keys"][0]["replaced"], 0);

    let (_, alpha) = note(
        address,
        "alpha",
        "2026-01-01T01:00:00Z",
        "decision",
        Some("Release_Codename"),
        "the release codename is Alpha for zebra planning",
    )
    .await;
    assert_eq!(alpha["keys"][0]["key"], "release.codename");
    assert_eq!(alpha["keys"][0]["replaced"], 0);
    assert_eq!(alpha["keys"][0]["similar"], json!(["release.version"]));

    let (_, beta) = note(
        address,
        "beta",
        "2026-01-01T02:00:00Z",
        "constraint",
        Some("release/codename"),
        "the release codename is Beta",
    )
    .await;
    assert_eq!(beta["keys"][0]["replaced"], 1);
    assert_eq!(
        beta["keys"][0]["replaced_preview"],
        "the release codename is Alpha for zebra planning"
    );
    assert_eq!(beta["keys"][0]["similar"], json!(["release.version"]));

    let (_, plain) = note(
        address,
        "plain",
        "2026-01-01T03:00:00Z",
        "decision",
        None,
        "unkeyed remark about codename",
    )
    .await;
    assert!(plain.get("keys").is_none());

    let hits = search(address, "release codename", 8, None).await;
    let beta_position = hits
        .iter()
        .position(|hit| hit["text"] == "the release codename is Beta")
        .unwrap();
    let alpha_position = hits
        .iter()
        .position(|hit| hit["text"].as_str().unwrap().contains("Alpha"))
        .unwrap();
    assert!(beta_position < alpha_position);
    assert_eq!(hits[beta_position]["key"], "release.codename");
    assert!(hits[beta_position].get("superseded").is_none());
    assert_eq!(hits[alpha_position]["superseded"], true);
    let version = hits
        .iter()
        .find(|hit| hit["key"] == "release.version")
        .unwrap();
    assert!(version.get("superseded").is_none());
    let unkeyed = hits
        .iter()
        .find(|hit| hit["text"] == "unkeyed remark about codename")
        .unwrap();
    assert!(unkeyed.get("key").is_none() && unkeyed.get("superseded").is_none());

    let historical = search(address, "zebra planning Alpha", 8, None).await;
    let old = historical
        .iter()
        .find(|hit| hit["text"].as_str().unwrap().contains("Alpha"))
        .unwrap();
    assert_eq!(old["superseded"], true);

    let promoted = search(address, "zebra", 4, Some(json!(["decision"]))).await;
    assert_eq!(promoted.len(), 4);
    assert_eq!(promoted[0]["text"], "the release codename is Beta");
    assert_eq!(promoted[0]["kind"], "constraint");
    assert!(promoted[0].get("superseded").is_none());
    assert_eq!(promoted[1]["superseded"], true);
    assert!(promoted[1]["text"].as_str().unwrap().contains("Alpha"));

    let truncated = search(address, "zebra", 1, Some(json!(["decision"]))).await;
    assert_eq!(truncated.len(), 1);
    assert_eq!(truncated[0]["text"], "the release codename is Beta");

    let (status, digest) = request(
        address,
        "GET",
        "/v1/digest?harness=h&project=p&session=notes",
        None,
        "",
    )
    .await;
    assert_eq!(status, 200);
    let text = digest["text"].as_str().unwrap();
    assert!(text.contains("- [constraint] [key: release.codename] the release codename is Beta"));
    assert!(text.contains("- [decision] [key: release.version] release version is 1.0"));
    assert!(!text.contains("is Alpha"));
    assert!(text.contains("- [decision] unkeyed remark about codename"));

    let (_, restore) = note(
        address,
        "alpha-again",
        "2026-01-01T04:00:00Z",
        "decision",
        Some("release.codename"),
        "the release codename is Alpha for zebra planning",
    )
    .await;
    assert_eq!(restore["keys"][0]["replaced"], 2);
    assert_eq!(restore["segments"], 1);
    let hits = search(address, "release codename", 8, None).await;
    let current = hits.iter().find(|hit| {
        hit["source_id"].is_null()
            && hit["text"].as_str().unwrap().contains("Alpha")
            && hit.get("superseded").is_none()
    });
    assert!(current.is_some());
}

async fn user_message(address: &str, source: &str, ts: &str, text: &str) -> (u16, Value) {
    let item = json!({"source_id": source, "ts": ts, "role": "user", "text": text});
    let body = json!({"harness":"h","project":"p","session":"notes","items":[item]});
    request(address, "POST", "/v1/ingest", None, &body.to_string()).await
}

async fn run_decision_syntax_scenario(address: &str) {
    let (status, osprey) = user_message(
        address,
        "msg-osprey",
        "2026-02-01T00:00:00Z",
        "Let us plan the launch.\ndecision Mascot_Bird: Osprey\nKeep it short.",
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(osprey["segments"], 2);
    assert_eq!(osprey["keys"][0]["key"], "mascot.bird");
    assert_eq!(osprey["keys"][0]["replaced"], 0);

    let (_, falcon) = user_message(
        address,
        "msg-falcon",
        "2026-02-02T00:00:00Z",
        "- decision mascot.bird: Falcon",
    )
    .await;
    assert_eq!(falcon["segments"], 1);
    assert_eq!(falcon["keys"][0]["key"], "mascot.bird");
    assert_eq!(falcon["keys"][0]["replaced"], 1);
    assert_eq!(
        falcon["keys"][0]["replaced_preview"],
        "decision mascot.bird: Osprey"
    );

    let hits = search(address, "mascot bird", 8, None).await;
    let osprey_hit = hits
        .iter()
        .find(|hit| hit["text"] == "decision mascot.bird: Osprey")
        .unwrap();
    let falcon_hit = hits
        .iter()
        .find(|hit| hit["text"] == "decision mascot.bird: Falcon")
        .unwrap();
    assert_eq!(osprey_hit["superseded"], true);
    assert_eq!(falcon_hit["key"], "mascot.bird");
    assert!(falcon_hit.get("superseded").is_none());
    assert_eq!(falcon_hit["kind"], "decision");
    assert!(
        hits.iter()
            .all(|hit| !hit["text"].as_str().unwrap().contains("Osprey")
                || hit["superseded"] == true)
    );
    let remainder = hits
        .iter()
        .find(|hit| hit["text"] == "Let us plan the launch.\nKeep it short.");
    if let Some(remainder) = remainder {
        assert!(remainder.get("key").is_none());
    }
}

#[tokio::test]
async fn sqlite_keyed_notes_route_workflow() {
    let store = Arc::new(
        Store::sqlite(":memory:".into(), Arc::new(FakeEmbedder))
            .await
            .unwrap(),
    );
    store.ensure_schema().await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = router(AppState {
        store,
        config: key_test_config(address),
        policy: Default::default(),
        rerank: Default::default(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    run_key_route_scenarios(&address.to_string()).await;
    run_decision_syntax_scenario(&address.to_string()).await;
    run_possible_previous_scenario(&address.to_string()).await;
    server.abort();
}

#[tokio::test]
async fn search_puts_a_note_named_by_its_key_first_and_whole() {
    let store = Arc::new(
        Store::sqlite(":memory:".into(), Arc::new(FakeEmbedder))
            .await
            .unwrap(),
    );
    store.ensure_schema().await.unwrap();
    let config = key_test_config("127.0.0.1:0".parse().unwrap());
    let (address, server) = start_http_server(config, store).await;
    let long = (0..120)
        .map(|step| format!("Step {step} of the rollout is number {}.", step * 7))
        .collect::<Vec<_>>()
        .join(" ");
    for (source, hour, key, text) in [
        ("old", 0, Some("deploy.window"), "The earlier rollout rule."),
        ("new", 1, Some("deploy.window"), long.as_str()),
        ("other", 2, Some("deploy.window.owner"), "Ana owns it."),
        ("plain", 3, None, "zebra zebra zebra"),
    ] {
        let time = format!("2026-01-01T0{hour}:00:00Z");
        let (status, _) = note(&address, source, &time, "decision", key, text).await;
        assert_eq!(status, 200);
    }

    let hits = search(&address, "zebra, see Deploy.Window.", 3, None).await;
    assert_eq!(hits[0]["key"], "deploy.window");
    assert_eq!(hits[0]["text"], long);
    assert!(hits[0].get("superseded").is_none());
    let current = hits
        .iter()
        .filter(|hit| hit["key"] == "deploy.window" && hit.get("superseded").is_none());
    assert_eq!(current.count(), 1);

    let only = search(&address, "zebra deploy.window", 1, None).await;
    assert_eq!((only.len(), &only[0]["text"]), (1, &json!(long)));

    let longer_key = search(&address, "zebra deploy.window.owner", 1, None).await;
    assert_eq!(longer_key[0]["text"], "Ana owns it.");

    for (query, kinds) in [
        ("zebra zebra zebra deploy window", None),
        ("zebra zebra zebra deploy.window.old", None),
    ] {
        let hits = search(&address, query, 1, kinds).await;
        assert_eq!(hits[0]["text"], "zebra zebra zebra", "{query}");
    }
    let filtered = search(&address, "deploy.window", 5, Some(json!(["command"]))).await;
    assert!(filtered.is_empty());

    let body = json!({"harness":"h","project":"p","session":"elsewhere","query":"deploy.window","scope":"session","k":5});
    let (_, response) = request(&address, "POST", "/v1/search", None, &body.to_string()).await;
    assert_eq!(response["hits"], json!([]));
    server.abort();
}

#[tokio::test]
async fn possible_previous_uses_custom_similarity_threshold() {
    let store = Arc::new(
        Store::sqlite(":memory:".into(), Arc::new(FakeEmbedder))
            .await
            .unwrap(),
    );
    store.ensure_schema().await.unwrap();
    let mut config = key_test_config("127.0.0.1:0".parse().unwrap());
    config.possible_previous_threshold = -1.0;
    let (address, server) = start_http_server(config, store).await;

    note_in_project(
        &address,
        "custom-threshold",
        "n1",
        "2026-03-01T00:00:00Z",
        "deploy.window",
        "deploy window opens at nine every tuesday morning sharp",
    )
    .await;
    let second = note_in_project(
        &address,
        "custom-threshold",
        "n2",
        "2026-03-01T01:00:00Z",
        "mascot.bird",
        "falcon feathers glitter",
    )
    .await;

    assert_eq!(
        second["keys"][0]["possible_previous"]["key"],
        "deploy.window"
    );
    server.abort();
}

async fn note_in_project(
    address: &str,
    project: &str,
    source: &str,
    ts: &str,
    key: &str,
    text: &str,
) -> Value {
    let item = json!({
        "source_id": source, "ts": ts, "role": "assistant", "text": text,
        "kind_hint": "decision", "key": key
    });
    let body = json!({"harness":"h","project":project,"session":format!("session-{project}"),"items":[item]});
    let (status, response) = request(address, "POST", "/v1/ingest", None, &body.to_string()).await;
    assert_eq!(status, 200);
    response
}

#[tokio::test]
async fn search_explain_is_returned_only_when_requested() {
    let store = Arc::new(
        Store::sqlite(":memory:".into(), Arc::new(FakeEmbedder))
            .await
            .unwrap(),
    );
    store.ensure_schema().await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = router(AppState {
        store,
        config: key_test_config(address),
        policy: Default::default(),
        rerank: Default::default(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let address = address.to_string();
    let (status, _) = note(
        &address,
        "explain-1",
        "2026-01-01T00:00:00Z",
        "decision",
        None,
        "Release codename is Osprey.",
    )
    .await;
    assert_eq!(status, 200);
    let search_body = |explain: Option<bool>| {
        let mut body = json!({"harness":"h","project":"p","session":"notes","query":"codename","scope":"project","k":3});
        if let Some(explain) = explain {
            body["explain"] = json!(explain);
        }
        body.to_string()
    };
    let (status, explained) = request(
        &address,
        "POST",
        "/v1/search",
        None,
        &search_body(Some(true)),
    )
    .await;
    assert_eq!(status, 200);
    let explained_hits = explained["hits"].as_array().unwrap();
    assert!(!explained_hits.is_empty());
    let explanation = &explained_hits[0]["explain"];
    assert_eq!(explanation["final_score"], explained_hits[0]["score"]);
    assert!(explanation["question_factor"].is_number());
    let (status, plain) = request(&address, "POST", "/v1/search", None, &search_body(None)).await;
    assert_eq!(status, 200);
    assert!(plain["hits"][0].get("explain").is_none());
    server.abort();
}

async fn run_possible_previous_scenario(address: &str) {
    let first = note_in_project(
        address,
        "q",
        "n1",
        "2026-03-01T00:00:00Z",
        "deploy.window",
        "deploy window opens at nine every tuesday morning sharp",
    )
    .await;
    assert!(first["keys"][0].get("possible_previous").is_none());

    let unrelated = note_in_project(
        address,
        "q",
        "n2",
        "2026-03-01T01:00:00Z",
        "mascot.bird",
        "falcon feathers glitter",
    )
    .await;
    assert!(unrelated["keys"][0].get("possible_previous").is_none());

    let renamed = note_in_project(
        address,
        "q",
        "n3",
        "2026-03-01T02:00:00Z",
        "deployment.slot",
        "deploy window opens at ten every tuesday morning sharp",
    )
    .await;
    assert_eq!(
        renamed["keys"][0]["possible_previous"]["key"],
        "deploy.window"
    );
    assert_eq!(
        renamed["keys"][0]["possible_previous"]["preview"],
        "deploy window opens at nine every tuesday morning sharp"
    );

    let same_key = note_in_project(
        address,
        "q",
        "n4",
        "2026-03-01T03:00:00Z",
        "deploy.window",
        "deploy window opens at eleven every tuesday morning sharp",
    )
    .await;
    assert_eq!(same_key["keys"][0]["replaced"], 1);
    assert!(same_key["keys"][0].get("possible_previous").is_none());

    let replaced_away = note_in_project(
        address,
        "q",
        "n5",
        "2026-03-01T04:00:00Z",
        "deploy.window",
        "zebra quartz harbor",
    )
    .await;
    assert_eq!(replaced_away["keys"][0]["replaced"], 2);

    let near_superseded_only = note_in_project(
        address,
        "q",
        "n6",
        "2026-03-01T05:00:00Z",
        "release.freeze",
        "deploy window opens at nine every tuesday morning sharp today",
    )
    .await;
    let suggestion = &near_superseded_only["keys"][0]["possible_previous"];
    assert_ne!(suggestion["key"], "deploy.window");

    let other_project = note_in_project(
        address,
        "r",
        "n7",
        "2026-03-01T06:00:00Z",
        "deployment.slot",
        "deploy window opens at ten every tuesday morning sharp",
    )
    .await;
    assert!(other_project["keys"][0].get("possible_previous").is_none());
}

#[tokio::test]
async fn sqlite_keyed_notes_route_workflow_after_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("keyroutes.db");
    let store = Arc::new(
        Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
            .await
            .unwrap(),
    );
    store.ensure_schema().await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = router(AppState {
        store,
        config: key_test_config(address),
        policy: Default::default(),
        rerank: Default::default(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let result = tokio::spawn({
        let address = address.to_string();
        async move { run_key_route_scenarios(&address).await }
    })
    .await;
    server.abort();
    result.unwrap();
}

#[tokio::test]
async fn stored_lineage_cycle_on_read_is_an_internal_error() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("cycle.db");
    let store = Arc::new(
        Store::sqlite(database.clone(), Arc::new(FakeEmbedder))
            .await
            .unwrap(),
    );
    store.ensure_schema().await.unwrap();
    for (session, parent) in [("first", "second"), ("second", "first")] {
        store
            .upsert_session(memento_core::protocol::SessionRecord {
                harness: "h".into(),
                project: "cycle-project".into(),
                session: session.into(),
                parent: Some(parent.into()),
                parent_harness: Some("h".into()),
                parent_cutoff: None,
                retention: Default::default(),
                title: None,
                created: None,
                last_active_at: None,
                deleted_at: None,
                deleted_reason: None,
                collected_at: None,
            })
            .await
            .unwrap();
    }
    let (address, server) = start_http_server(
        Config {
            bind: "127.0.0.1:0".parse().unwrap(),
            sqlite_path: database,
            token: None,
            cache_dir: None,
            duplicate_cosine_threshold: 0.95,
            duplicate_jaccard_threshold: 0.8,
            possible_previous_threshold: memento_core::key::POSSIBLE_PREVIOUS_THRESHOLD,
            stale_secs: 7 * 86_400,
            stale_sweep_secs: 3600,
            idle_exit_secs: 0,
            lock_path: None,
        },
        Arc::clone(&store),
    )
    .await;
    let (status, body) = request(&address, "GET", "/v1/sessions/h/first/lineage", None, "").await;
    server.abort();
    assert_eq!(status, 500);
    assert_eq!(body["error"]["code"], "internal");
}

#[tokio::test]
async fn replies_are_embedded_with_the_latest_user_question() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("questions.db");
    let sqlite = Arc::new(
        Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
            .await
            .unwrap(),
    );
    sqlite.ensure_schema().await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let app = router(AppState {
        store: sqlite.clone(),
        config: Config {
            bind: listener.local_addr().unwrap(),
            sqlite_path: path.clone(),
            token: None,
            cache_dir: None,
            duplicate_cosine_threshold: 0.95,
            duplicate_jaccard_threshold: 0.8,
            possible_previous_threshold: memento_core::key::POSSIBLE_PREVIOUS_THRESHOLD,
            stale_secs: 0,
            stale_sweep_secs: 3600,
            idle_exit_secs: 0,
            lock_path: None,
        },
        policy: Default::default(),
        rerank: Default::default(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let result = tokio::spawn(async move {
        for body in [
            json!({"harness":"h","project":"p","session":"s","items":[
                {"source_id":"ask-cache","ts":"2026-01-01T00:00:00Z","role":"user","text":"<system-reminder>Large harness scaffolding that should not be embedded before the request.</system-reminder> Which cache should the clinic app use for sessions?"},
                {"source_id":"reply-cache","ts":"2026-01-01T00:00:01Z","role":"assistant","text":"We will keep sessions in Redis with a thirty minute expiry window."}
            ]}),
            json!({"harness":"h","project":"p","session":"s","items":[
                {"source_id":"injected","ts":"2026-01-01T00:00:02Z","role":"user","injected":true,"text":"Memory notes injected by the adapter for this turn."},
                {"source_id":"reply-follow-up","ts":"2026-01-01T00:00:03Z","role":"assistant","text":"The Redis connection pool now allows sixteen clients per worker."},
                {"source_id":"shell-follow-up","ts":"2026-01-01T00:00:04Z","role":"tool","tool":{"name":"bash","input":{"command":"cargo test"},"output":"test result: ok","ok":true}},
                {"source_id":"edit-follow-up","ts":"2026-01-01T00:00:05Z","role":"tool","tool":{"name":"edit","input":{"filePath":"src/cache.rs","oldString":"old cache","newString":"new cache"},"output":"","ok":true}}
            ]}),
        ] {
            assert_eq!(
                request(&address, "POST", "/v1/ingest", None, &body.to_string())
                    .await
                    .0,
                200
            );
        }
    })
    .await;
    server.abort();
    result.unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    let mut statement = db
        .prepare("SELECT source_id,embed_context,plain_vector IS NOT NULL FROM segments ORDER BY source_id")
        .unwrap();
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, bool>(2)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    drop(statement);
    let question = "Which cache should the clinic app use for sessions?".to_owned();
    assert_eq!(
        rows,
        vec![
            ("ask-cache".to_owned(), None, false),
            ("edit-follow-up".to_owned(), None, false),
            ("reply-cache".to_owned(), Some(question.clone()), true),
            ("reply-follow-up".to_owned(), Some(question), true),
            ("shell-follow-up".to_owned(), None, false),
        ]
    );
    drop(db);
}

#[tokio::test]
async fn a_later_edit_of_written_text_defers_the_earlier_turn() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("edits.db");
    let store = Arc::new(
        Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
            .await
            .unwrap(),
    );
    store.ensure_schema().await.unwrap();
    let (address, server) = start_http_server(
        Config {
            bind: "127.0.0.1:0".parse().unwrap(),
            sqlite_path: path.clone(),
            token: None,
            cache_dir: None,
            duplicate_cosine_threshold: 0.95,
            duplicate_jaccard_threshold: 0.8,
            possible_previous_threshold: memento_core::key::POSSIBLE_PREVIOUS_THRESHOLD,
            stale_secs: 0,
            stale_sweep_secs: 3600,
            idle_exit_secs: 0,
            lock_path: None,
        },
        Arc::clone(&store),
    )
    .await;
    let search_address = address.clone();
    let ingest_address = address.clone();
    let result = tokio::spawn(async move {
        for body in [
            json!({"harness":"h","project":"p","session":"s","items":[
                {"source_id":"ask-thirty","ts":"2026-01-01T00:00:00Z","role":"user","text":"Raise the session timeout to thirty minutes."},
                {"source_id":"edit-thirty","ts":"2026-01-01T00:00:01Z","role":"tool","tool":{"name":"edit","input":{"filePath":"config.go","oldString":"sessionTimeout = 15","newString":"sessionTimeout = 30"},"output":"","ok":true}},
                {"source_id":"reply-thirty","ts":"2026-01-01T00:00:02Z","role":"assistant","text":"The session timeout is now thirty minutes in config.go."}
            ]}),
            json!({"harness":"h","project":"p","session":"s","items":[
                {"source_id":"ask-forty-five","ts":"2026-01-01T00:10:00Z","role":"user","text":"Make the session timeout forty-five minutes instead."},
                {"source_id":"edit-forty-five","ts":"2026-01-01T00:10:01Z","role":"tool","tool":{"name":"edit","input":{"filePath":"config.go","oldString":"sessionTimeout = 30","newString":"sessionTimeout = 45"},"output":"","ok":true}},
                {"source_id":"reply-forty-five","ts":"2026-01-01T00:10:02Z","role":"assistant","text":"The session timeout is now forty-five minutes in config.go."}
            ]}),
        ] {
            assert_eq!(
                request(
                    &ingest_address,
                    "POST",
                    "/v1/ingest",
                    None,
                    &body.to_string(),
                )
                    .await
                    .0,
                200
            );
        }
        let search = json!({
            "harness":"h","project":"p","session":"s",
            "query":"session timeout minutes config.go","scope":"project","k":8
        });
        let (status, body) =
            request(&search_address, "POST", "/v1/search", None, &search.to_string()).await;
        assert_eq!(status, 200);
        body["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| {
                hit["ts"]
                    .as_str()
                    .unwrap()
                    .parse::<chrono::DateTime<chrono::Utc>>()
                    .unwrap()
            })
            .collect::<Vec<_>>()
    })
    .await;
    server.abort();
    let hit_times = result.unwrap();
    let later_turn_start: chrono::DateTime<chrono::Utc> = "2026-01-01T00:10:00Z".parse().unwrap();
    let first_deferred = hit_times
        .iter()
        .position(|ts| *ts < later_turn_start)
        .unwrap();
    assert!(first_deferred > 0, "{hit_times:?}");
    assert!(
        hit_times[first_deferred..]
            .iter()
            .all(|ts| *ts < later_turn_start),
        "{hit_times:?}"
    );
    let db = rusqlite::Connection::open(&path).unwrap();
    let mut statement = db
        .prepare("SELECT source_id FROM segments WHERE edit_superseded=1 ORDER BY source_id")
        .unwrap();
    let superseded = statement
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        superseded,
        vec!["ask-thirty", "edit-thirty", "reply-thirty"]
    );
    drop(statement);
    drop(db);
}

const UNRELATED_NOTES: [&str; 8] = [
    "Sidebar icons render with the compact theme on narrow screens.",
    "Webhook retries back off exponentially up to five attempts.",
    "Avatar uploads are resized by the image worker before storage.",
    "Login throttling counts failures per address and account.",
    "Search suggestions load from the cached catalogue index.",
    "Docker images are pruned weekly by the maintenance job.",
    "Email templates live beside the notification service.",
    "Feature flags are read once when the process starts.",
];

#[tokio::test]
async fn recall_returns_strong_matches_and_leaves_out_what_the_agent_still_sees() {
    let store = Arc::new(
        Store::sqlite(":memory:".into(), Arc::new(FakeEmbedder))
            .await
            .unwrap(),
    );
    store.ensure_schema().await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = listener.local_addr().unwrap();
    let address = local.to_string();
    let app = router(AppState {
        store: store.clone(),
        config: key_test_config(local),
        policy: Default::default(),
        rerank: Default::default(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for (session, source, ts, text) in [
        (
            "earlier",
            "other",
            "2026-01-01T00:00:00Z",
            "The invoice exporter writes quarterly ledger totals in Jakarta timezone after midnight reconciliation, option north.",
        ),
        (
            "current",
            "compacted",
            "2026-01-02T00:00:00Z",
            "Invoice exporter quarterly ledger totals keep Jakarta timezone during midnight reconciliation, option south.",
        ),
        (
            "current",
            "visible",
            "2026-01-03T00:00:00Z",
            "Invoice exporter quarterly ledger totals use Jakarta timezone for midnight reconciliation, option east.",
        ),
    ] {
        let body = json!({"harness":"h","project":"p","session":session,"items":[
            {"source_id":source,"ts":ts,"role":"assistant","text":text,"kind_hint":"assistant_note"}
        ]});
        assert_eq!(
            request(&address, "POST", "/v1/ingest", None, &body.to_string())
                .await
                .0,
            200
        );
    }
    let user_history = json!({"harness":"h","project":"p","session":"user-history","items":[
        {"source_id":"user-choice","ts":"2026-01-01T00:00:00Z","role":"user",
         "text":"The deployment codename is copper kestrel and the release window is March."}
    ]});
    assert_eq!(
        request(
            &address,
            "POST",
            "/v1/ingest",
            None,
            &user_history.to_string()
        )
        .await
        .0,
        200
    );
    let unrelated = UNRELATED_NOTES
        .iter()
    .enumerate()
    .map(|(index, text)| {
        json!({"source_id":format!("unrelated-{index}"),"ts":"2026-01-01T00:00:00Z","role":"assistant","text":text,"kind_hint":"assistant_note"})
    })
    .collect::<Vec<_>>();
    let body = json!({"harness":"h","project":"p","session":"unrelated","items":unrelated});
    assert_eq!(
        request(&address, "POST", "/v1/ingest", None, &body.to_string())
            .await
            .0,
        200
    );
    let recall = async |extra: Value| {
        let mut body = json!({"harness":"h","project":"p","session":"current",
            "message":"Please change the invoice exporter so quarterly ledger totals follow the Jakarta timezone during midnight reconciliation"});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        request(&address, "POST", "/v1/recall", None, &body.to_string()).await
    };

    let (status, compacted) = recall(json!({"visible_since":"2026-01-03T00:00:00Z"})).await;
    assert_eq!(status, 200);
    assert!(compacted["confidence"].as_f64().unwrap() >= f64::from(MIN_RECALL_CONFIDENCE));
    let text = compacted["recall"]["text"].as_str().unwrap();
    assert!(compacted.get("fallback").is_none());
    assert!(text.starts_with("<memento-recall>\n"));
    assert!(text.ends_with("\n</memento-recall>"));
    assert!(text.contains("option north") && text.contains("option south"));
    assert!(!text.contains("option east"));
    let ids = compacted["recall"]["ids"].as_array().unwrap().clone();
    assert!(ids.len() >= 2);

    let whole_session_visible = recall(json!({})).await.1;
    let text = whole_session_visible["recall"]["text"].as_str().unwrap();
    assert!(text.contains("option north"));
    assert!(!text.contains("option south") && !text.contains("option east"));
    let shown = json!([whole_session_visible["recall"]["ids"][0]]);

    let remaining = recall(json!({"visible_since":"2026-01-03T00:00:00Z","exclude_ids":shown}))
        .await
        .1;
    let text = remaining["recall"]["text"].as_str().unwrap();
    assert!(text.contains("option south") && !text.contains("option north"));

    let nothing_left = recall(json!({"visible_since":"2026-01-03T00:00:00Z","exclude_ids":ids}))
        .await
        .1;
    assert!(nothing_left["recall"].is_null());
    assert!(nothing_left["confidence"].as_f64().unwrap() < f64::from(MIN_RECALL_CONFIDENCE));

    let short = recall(json!({"message":"Invoice exporter ledger timezone"}))
        .await
        .1;
    assert!(short["recall"].is_null());
    assert_eq!(short["confidence"], 0.0);

    let weak = recall(json!({"message":"Explain earlier gateway configuration decisions"}))
        .await
        .1;
    assert!(weak["recall"].is_null());
    let fallback = recall(json!({
        "message":"Explain earlier gateway configuration decisions",
        "fallback":true,
        "visible_since":"2026-01-03T00:00:00Z",
        "exclude_ids":ids
    }))
    .await
    .1;
    assert_eq!(fallback["fallback"], true);
    let fallback_text = fallback["recall"]["text"].as_str().unwrap();
    assert!(fallback_text.contains("copper kestrel"));
    assert!(!fallback_text.contains("option north"));
    assert!(!fallback_text.contains("option east"));
    let too_short = recall(json!({"message":"old gateway","fallback":true}))
        .await
        .1;
    assert!(too_short["recall"].is_null());
    assert!(too_short.get("fallback").is_none());

    let strong_with_fallback = recall(json!({"fallback":true})).await.1;
    assert!(strong_with_fallback["recall"].is_object());
    assert!(strong_with_fallback.get("fallback").is_none());

    let too_many = vec!["00000000-0000-0000-0000-000000000000"; 65];
    assert_eq!(recall(json!({"exclude_ids":too_many})).await.0, 400);
    server.abort();
}

#[tokio::test]
async fn recall_prefers_agent_notes_over_earlier_requests_without_changing_search() {
    let store = Arc::new(
        Store::sqlite(":memory:".into(), Arc::new(FakeEmbedder))
            .await
            .unwrap(),
    );
    store.ensure_schema().await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let app = router(AppState {
        store,
        config: key_test_config(listener.local_addr().unwrap()),
        policy: Default::default(),
        rerank: Default::default(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let message = "Please change the invoice exporter so quarterly ledger totals follow the Jakarta timezone during midnight reconciliation";
    let mut items = UNRELATED_NOTES
        .iter()
        .enumerate()
        .map(|(index, text)| {
            json!({"source_id":format!("unrelated-{index}"),"ts":"2026-01-01T00:00:00Z","role":"assistant","text":text,"kind_hint":"assistant_note"})
        })
        .collect::<Vec<_>>();
    items.push(
        json!({"source_id":"request","ts":"2026-01-01T00:00:01Z","role":"user","text":"Fix the invoice exporter: quarterly ledger totals in Jakarta timezone after midnight reconciliation."}),
    );
    items.push(json!({"source_id":"note","ts":"2026-01-01T00:00:02Z","role":"assistant","kind_hint":"assistant_note",
        "text":"The invoice exporter writes quarterly ledger totals in Jakarta timezone after midnight reconciliation, option north."}));
    let body = json!({"harness":"h","project":"p","session":"earlier","items":items});
    assert_eq!(
        request(&address, "POST", "/v1/ingest", None, &body.to_string())
            .await
            .0,
        200
    );
    let body = json!({"harness":"h","project":"p","session":"current","query":message,"scope":"project","k":2});
    let found = request(&address, "POST", "/v1/search", None, &body.to_string())
        .await
        .1;
    assert_eq!(found["hits"][0]["kind"], "user_request");
    let body = json!({"harness":"h","project":"p","session":"current","message":message,"k":2});
    let recalled = request(&address, "POST", "/v1/recall", None, &body.to_string())
        .await
        .1;
    let text = recalled["recall"]["text"].as_str().unwrap();
    assert!(text.find("option north").unwrap() < text.find("Fix the invoice").unwrap());
    server.abort();
}
