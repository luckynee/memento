#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{collections::HashMap, env, fs, path::PathBuf};

use chrono::{DateTime, Utc};
use memento_core::{
    absence::is_absence_statement,
    digest::{DigestInput, DigestProfile, render_digest_with_profile},
    echo::is_recall_echo,
    narration::is_progress_narration,
    protocol::{IngestItem, IngestRequest, Kind, Role, ToolCall},
    rerank::{Candidate, LatestKeys, RerankConfig, rerank, rerank_with_currents},
    segment::{Segment, SegmentPolicy, segment_items},
};
use serde::Deserialize;
use serde_json::{Value, json};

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
    items: Vec<FixtureItem>,
}

#[derive(Deserialize)]
struct FixtureItem {
    source_id: String,
    ts: DateTime<Utc>,
    role: Role,
    #[serde(default)]
    text: String,
    #[serde(default)]
    recalled: bool,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    kind_hint: Option<Kind>,
    #[serde(default)]
    tool: Option<ToolCall>,
}

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(FIXTURE_DIR)
        .join(name)
}

fn read_corpus() -> Corpus {
    serde_json::from_slice(&fs::read(fixture_path("corpus.json")).unwrap()).unwrap()
}

fn request(session: &FixtureSession) -> IngestRequest {
    IngestRequest {
        harness: session.harness.clone(),
        project: session.project.clone(),
        session: session.session.clone(),
        items: session
            .items
            .iter()
            .map(|item| IngestItem {
                source_id: item.source_id.clone(),
                ts: item.ts,
                role: item.role,
                text: item.text.clone(),
                injected: false,
                recalled: item.recalled,
                reasoning: false,
                key: item.key.clone(),
                kind_hint: item.kind_hint,
                tool: item.tool.clone(),
            })
            .collect(),
    }
}

fn segment_rows(segments: &[Segment]) -> Value {
    Value::Array(
        segments
            .iter()
            .map(|segment| {
                json!({
                    "kind": segment.kind,
                    "role": segment_role(segment),
                    "source_id": segment.source_id,
                    "chunk_index": segment.chunk_index,
                    "text": segment.text,
                    "recalled": segment.recalled,
                    "key": segment.key,
                })
            })
            .collect(),
    )
}

fn segment_role(segment: &Segment) -> Role {
    match segment.kind {
        Kind::Command | Kind::FileRef | Kind::FileChange | Kind::Task => Role::Tool,
        Kind::UserRequest => Role::User,
        Kind::AssistantNote | Kind::Reasoning | Kind::Decision | Kind::Constraint => {
            Role::Assistant
        }
    }
}

fn digest_snapshot(segments: &[Segment], profile: DigestProfile, budget: usize) -> String {
    let input = DigestInput {
        harness: "opencode".into(),
        project: "golden-project".into(),
        lineage: vec!["parent-session".into()],
        segments: segments.to_vec(),
    };
    render_digest_with_profile(&input, budget, profile).text
}

fn rerank_snapshot(segments: &[Segment], query: &str) -> Value {
    let candidates = segments
        .iter()
        .enumerate()
        .map(|(index, segment)| Candidate {
            segment: segment.clone(),
            fused_score: (segments.len() - index) as f32,
            vector: None,
        })
        .collect();
    let hits = rerank(query, candidates, &RerankConfig::default(), 50);
    hits_snapshot(segments, &hits)
}

fn hits_snapshot(segments: &[Segment], hits: &[memento_core::protocol::SearchHit]) -> Value {
    Value::Array(
        hits.iter()
            .map(|hit| {
                json!({
                    "source_id": hit_source_id(segments, hit.id),
                    "kind": hit.kind,
                    "score": round_score(hit.score),
                    "key": hit.key,
                    "superseded": hit.superseded,
                    "recalled": segments.iter().find(|segment| segment.id == hit.id).unwrap().recalled,
                })
            })
            .collect(),
    )
}

