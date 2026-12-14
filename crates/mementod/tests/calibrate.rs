#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{path::Path, process::Command, sync::Arc};

use memento_core::{protocol::Kind, segment::Segment};
use mementod::{
    embed::{FAKE_EMBEDDING_MODEL, FakeEmbedder},
    store::Store,
};
use serde_json::Value;
use uuid::Uuid;

const OTHER_MODEL: &str = "memento/older-model";

fn segment(id: u128, kind: Kind, key: Option<&str>, text: &str) -> Segment {
    Segment {
        id: Uuid::from_u128(id),
        harness: "h".into(),
        project: "p".into(),
        session: "s".into(),
        kind,
        text: text.into(),
        source_id: format!("source-{id}"),
        chunk_index: 0,
        ts: chrono::DateTime::from_timestamp(1_800_000_000 + i64::try_from(id).unwrap(), 0)
            .unwrap(),
        tool: None,
        recalled: false,
        key: key.map(str::to_owned),
        path: None,
        paths: vec![],
    }
}

async fn write_store(path: &Path) {
    let store = Store::sqlite(path.to_path_buf(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    store
        .upsert_segments(&[
            segment(
                1,
                Kind::Decision,
                Some("db.engine"),
                "Use SQLite for storage",
            ),
            segment(
                2,
                Kind::Decision,
                Some("cache.ttl"),
                "Cache entries expire after ten minutes",
            ),
            segment(
                3,
                Kind::Decision,
                Some("db.engine"),
                "Use SQLite with WAL for storage",
            ),
            segment(4, Kind::Decision, None, "Run cargo fmt before commits."),
            segment(5, Kind::Decision, None, "run cargo fmt before commits"),
            segment(6, Kind::UserRequest, None, "how do we deploy the daemon"),
            segment(7, Kind::UserRequest, None, "what is the cache policy"),
            segment(8, Kind::UserRequest, None, "an older embedded question"),
        ])
        .await
        .unwrap();
    drop(store);
    let connection = rusqlite::Connection::open(path).unwrap();
    connection
        .execute(
            "UPDATE segments SET vector_model=?1 WHERE id=?2",
            [OTHER_MODEL, &Uuid::from_u128(8).to_string()],
        )
        .unwrap();
}

fn run_calibrate(directory: &Path, database: &Path, arguments: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_mementod"))
        .arg("calibrate")
        .args(arguments)
        .env_clear()
        .env("HOME", directory)
        .env("XDG_CACHE_HOME", directory.join("cache"))
        .env("MEMENTO_SQLITE_PATH", database)
        .env("MEMENTO_EMBEDDING_MODEL", FAKE_EMBEDDING_MODEL)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn file_state(path: &Path) -> (Vec<u8>, std::time::SystemTime) {
    (
        std::fs::read(path).unwrap(),
        std::fs::metadata(path).unwrap().modified().unwrap(),
    )
}

#[tokio::test]
async fn calibrate_reports_json_without_changing_the_database() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("memento.db");
    write_store(&database).await;
    let before = file_state(&database);
    let report: Value =
        serde_json::from_str(&run_calibrate(directory.path(), &database, &["--json"])).unwrap();
    assert_eq!(file_state(&database), before);
    assert_eq!(report["model"], FAKE_EMBEDDING_MODEL);
    assert_eq!(report["dimensions"], 384);
    assert_eq!(report["project"], Value::Null);
    assert_eq!(report["changed"], false);
    assert_eq!(report["segments_by_model"][FAKE_EMBEDDING_MODEL], 7);
    assert_eq!(report["segments_by_model"][OTHER_MODEL], 1);
    assert_eq!(report["current_model_other_dimension_segments"], 0);
    let earlier = &report["earlier_key"];
    assert_eq!(earlier["keyed_notes"], 3);
    assert_eq!(earlier["positives"]["count"], 1);
    assert_eq!(earlier["negatives"]["count"], 2);
    for field in ["min", "p5", "p25", "p50", "p75", "p95", "max"] {
        assert!(earlier["positives"][field].is_number(), "{field}");
    }
    assert!((earlier["configured"]["threshold"].as_f64().unwrap() - 0.82).abs() < 1e-6);
    assert!(earlier["suggested"]["threshold"].is_number());
    assert_eq!(earlier["suggested"]["negatives_hinted"], 0);
    let restatements = &report["restatements"];
    assert_eq!(restatements["pairs"]["count"], 1);
    assert_eq!(restatements["pairs_below_threshold"], 0);
    assert_eq!(restatements["random_pairs"]["count"], 2_000);
    assert!((restatements["duplicate_cosine_threshold"].as_f64().unwrap() - 0.95).abs() < 1e-6);
}

#[tokio::test]
async fn calibrate_text_and_project_filter_stay_read_only() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("memento.db");
    write_store(&database).await;
    let before = file_state(&database);
    let text = run_calibrate(directory.path(), &database, &[]);
    assert!(text.contains("nothing was changed"), "{text}");
    assert!(
        text.contains("MEMENTO_POSSIBLE_PREVIOUS_THRESHOLD="),
        "{text}"
    );
    let filtered: Value = serde_json::from_str(&run_calibrate(
        directory.path(),
        &database,
        &["--json", "--project", "other"],
    ))
    .unwrap();
    assert_eq!(filtered["project"], "other");
    assert_eq!(filtered["dimensions"], Value::Null);
    assert_eq!(filtered["earlier_key"]["keyed_notes"], 0);
    assert_eq!(filtered["earlier_key"]["suggested"], Value::Null);
    assert_eq!(file_state(&database), before);
}

#[test]
fn calibrate_refuses_a_missing_database() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("missing.db");
    let output = Command::new(env!("CARGO_BIN_EXE_mementod"))
        .arg("calibrate")
        .env_clear()
        .env("HOME", directory.path())
        .env("MEMENTO_SQLITE_PATH", &database)
        .env("MEMENTO_EMBEDDING_MODEL", FAKE_EMBEDDING_MODEL)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!database.exists());
}
