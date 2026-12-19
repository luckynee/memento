use chrono::{DateTime, Duration, Utc};
use uuid::Uuid;

use super::order::{
    arrange_tasks, arrange_tasks_grouped, is_historical_task_query,
    is_widened_historical_task_query,
};
use super::{Candidate, RerankConfig, rerank};
use crate::protocol::{Kind, SearchHit};
use crate::segment::Segment;

fn segment(text: &str, kind: Kind, session: &str, hours: i64) -> Segment {
    Segment {
        id: Uuid::from_u128(text.bytes().map(u128::from).sum()),
        harness: "h".into(),
        project: "p".into(),
        session: session.into(),
        kind,
        text: text.into(),
        source_id: text.into(),
        chunk_index: 0,
        ts: "2026-01-01T00:00:00Z".parse::<DateTime<Utc>>().unwrap() + Duration::hours(hours),
        tool: None,
        recalled: false,
        key: None,
        path: None,
        paths: Vec::new(),
    }
}

fn task(text: &str, session: &str, hours: i64) -> Segment {
    segment(text, Kind::Task, session, hours)
}

fn note(text: &str) -> Segment {
    segment(text, Kind::AssistantNote, "s1", 0)
}

fn ranked(segments: Vec<Segment>) -> Vec<(usize, Segment)> {
    segments.into_iter().enumerate().collect()
}

fn order_texts(arranged: &[(usize, Segment)]) -> Vec<&str> {
    arranged
        .iter()
        .map(|(_, segment)| segment.text.as_str())
        .collect()
}

fn one_session() -> Vec<(usize, Segment)> {
    ranked(vec![
        task("old-1", "s1", 0),
        note("note-a"),
        task("new", "s1", 5),
        task("old-2", "s1", 2),
        note("note-b"),
        task("old-3", "s1", 1),
    ])
}

fn two_sessions() -> Vec<(usize, Segment)> {
    ranked(vec![
        task("s1-old", "s1", 0),
        task("s2-new", "s2", 9),
        note("note-a"),
        task("s1-new", "s1", 5),
        task("s2-old", "s2", 1),
        task("s1-mid", "s1", 3),
        note("note-b"),
    ])
}

fn non_task_texts(arranged: &[(usize, Segment)]) -> Vec<&str> {
    arranged
        .iter()
        .filter(|(_, segment)| segment.kind != Kind::Task)
        .map(|(_, segment)| segment.text.as_str())
        .collect()
}

#[test]
fn keep_zero_matches_arrange_tasks() {
    for fixture in [one_session(), two_sessions()] {
        assert_eq!(
            arrange_tasks_grouped(fixture.clone(), 0),
            arrange_tasks(fixture)
        );
    }
}

#[test]
fn keep_one_places_newest_and_best_ranked_older_snapshot_first() {
    let arranged = arrange_tasks_grouped(one_session(), 1);
    assert_eq!(
        order_texts(&arranged),
        ["new", "old-1", "note-a", "note-b", "old-2", "old-3"]
    );
    assert_eq!(non_task_texts(&arranged), ["note-a", "note-b"]);
}

#[test]
fn keep_larger_than_available_keeps_every_snapshot_in_the_group() {
    let arranged = arrange_tasks_grouped(one_session(), 5);
    assert_eq!(
        order_texts(&arranged),
        ["new", "old-1", "old-2", "old-3", "note-a", "note-b"]
    );
}

#[test]
fn each_session_is_grouped_at_its_best_ranked_snapshot() {
    let arranged = arrange_tasks_grouped(two_sessions(), 1);
    assert_eq!(
        order_texts(&arranged),
        [
            "s1-new", "s1-old", "s2-new", "s2-old", "note-a", "note-b", "s1-mid"
        ]
    );
    assert_eq!(non_task_texts(&arranged), ["note-a", "note-b"]);
    let ranks: Vec<usize> = arranged.iter().map(|(rank, _)| *rank).collect();
    assert_eq!(ranks, [3, 0, 1, 4, 2, 6, 5]);
}

#[test]
fn harnesses_with_the_same_session_are_grouped_separately() {
    let mut other_harness = task("other-harness", "s1", 9);
    other_harness.harness = "other".into();
    let arranged = arrange_tasks_grouped(
        ranked(vec![
            task("old", "s1", 0),
            other_harness,
            task("new", "s1", 5),
            task("oldest", "s1", -1),
        ]),
        1,
    );
    assert_eq!(
        order_texts(&arranged),
        ["new", "old", "other-harness", "oldest"]
    );
}