fn current_keys(segments: &[Segment]) -> LatestKeys {
    let mut latest = LatestKeys::new();
    for segment in segments.iter().filter(|segment| segment.key.is_some()) {
        let key = segment.key.clone().unwrap();
        let order = (segment.ts, segment.id);
        latest
            .entry((segment.project.clone(), key))
            .and_modify(|current| {
                if order > (current.ts, current.id) {
                    current.ts = segment.ts;
                    current.id = segment.id;
                    current.harness = segment.harness.clone();
                    current.session = segment.session.clone();
                    current.source_id = segment.source_id.clone();
                }
            })
            .or_insert_with(|| memento_core::key::KeyLatest {
                ts: segment.ts,
                id: segment.id,
                harness: segment.harness.clone(),
                session: segment.session.clone(),
                source_id: segment.source_id.clone(),
            });
    }
    latest
}

fn hit_source_id(segments: &[Segment], id: uuid::Uuid) -> String {
    segments
        .iter()
        .find(|segment| segment.id == id)
        .unwrap()
        .source_id
        .clone()
}

fn round_score(score: f32) -> f64 {
    (f64::from(score) * 10_000.0).round() / 10_000.0
}

fn candidate_for(segments: &[Segment], source_id: &str, fused_score: f32) -> Candidate {
    Candidate {
        segment: segments
            .iter()
            .find(|segment| segment.source_id == source_id)
            .unwrap_or_else(|| panic!("missing fixture segment {source_id}"))
            .clone(),
        fused_score,
        vector: None,
    }
}

fn hit_sources(segments: &[Segment], hits: &[memento_core::protocol::SearchHit]) -> Vec<String> {
    hits.iter()
        .map(|hit| hit_source_id(segments, hit.id))
        .collect()
}

fn rank_position(sources: &[String], source_id: &str) -> usize {
    sources
        .iter()
        .position(|source| source == source_id)
        .unwrap_or_else(|| panic!("missing ranked source {source_id}"))
}

fn compare_snapshot(path: PathBuf, actual: &str) {
    if env::var_os("MEMENTO_BLESS_GOLDEN").is_some_and(|value| value == "1") {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, actual).unwrap();
        return;
    }
    let expected = fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!("snapshot {} is missing: {error}", path.display());
    });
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
    compare_snapshot(fixture_path(&format!("snapshots/{path}")), &text);
}

#[test]
fn segmentation_golden() {
    let corpus = read_corpus();
    for session in &corpus.sessions {
        let outcome = segment_items(&request(session), &SegmentPolicy::default());
        snapshot_json(
            &format!("segments-{}.json", session.session),
            &segment_rows(&outcome.segments),
        );
    }
}

