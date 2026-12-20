#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{env, fs, path::PathBuf};

use chrono::{DateTime, Utc};
use memento_core::{
    lineage::SessionKey,
    protocol::{
        ClaimRequest, ClaimResponse, DigestResponse, ForgetRequest, ForgetResponse, ForgetScope,
        HitExplanation, IngestItem, IngestRequest, IngestResponse, IngestWithRecall, KeyedNote,
        Kind, PossiblePrevious, RecallReference, ReleaseRequest, ReleaseResponse, Retention, Role,
        Scope, SearchHit, SearchRequest, SearchResponse, SessionRecord, SweepRequest,
        SweepResponse, ToolCall,
    },
};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

const FIXTURE_DIR: &str = "tests/fixtures/protocol";
const TIMESTAMP: &str = "2026-11-30T12:34:56Z";

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(FIXTURE_DIR)
        .join(name)
}

fn timestamp() -> DateTime<Utc> {
    TIMESTAMP.parse().unwrap()
}

fn identity() -> SessionRecord {
    SessionRecord {
        harness: "opencode".into(),
        project: "project-1".into(),
        session: "session-1".into(),
        parent: Some("parent-1".into()),
        parent_harness: Some("codex".into()),
        parent_cutoff: Some(timestamp()),
        retention: Retention::Keep,
        title: Some("Protocol fixture".into()),
        created: Some(timestamp()),
        last_active_at: Some(timestamp()),
        deleted_at: None,
        deleted_reason: None,
        collected_at: None,
    }
}

fn ingest_item() -> IngestItem {
    IngestItem {
        source_id: "message-1".into(),
        ts: timestamp(),
        role: Role::Assistant,
        text: "A representative memory".into(),
        injected: true,
        recalled: true,
        reasoning: true,
        key: Some("release.codename".into()),
        kind_hint: Some(Kind::Decision),
        tool: Some(ToolCall {
            name: "memory_search".into(),
            input: serde_json::json!({"query": "release"}),
            output: Some("Found a memory".into()),
            ok: true,
        }),
    }
}