#[test]
fn equal_timestamps_choose_the_newest_snapshot_by_id() {
    let first = task("a", "s1", 0);
    let second = task("b", "s1", 0);
    let expected_newest = if second.id > first.id { "b" } else { "a" };
    let arranged = arrange_tasks_grouped(ranked(vec![first, second]), 1);
    assert_eq!(arranged[0].1.text, expected_newest);
    assert_eq!(arranged.len(), 2);
}

#[test]
fn widened_detection_keeps_existing_positives() {
    for query in [
        "What tasks remained after rollout?",
        "Show the previous to-do list",
        "Which tasks were on my checklist last week?",
        "What was still pending when the importer crashed?",
    ] {
        assert!(is_historical_task_query(query), "{query}");
        assert!(is_widened_historical_task_query(query), "{query}");
    }
}

#[test]
fn widened_detection_accepts_past_auxiliary_with_list_or_state_words() {
    for query in [
        "Which steps were there before the deploy?",
        "What items had we checked off by Friday?",
        "What was in progress when the importer crashed?",
        "Which subtasks were tracked for the backend port?",
        "What was LISTED for the -release- branch?",
        "What had been marked blocked?",
    ] {
        assert!(!is_historical_task_query(query), "{query}");
        assert!(is_widened_historical_task_query(query), "{query}");
    }
}

#[test]
fn widened_detection_rejects_current_markers_and_missing_past_auxiliaries() {
    for query in [
        "Which steps were open in the current plan?",
        "What items were done now?",
        "What is the latest list?",
        "Which steps are left?",
        "What items do we track?",
        "What was the cache size?",
        "The backlogged queue was cleared",
        "",
    ] {
        assert!(!is_widened_historical_task_query(query), "{query}");
    }
}

fn candidate(segment: Segment, score: f32) -> Candidate {
    Candidate {
        segment,
        fused_score: score,
        vector: None,
    }
}

fn snapshot_candidates() -> Vec<Candidate> {
    vec![
        candidate(task("older snapshot", "s1", 0), 1.0),
        candidate(note("a"), 0.9),
        candidate(note("b"), 0.8),
        candidate(task("middle snapshot", "s1", 1), 0.75),
        candidate(note("c"), 0.7),
        candidate(task("newer snapshot", "s1", 2), 0.3),
    ]
}

fn hit_texts(hits: &[SearchHit]) -> Vec<&str> {
    hits.iter().map(|hit| hit.text.as_str()).collect()
}

#[test]
fn widened_detection_switch_controls_collapse() {
    let query = "Which steps were there before the deploy?";
    let collapsed = rerank(query, snapshot_candidates(), &RerankConfig::default(), 3);
    assert_eq!(
        hit_texts(&collapsed),
        ["newer snapshot", "older snapshot", "a"]
    );
    let widened = RerankConfig {
        widen_historical_task_detection: true,
        ..RerankConfig::default()
    };
    let kept = rerank(query, snapshot_candidates(), &widened, 3);
    assert_eq!(hit_texts(&kept), ["older snapshot", "a", "b"]);
    let current = rerank(
        "Which steps are left now?",
        snapshot_candidates(),
        &widened,
        3,
    );
    assert_eq!(
        hit_texts(&current),
        ["newer snapshot", "older snapshot", "a"]
    );
}

#[test]
fn grouped_collapse_switch_keeps_newest_and_one_older_snapshot_together() {
    let config = RerankConfig {
        task_collapse_keep_older: 1,
        ..RerankConfig::default()
    };
    let hits = rerank("approved plan", snapshot_candidates(), &config, 10);
    assert_eq!(
        hit_texts(&hits),
        [
            "newer snapshot",
            "older snapshot",
            "a",
            "b",
            "c",
            "middle snapshot"
        ]
    );
    let default_hits = rerank(
        "approved plan",
        snapshot_candidates(),
        &RerankConfig::default(),
        10,
    );
    assert_eq!(default_hits, hits);
    let full_collapse = RerankConfig {
        task_collapse_keep_older: 0,
        ..RerankConfig::default()
    };
    let full_collapse_hits = rerank("approved plan", snapshot_candidates(), &full_collapse, 10);
    assert_eq!(
        hit_texts(&full_collapse_hits),
        [
            "a",
            "b",
            "c",
            "newer snapshot",
            "older snapshot",
            "middle snapshot"
        ]
    );
}
