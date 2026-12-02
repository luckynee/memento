use std::{collections::HashMap, env, fs, path::PathBuf};

use chrono::{DateTime, Utc};
use memento_core::{
    digest::{DigestInput, DigestProfile, render_digest_with_profile},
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
        Kind::AssistantNote | Kind::Decision | Kind::Constraint => Role::Assistant,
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
            compare_snapshot(
                fixture_path(&format!("snapshots/digest-{profile_name}-{budget}.txt")),
                &digest_snapshot(&segments, profile, budget),
            );
        }
    }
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
    let progress_and_note = [("assistant-progress", 100.0), ("assistant-long", 80.0)]
        .into_iter()
        .map(|(source_id, fused_score)| Candidate {
            segment: segments
                .iter()
                .find(|segment| segment.source_id == source_id)
                .unwrap()
                .clone(),
            fused_score,
        })
        .collect();
    snapshot_json(
        "progress-filter.json",
        &hits_snapshot(
            &segments,
            &rerank(
                "How did the work go?",
                progress_and_note,
                &RerankConfig::default(),
                50,
            ),
        ),
    );
    let prose_commands = [("command-failure", 100.0), ("assistant-long", 80.0)]
        .into_iter()
        .map(|(source_id, fused_score)| Candidate {
            segment: segments
                .iter()
                .find(|segment| segment.source_id == source_id)
                .unwrap()
                .clone(),
            fused_score,
        })
        .collect();
    snapshot_json(
        "prose-command-demotion.json",
        &hits_snapshot(
            &segments,
            &rerank(
                "How did work proceed?",
                prose_commands,
                &RerankConfig::default(),
                50,
            ),
        ),
    );
    let absence_candidates = [
        ("assistant-absence", 100.0),
        ("assistant-long", 80.0),
        ("request-decision", 70.0),
    ]
    .into_iter()
    .map(|(source_id, fused_score)| Candidate {
        segment: segments
            .iter()
            .find(|segment| segment.source_id == source_id)
            .unwrap()
            .clone(),
        fused_score,
    })
    .collect();
    snapshot_json(
        "absence-demotion.json",
        &hits_snapshot(
            &segments,
            &rerank(
                "What happened in the tests?",
                absence_candidates,
                &RerankConfig::default(),
                50,
            ),
        ),
    );
    let identifier_candidates = [
        ("command-failure", 100.0),
        ("assistant-long", 80.0),
        ("assistant-recalled", 70.0),
    ]
    .into_iter()
    .map(|(source_id, fused_score)| Candidate {
        segment: segments
            .iter()
            .find(|segment| segment.source_id == source_id)
            .unwrap()
            .clone(),
        fused_score,
    })
    .collect();
    snapshot_json(
        "identifier-bonus.json",
        &hits_snapshot(
            &segments,
            &rerank(
                "cargo test -- --broken",
                identifier_candidates,
                &RerankConfig::default(),
                50,
            ),
        ),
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
    })
    .collect();
    snapshot_json(
        "narration-recalled-order.json",
        &hits_snapshot(
            &segments,
            &rerank("backend", plain_candidates, &RerankConfig::default(), 50),
        ),
    );
    let prose_command = [("command-failure", 100.0), ("assistant-long", 80.0)]
        .into_iter()
        .map(|(source_id, fused_score)| Candidate {
            segment: segments
                .iter()
                .find(|segment| segment.source_id == source_id)
                .unwrap()
                .clone(),
            fused_score,
        })
        .collect();
    snapshot_json(
        "prose-command-demotion.json",
        &hits_snapshot(
            &segments,
            &rerank(
                "How was this handled?",
                prose_command,
                &RerankConfig::default(),
                50,
            ),
        ),
    );
}
