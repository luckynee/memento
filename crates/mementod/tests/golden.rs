#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use mementod::{
    config::Config,
    embed::FakeEmbedder,
    routes::{AppState, router},
    store::Store,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

const FIXTURE_DIR: &str = "tests/fixtures/golden";

#[derive(Deserialize)]
struct Corpus {
    sessions: Vec<FixtureSession>,
}

#[derive(Deserialize)]
struct FixtureSession {
    harness: String,
    project: String,
    session: String,
    #[serde(default)]
    parent_harness: Option<String>,
    #[serde(default)]
    parent: Option<String>,
    #[serde(default)]
    parent_cutoff: Option<String>,
    items: Vec<Value>,
}

#[derive(Deserialize)]
struct FixtureQuery {
    name: String,
    text: String,
    project: String,
    scope: String,
}

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(FIXTURE_DIR)
        .join(name)
}

async fn request(address: &str, method: &str, path: &str, body: &Value) -> (u16, Value) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let body = body.to_string();
    let message = format!(
        "{method} {path} HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(message.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let response = String::from_utf8(response).unwrap();
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    let status = headers
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

async fn start_server() -> (String, tempfile::TempDir, tokio::task::JoinHandle<()>) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("golden.db");
    let store = Arc::new(
        Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
            .await
            .unwrap(),
    );
    store.ensure_schema().await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let app = router(AppState {
        store,
        config: Config {
            bind: listener.local_addr().unwrap(),
            sqlite_path: path,
            token: None,
            cache_dir: None,
            duplicate_cosine_threshold: 0.95,
            duplicate_jaccard_threshold: 0.8,
            stale_secs: 0,
            stale_sweep_secs: 3600,
            idle_exit_secs: 0,
            lock_path: None,
        },
        policy: Default::default(),
        rerank: Default::default(),
    });
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (address, directory, server)
}

async fn ingest_corpus(address: &str, corpus: &Corpus) {
    for session in &corpus.sessions {
        let mut session_body = json!({
            "harness": session.harness,
            "project": session.project,
            "session": session.session,
        });
        if let Some(parent) = &session.parent {
            session_body["parent"] = json!(parent);
            session_body["parent_harness"] = json!(session.parent_harness);
            session_body["parent_cutoff"] = json!(session.parent_cutoff);
        }
        assert_eq!(
            request(address, "PUT", "/v1/sessions", &session_body)
                .await
                .0,
            200
        );
        let body = json!({
            "harness": session.harness,
            "project": session.project,
            "session": session.session,
            "items": session.items,
        });
        assert_eq!(request(address, "POST", "/v1/ingest", &body).await.0, 200);
    }
}

fn round_score(score: f64) -> f64 {
    (score * 10_000.0).round() / 10_000.0
}

fn normalize_hits(response: Value, sessions: &[FixtureSession]) -> Value {
    let hits = response["hits"].as_array().unwrap();
    Value::Array(
        hits.iter()
            .enumerate()
            .map(|(rank, hit)| {
                json!({
                    "rank": rank + 1,
                    "id": hit["id"],
                    "kind": hit["kind"],
                    "source_id": source_for_hit(hit, sessions),
                    "score": round_score(hit["score"].as_f64().unwrap()),
                    "key": hit.get("key").cloned().unwrap_or(Value::Null),
                    "superseded": hit.get("superseded").cloned().unwrap_or(json!(false)),
                })
            })
            .collect(),
    )
}

fn source_for_hit(hit: &Value, sessions: &[FixtureSession]) -> Option<String> {
    let text = hit["text"].as_str()?;
    let session = hit["session"].as_str()?;
    let id = hit["id"].as_str()?;
    if let Some(fixture) = sessions.iter().find(|fixture| fixture.session == session) {
        let decision_source = fixture.items.iter().find_map(|item| {
            let source = item["source_id"].as_str()?;
            item["text"]
                .as_str()
                .filter(|text| text.contains("Decision storage.backend"))
                .map(|_| format!("{source}#decision-0"))
        });
        if let Some(source) = decision_source
            && (0..=10).any(|chunk_index| {
                memento_core::ids::point_id(
                    &fixture.harness,
                    &fixture.session,
                    &source,
                    chunk_index,
                )
                .to_string()
                    == id
            })
        {
            return Some(source);
        }
        if let Some(source_id) = fixture.items.iter().find_map(|item| {
            let source = item["source_id"].as_str()?;
            (0..=10)
                .any(|chunk_index| {
                    memento_core::ids::point_id(
                        &fixture.harness,
                        &fixture.session,
                        source,
                        chunk_index,
                    )
                    .to_string()
                        == id
                })
                .then(|| source.to_owned())
        }) {
            return Some(source_id);
        }
    }
    for session in sessions {
        for item in &session.items {
            if item["text"]
                .as_str()
                .is_some_and(|item_text| item_text.contains(text) || text.contains(item_text))
                && let Some(source_id) = item["source_id"].as_str()
            {
                return Some(source_id.to_owned());
            }
            if let Some(command) = item["tool"]["input"]["command"].as_str()
                && text.trim_start().starts_with(command)
            {
                return item["source_id"].as_str().map(str::to_owned);
            }
            if let Some(name) = item["tool"]["name"].as_str()
                && text.starts_with(&format!("{name} "))
            {
                return item["source_id"].as_str().map(str::to_owned);
            }
            if let Some(path) = item["tool"]["input"]["filePath"].as_str()
                && text.starts_with(&format!("edit {path}"))
            {
                return item["source_id"].as_str().map(str::to_owned);
            }
        }
    }
    None
}