#[test]
fn heuristic_coverage_guard() {
    let corpus = read_corpus();
    let parent = corpus
        .sessions
        .iter()
        .find(|session| session.session == "parent-session")
        .unwrap();
    let segments = segment_items(&request(parent), &SegmentPolicy::default()).segments;
    let segment_by_source = |source_id: &str| {
        segments
            .iter()
            .find(|segment| segment.source_id == source_id)
            .unwrap_or_else(|| panic!("missing fixture segment {source_id}"))
    };

    assert!(is_absence_statement(
        &segment_by_source("assistant-absence").text
    ));
    assert!(is_progress_narration(
        &segment_by_source("assistant-progress").text
    ));
    assert!(is_recall_echo(
        "SQLite preserves the indexed decision key.",
        "SQLite preserves the indexed decision key."
    ));
    assert!(!is_recall_echo(
        "Implemented the echo tokenizer in crates memento core and added fixture tests for the parity suite across rust and typescript, storage backend unchanged.",
        "The storage backend is SQLite for native mode and Qdrant for docker mode. Embedding model snowflake arctic embed small with migration from qdrant to sqlite re-embeds every memory."
    ));
    assert!(
        segments.iter().any(|segment| {
            segment.source_id == "request-decision#decision-0" && segment.kind == Kind::Decision
        }),
        "unhinted decision phrasing must produce a Decision segment"
    );
    assert!(
        segments.iter().any(|segment| {
            segment.source_id == "request-constraint" && segment.kind == Kind::Constraint
        }),
        "unhinted constraint phrasing must produce a Constraint segment"
    );
    assert!(
        segment_by_source("request-decision#decision-0")
            .source_id
            .contains("#decision-"),
        "decision-line extraction must emit a #decision-<n> source id"
    );
    assert!(
        segment_by_source("key-old").key.is_some()
            && segment_by_source("key-current").key.is_some()
            && segment_by_source("key-old").ts < segment_by_source("key-current").ts,
        "keyed-note fixture must include superseded older and current values"
    );
    for source_id in ["command-failure", "command-success"] {
        assert_eq!(segment_by_source(source_id).kind, Kind::Command);
    }
    assert_eq!(segment_by_source("file-edit").kind, Kind::FileChange);
    assert_eq!(segment_by_source("read-file").kind, Kind::FileRef);
    assert_eq!(segment_by_source("task-list").kind, Kind::Task);
    assert!(
        segments
            .iter()
            .filter(|segment| segment.source_id == "assistant-long")
            .count()
            > 1,
        "long fixture must produce multiple chunks"
    );
    assert!(
        segment_by_source("request-question")
            .text
            .trim_end()
            .ends_with('?'),
        "question fixture must end in a question mark"
    );
}

#[test]
fn digest_golden() {
    let corpus = read_corpus();
    let parent = corpus
        .sessions
        .iter()
        .find(|session| session.session == "parent-session")
        .unwrap();
    let segments = segment_items(&request(parent), &SegmentPolicy::default()).segments;
    for (profile_name, profile) in [
        ("default", DigestProfile::Default),
        ("subagent", DigestProfile::Subagent),
    ] {
        for budget in [1_000, 2_000, 4_000] {
            let digest = digest_snapshot(&segments, profile, budget);
            assert!(
                !digest.contains("The migration plan is not recorded."),
                "absence-only notes must be omitted from the {profile_name} digest at budget {budget}"
            );
            compare_snapshot(
                fixture_path(&format!("snapshots/digest-{profile_name}-{budget}.txt")),
                &digest,
            );
        }
    }
    assert!(
        segments
            .iter()
            .any(|segment| segment.text == "The migration plan is not recorded."),
        "the absence fixture must be present in the segments the digest is rendered from"
    );
}