fn contract_fixtures() -> Vec<(&'static str, Value)> {
    let request = IngestRequest {
        harness: "opencode".into(),
        project: "project-1".into(),
        session: "session-1".into(),
        items: vec![ingest_item()],
    };
    let hit = SearchHit {
        id: Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap(),
        score: 0.875,
        kind: Kind::Decision,
        text: "A representative memory".into(),
        harness: "opencode".into(),
        session: "session-1".into(),
        ts: timestamp(),
        path: Some("src/main.rs".into()),
        key: Some("release.codename".into()),
        superseded: true,
        explain: None,
    };
    let explained_hit = SearchHit {
        explain: Some(HitExplanation {
            fused_score: 0.5,
            normalized_fused_score: 1.0,
            question_factor: 1.0,
            absence_factor: 0.5,
            prose_command_factor: 1.0,
            recency: 0.25,
            identifier_bonus: 0.125,
            final_score: 0.875,
            recalled_demoted: false,
            keyed_group: true,
            narration_dropped: 1,
            duplicates_removed: 2,
        }),
        ..hit.clone()
    };
    let session_key = SessionKey {
        harness: "opencode".into(),
        session: "session-1".into(),
    };
    vec![
        ("ingest-request.json", serialize(&request)),
        (
            "ingest-request-optional-absent.json",
            serde_json::to_value(&IngestRequest {
                items: vec![IngestItem {
                    injected: false,
                    recalled: false,
                    reasoning: false,
                    key: None,
                    kind_hint: None,
                    tool: None,
                    ..ingest_item()
                }],
                ..request
            })
            .unwrap(),
        ),
        (
            "ingest-with-recall.json",
            serialize(&IngestWithRecall {
                request: IngestRequest {
                    harness: "opencode".into(),
                    project: "project-1".into(),
                    session: "session-1".into(),
                    items: vec![ingest_item()],
                },
                recall: vec![RecallReference {
                    source_ids: vec!["message-1".into()],
                    text: "A representative memory".into(),
                }],
            }),
        ),
        (
            "ingest-response.json",
            serialize(&IngestResponse {
                segments: 1,
                skipped: 0,
                duplicates: 0,
                keys: vec![KeyedNote {
                    key: "release.codename".into(),
                    replaced: 1,
                    replaced_preview: Some("Previous codename".into()),
                    similar: vec!["release.name".into()],
                    possible_previous: Some(PossiblePrevious {
                        key: "release.name".into(),
                        preview: "Earlier release codename".into(),
                    }),
                }],
            }),
        ),
        ("session-record.json", serialize(&identity())),
        (
            "session-record-optional-absent.json",
            serialize(&SessionRecord {
                parent: None,
                parent_harness: None,
                parent_cutoff: None,
                retention: Retention::Continuation,
                title: None,
                created: None,
                last_active_at: None,
                deleted_at: None,
                deleted_reason: None,
                collected_at: None,
                ..identity()
            }),
        ),
        (
            "release-request.json",
            serialize(&ReleaseRequest {
                harness: "opencode".into(),
                project: "project-1".into(),
                session: "session-1".into(),
                reason: Some("session deleted".into()),
            }),
        ),
        (
            "sweep-request.json",
            serialize(&SweepRequest {
                project: Some("project-1".into()),
                dry_run: true,
            }),
        ),
        (
            "sweep-response.json",
            serialize(&SweepResponse {
                stale: vec![session_key.clone()],
                removed: vec![session_key.clone()],
            }),
        ),
        (
            "release-response.json",
            serialize(&ReleaseResponse {
                released: true,
                removed: vec![session_key.clone()],
            }),
        ),
        (
            "claim-request.json",
            serialize(&ClaimRequest {
                project: "project-1".into(),
                harness: "opencode".into(),
                session: "session-1".into(),
            }),
        ),
        (
            "claim-response.json",
            serialize(&ClaimResponse {
                claimed: true,
                parent_harness: Some("codex".into()),
                parent: Some("parent-1".into()),
                digest: Some("Parent digest".into()),
            }),
        ),
        (
            "claim-response-optional-absent.json",
            serialize(&ClaimResponse {
                claimed: false,
                parent_harness: None,
                parent: None,
                digest: None,
            }),
        ),
        (
            "search-request.json",
            serialize(&SearchRequest {
                harness: "opencode".into(),
                project: "project-1".into(),
                session: "session-1".into(),
                query: "release codename".into(),
                scope: Scope::Project,
                k: 5,
                kinds: Some(vec![Kind::Decision]),
                exclude_sources: Vec::new(),
                explain: false,
            }),
        ),
        (
            "search-request-explain.json",
            serialize(&SearchRequest {
                harness: "opencode".into(),
                project: "project-1".into(),
                session: "session-1".into(),
                query: "release codename".into(),
                scope: Scope::Project,
                k: 5,
                kinds: None,
                exclude_sources: Vec::new(),
                explain: true,
            }),
        ),
        (
            "search-response.json",
            serialize(&SearchResponse { hits: vec![hit] }),
        ),
        (
            "search-response-explain.json",
            serialize(&SearchResponse {
                hits: vec![explained_hit],
            }),
        ),
        (
            "digest-response.json",
            serialize(&DigestResponse {
                text: "A representative digest".into(),
                segments: 2,
            }),
        ),
        (
            "project-primer.json",
            serde_json::json!({
                "primer": {
                    "harness": "codex",
                    "project": "project-1",
                    "session": "source-session",
                    "last_active_at": TIMESTAMP,
                    "text": "A recent project digest",
                    "segments": 3
                }
            }),
        ),
        (
            "lineage-response.json",
            serde_json::json!({
                "lineage": [
                    { "harness": "opencode", "session": "session-1" },
                    { "harness": "codex", "session": "parent-1" }
                ]
            }),
        ),
        (
            "forget-request.json",
            serialize(&ForgetRequest {
                harness: "opencode".into(),
                project: Some("project-1".into()),
                session: Some("session-1".into()),
                scope: ForgetScope::Lineage,
                dry_run: true,
            }),
        ),
        (
            "forget-response.json",
            serialize(&ForgetResponse {
                deleted: 1,
                would_delete: 2,
                sessions: vec![session_key],
            }),
        ),
    ]
}

fn serialize(value: &impl Serialize) -> Value {
    serde_json::to_value(value).unwrap()
}

fn compare_fixture(name: &str, actual: &Value) {
    let path = fixture_path(name);
    let text = format!("{}\n", serde_json::to_string_pretty(actual).unwrap());
    if env::var_os("MEMENTO_BLESS_GOLDEN").is_some_and(|value| value == "1") {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        return;
    }
    let expected = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("fixture {} is missing: {error}", path.display()));
    assert_eq!(
        expected,
        text,
        "protocol fixture mismatch: {}",
        path.display()
    );
}

#[test]
fn adapter_protocol_contract() {
    for (name, value) in contract_fixtures() {
        compare_fixture(name, &value);
    }
}