fn compare_snapshot(path: &Path, actual: &str) {
    if env::var_os("MEMENTO_BLESS_GOLDEN").is_some_and(|value| value == "1") {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, actual).unwrap();
        return;
    }
    let expected = fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("snapshot {} is missing: {error}", path.display()));
    if expected != actual {
        panic!(
            "snapshot mismatch in {}\n{}",
            path.display(),
            first_diff(&expected, actual)
        );
    }
}

fn first_diff(expected: &str, actual: &str) -> String {
    let expected_lines = expected.lines().collect::<Vec<_>>();
    let actual_lines = actual.lines().collect::<Vec<_>>();
    let index = (0..expected_lines.len().max(actual_lines.len()))
        .find(|index| expected_lines.get(*index) != actual_lines.get(*index))
        .unwrap_or(0);
    format!(
        "first differing line {}:\n- {}\n+ {}",
        index + 1,
        expected_lines
            .get(index)
            .copied()
            .unwrap_or("<end of file>"),
        actual_lines.get(index).copied().unwrap_or("<end of file>")
    )
}

fn snapshot_json(path: &str, value: &Value) {
    let text = format!("{}\n", serde_json::to_string_pretty(value).unwrap());
    compare_snapshot(&fixture_path(&format!("snapshots/{path}")), &text);
}