#[test]
fn ranking_golden() {
    let corpus = read_corpus();
    let parent = corpus
        .sessions
        .iter()
        .find(|session| session.session == "parent-session")
        .unwrap();
    let segments = segment_items(&request(parent), &SegmentPolicy::default()).segments;
    let absence_hits = rerank(
        "What happened in the tests?",
        vec![
            candidate_for(&segments, "assistant-absence", 100.0),
            candidate_for(&segments, "assistant-long", 80.0),
            candidate_for(&segments, "request-decision", 70.0),
        ],
        &RerankConfig::default(),
        50,
    );
    assert!(is_absence_statement(
        &segments
            .iter()
            .find(|segment| segment.source_id == "assistant-absence")
            .unwrap()
            .text
    ));
    let absence_sources = hit_sources(&segments, &absence_hits);
    assert!(
        rank_position(&absence_sources, "assistant-absence")
            > rank_position(&absence_sources, "assistant-long"),
        "absence factor must demote the highest-fused absence note below a lower-fused note"
    );

    let progress_candidates = vec![
        candidate_for(&segments, "assistant-progress", 100.0),
        candidate_for(&segments, "assistant-long", 80.0),
    ];
    let progress_hits = rerank(
        "How did the work go?",
        progress_candidates,
        &RerankConfig::default(),
        50,
    );
    assert_eq!(
        hit_sources(&segments, &progress_hits),
        ["assistant-long"],
        "progress narration must be dropped"
    );
    snapshot_json(
        "progress-filter.json",
        &hits_snapshot(&segments, &progress_hits),
    );

    let recalled_candidates = vec![
        candidate_for(&segments, "assistant-recalled", 200.0),
        candidate_for(&segments, "request-decision", 150.0),
    ];
    let recalled_hits = rerank("backend", recalled_candidates, &RerankConfig::default(), 50);
    let recalled_sources = hit_sources(&segments, &recalled_hits);
    assert!(
        rank_position(&recalled_sources, "assistant-recalled")
            > rank_position(&recalled_sources, "request-decision"),
        "recalled content must rank after an eligible non-recalled candidate"
    );

    let question_candidates = vec![
        candidate_for(&segments, "request-question", 100.0),
        candidate_for(&segments, "assistant-long", 80.0),
    ];
    let question_hits = rerank(
        "Which backend stores decisions?",
        question_candidates,
        &RerankConfig::default(),
        50,
    );
    let question_sources = hit_sources(&segments, &question_hits);
    assert!(
        rank_position(&question_sources, "request-question")
            > rank_position(&question_sources, "assistant-long"),
        "question user_request factor must demote the higher-fused request"
    );
    assert!(
        question_hits
            .iter()
            .find(|hit| hit_source_id(&segments, hit.id) == "request-question")
            .unwrap()
            .score
            < question_hits
                .iter()
                .find(|hit| hit_source_id(&segments, hit.id) == "assistant-long")
                .unwrap()
                .score
    );
    snapshot_json(
        "question-demotion.json",
        &hits_snapshot(&segments, &question_hits),
    );
    let command_candidates = vec![
        candidate_for(&segments, "command-failure", 100.0),
        candidate_for(&segments, "assistant-long", 80.0),
    ];
    let command_hits = rerank(
        "How did work proceed?",
        command_candidates,
        &RerankConfig::default(),
        50,
    );
    let command_sources = hit_sources(&segments, &command_hits);
    assert!(
        rank_position(&command_sources, "command-failure")
            > rank_position(&command_sources, "assistant-long"),
        "prose-command factor must demote the higher-fused command"
    );
    snapshot_json(
        "prose-command-demotion.json",
        &hits_snapshot(&segments, &command_hits),
    );

    let newest_ts = segments.iter().map(|segment| segment.ts).max().unwrap();
    let mut identifier_match = candidate_for(&segments, "assistant-long", 80.0);
    identifier_match.segment.recalled = false;
    identifier_match.segment.source_id = "identifier-match".into();
    identifier_match.segment.text =
        "Reproduce the failure with render_digest_with_profile before changing budgets.".into();
    identifier_match.segment.kind = Kind::AssistantNote;
    identifier_match.segment.ts = newest_ts;
    let mut identifier_plain = candidate_for(&segments, "assistant-long", 100.0);
    identifier_plain.segment.recalled = false;
    identifier_plain.segment.source_id = "identifier-plain".into();
    identifier_plain.segment.text = "Unrelated maintenance note about budgets.".into();
    identifier_plain.segment.kind = Kind::AssistantNote;
    identifier_plain.segment.ts = newest_ts;
    let identifier_hits = rerank(
        "Where is render_digest_with_profile failing?",
        vec![identifier_plain, identifier_match],
        &RerankConfig::default(),
        50,
    );
    let identifier_sources: Vec<String> = identifier_hits
        .iter()
        .map(|hit| {
            if hit.text.contains("render_digest_with_profile") {
                "identifier-match".to_string()
            } else {
                "identifier-plain".to_string()
            }
        })
        .collect();
    assert_eq!(
        identifier_sources,
        ["identifier-match", "identifier-plain"],
        "identifier bonus must lift a lower-fused candidate that contains the query identifier"
    );
    snapshot_json(
        "identifier-bonus.json",
        &serde_json::to_value(
            identifier_hits
                .iter()
                .zip(&identifier_sources)
                .map(|(hit, source)| json!({"source_id": source, "score": round_score(hit.score)}))
                .collect::<Vec<_>>(),
        )
        .unwrap(),
    );

    let keyed = current_keys(&segments);
    let current_segments = keyed
        .iter()
        .filter_map(|(group, current)| {
            segments
                .iter()
                .find(|segment| current.is_same_note(segment))
                .map(|segment| (group.clone(), segment.clone()))
        })
        .collect::<HashMap<_, _>>();
    let keyed_candidates = vec![
        candidate_for(&segments, "key-old", 100.0),
        candidate_for(&segments, "key-current", 1.0),
    ];
    let keyed_hits = rerank_with_currents(
        "database.engine SQLite WAL",
        keyed_candidates,
        &RerankConfig::default(),
        50,
        &keyed,
        &current_segments,
    );
    let keyed_sources = hit_sources(&segments, &keyed_hits);
    assert_eq!(keyed_sources, ["key-current", "key-old"]);
    assert!(keyed_hits[1].superseded);
    assert!(
        keyed_hits[0].score < keyed_hits[1].score,
        "keyed current-placement must put the superseded note after the current note despite its lower score"
    );

    let queries: Vec<Value> =
        serde_json::from_slice(&fs::read(fixture_path("queries.json")).unwrap()).unwrap();
    let mut query_rankings = serde_json::Map::new();
    for query in &queries {
        query_rankings.insert(
            query["name"].as_str().unwrap().to_owned(),
            rerank_snapshot(&segments, query["text"].as_str().unwrap()),
        );
    }
    snapshot_json("query-rankings.json", &Value::Object(query_rankings));
    snapshot_json(
        "absence-demotion.json",
        &hits_snapshot(&segments, &absence_hits),
    );
    let prose_command_hits = rerank(
        "How did work proceed?",
        vec![
            candidate_for(&segments, "command-failure", 100.0),
            candidate_for(&segments, "assistant-long", 80.0),
        ],
        &RerankConfig::default(),
        50,
    );
    let prose_command_sources = hit_sources(&segments, &prose_command_hits);
    assert!(
        rank_position(&prose_command_sources, "command-failure")
            > rank_position(&prose_command_sources, "assistant-long"),
        "prose-command snapshot should rank the assistant note above the higher-fused command"
    );
    let latest = current_keys(&segments);
    let currents = latest
        .iter()
        .filter_map(|(group, current)| {
            segments
                .iter()
                .find(|segment| current.is_same_note(segment))
                .map(|segment| (group.clone(), segment.clone()))
        })
        .collect::<HashMap<_, _>>();
    let candidates: Vec<Candidate> = [
        ("key-old", 100.0),
        ("key-current", 1.0),
        ("assistant-recalled", 200.0),
        ("assistant-absence", 50.0),
    ]
    .into_iter()
    .map(|(source_id, fused_score)| Candidate {
        segment: segments
            .iter()
            .find(|segment| segment.source_id == source_id)
            .unwrap()
            .clone(),
        fused_score,
        vector: None,
    })
    .collect();
    let candidates = candidates
        .into_iter()
        .filter(|candidate| candidate.segment.key.is_some() || candidate.segment.recalled)
        .collect::<Vec<_>>();
    let hits = rerank_with_currents(
        "database.engine SQLite WAL",
        candidates,
        &RerankConfig::default(),
        50,
        &latest,
        &currents,
    );
    snapshot_json("ranking.json", &hits_snapshot(&segments, &hits));
    let plain_candidates = [
        ("assistant-progress", 300.0),
        ("assistant-recalled", 200.0),
        ("request-decision", 150.0),
    ]
    .into_iter()
    .map(|(source_id, fused_score)| Candidate {
        segment: segments
            .iter()
            .find(|segment| segment.source_id == source_id)
            .unwrap()
            .clone(),
        fused_score,
        vector: None,
    })
    .collect();
    snapshot_json(
        "narration-recalled-order.json",
        &hits_snapshot(
            &segments,
            &rerank("backend", plain_candidates, &RerankConfig::default(), 50),
        ),
    );
}