#[tokio::test]
async fn search_golden() {
    let corpus: Corpus =
        serde_json::from_slice(&fs::read(fixture_path("corpus.json")).unwrap()).unwrap();
    let queries: Vec<FixtureQuery> =
        serde_json::from_slice(&fs::read(fixture_path("queries.json")).unwrap()).unwrap();
    let (address, _directory, server) = start_server().await;
    ingest_corpus(&address, &corpus).await;
    let mut snapshots = serde_json::Map::new();
    let mut query_results = std::collections::HashMap::new();
    for query in queries {
        let query_name = query.name.clone();
        let body = json!({
            "harness": "",
            "project": query.project,
            "session": "",
            "query": query.text,
            "scope": query.scope,
            "k": 8,
        });
        let (status, response) = request(&address, "POST", "/v1/search", &body).await;
        assert_eq!(status, 200, "query {query_name}");
        query_results.insert(query_name.clone(), response.clone());
        snapshots.insert(query_name, normalize_hits(response, &corpus.sessions));
    }
    let keyed_hits = query_results["current keyed note"]["hits"]
        .as_array()
        .unwrap();
    let current_position = keyed_hits
        .iter()
        .position(|hit| source_for_hit(hit, &corpus.sessions).as_deref() == Some("key-current"));
    let old_position = keyed_hits
        .iter()
        .position(|hit| source_for_hit(hit, &corpus.sessions).as_deref() == Some("key-old"));
    assert!(
        current_position
            .zip(old_position)
            .is_some_and(|(current, old)| current < old),
        "HTTP keyed result ordering should place the current note before the superseded note"
    );
    assert!(
        old_position.is_some_and(|position| keyed_hits[position]["superseded"] == true),
        "HTTP keyed results should flag the older value as superseded"
    );
    let absence_hits = query_results["absence statement"]["hits"]
        .as_array()
        .unwrap();
    assert!(
        absence_hits.iter().any(|hit| {
            source_for_hit(hit, &corpus.sessions).as_deref() == Some("assistant-absence")
                && hit["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("not recorded"))
        }),
        "HTTP absence query should retrieve the actual absence fixture"
    );
    snapshot_json("search.json", &Value::Object(snapshots));
    server.abort();
}

#[test]
fn fixture_heuristic_coverage_guard() {
    let corpus: Corpus =
        serde_json::from_slice(&fs::read(fixture_path("corpus.json")).unwrap()).unwrap();
    let parent = corpus
        .sessions
        .iter()
        .find(|session| session.session == "parent-session")
        .unwrap();
    let absence_text = parent
        .items
        .iter()
        .find(|item| item["source_id"] == "assistant-absence")
        .and_then(|item| item["text"].as_str())
        .unwrap();
    assert!(
        absence_text.contains("not recorded"),
        "HTTP absence fixture must contain the classifier phrase"
    );
    assert!(
        absence_text.trim_end().ends_with("not recorded."),
        "HTTP absence fixture must be a full recognized absence sentence"
    );
    let query_texts = serde_json::from_slice::<Vec<FixtureQuery>>(
        &fs::read(fixture_path("queries.json")).unwrap(),
    )
    .unwrap();
    let question_query = query_texts
        .iter()
        .find(|query| query.name == "backend prose")
        .unwrap();
    assert!(
        question_query.text.trim_end().ends_with('?'),
        "backend prose fixture query should exercise question phrasing"
    );
    let items = &parent.items;
    assert!(items.iter().any(|item| {
        item["source_id"] == "key-old"
            && item["key"] == "database.engine"
            && item["ts"].as_str()
                < items
                    .iter()
                    .find(|current| current["source_id"] == "key-current")
                    .and_then(|current| current["ts"].as_str())
    }));
    let question_item = items
        .iter()
        .find(|item| item["source_id"] == "request-question")
        .unwrap();
    assert!(
        question_item["text"]
            .as_str()
            .is_some_and(|text| text.trim_end().ends_with('?'))
    );
    for source_id in [
        "command-failure",
        "command-success",
        "read-file",
        "file-edit",
        "task-list",
    ] {
        assert!(
            items.iter().any(|item| item["source_id"] == source_id),
            "missing HTTP fixture item {source_id}"
        );
    }
}

#[tokio::test]
async fn digest_and_primer_golden() {
    let corpus: Corpus =
        serde_json::from_slice(&fs::read(fixture_path("corpus.json")).unwrap()).unwrap();
    let (address, _directory, server) = start_server().await;
    ingest_corpus(&address, &corpus).await;
    let mut digests = serde_json::Map::new();
    for session in &corpus.sessions {
        for profile in ["default", "subagent"] {
            for budget in [1_000, 2_000, 4_000] {
                let path = format!(
                    "/v1/digest?harness={}&project={}&session={}&profile={profile}&budget={budget}",
                    session.harness, session.project, session.session
                );
                let (status, response) = request(&address, "GET", &path, &Value::Null).await;
                assert_eq!(status, 200);
                digests.insert(
                    format!("{}-{profile}-{budget}", session.session),
                    json!({
                        "segments": response["segments"],
                        "text": response["text"],
                    }),
                );
            }
        }
    }
    snapshot_json("digests.json", &Value::Object(digests));
    let primer_path = "/v1/project-primer?harness=opencode&project=golden-project&session=new-session&budget=2000&max_age_hours=100000";
    let (status, mut primer) = request(&address, "GET", primer_path, &Value::Null).await;
    assert_eq!(status, 200);
    if let Some(primer_data) = primer.get_mut("primer").and_then(Value::as_object_mut) {
        primer_data.remove("last_active_at");
    }
    snapshot_json("project-primer.json", &primer);
    server.abort();
}

#[tokio::test]
async fn project_primer_has_no_wall_clock_fields() {
    let corpus: Corpus =
        serde_json::from_slice(&fs::read(fixture_path("corpus.json")).unwrap()).unwrap();
    let (address, _directory, server) = start_server().await;
    ingest_corpus(&address, &corpus).await;
    let path = "/v1/project-primer?harness=opencode&project=golden-project&session=new-session&budget=2000&max_age_hours=100000";
    let (status, first) = request(&address, "GET", path, &Value::Null).await;
    assert_eq!(status, 200);
    let (status, second) = request(&address, "GET", path, &Value::Null).await;
    assert_eq!(status, 200);
    let normalize = |mut response: Value| {
        if let Some(primer) = response.get_mut("primer").and_then(Value::as_object_mut) {
            primer.remove("last_active_at");
        }
        response
    };
    assert_eq!(normalize(first), normalize(second));
    server.abort();
}
