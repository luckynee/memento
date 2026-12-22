use crate::key::KeyLatest;
use crate::protocol::SearchHit;
use crate::segment::Segment;

use super::*;
use crate::protocol::Kind;
use uuid::Uuid;

fn candidate(source: &str, hours: i64, score: f32) -> Candidate {
    Candidate {
        segment: Segment {
            id: Uuid::from_u128(source.bytes().map(u128::from).sum()),
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            kind: Kind::UserRequest,
            text: source.into(),
            source_id: source.into(),
            chunk_index: 0,
            ts: "2026-01-01T00:00:00Z"
                .parse::<chrono::DateTime<chrono::Utc>>()
                .unwrap()
                + Duration::hours(hours),
            tool: None,
            recalled: false,
            key: None,
            path: None,
            paths: Vec::new(),
        },
        fused_score: score,
        vector: None,
    }
}

#[test]
fn progress_narration_is_filtered_before_normalization_and_recency() {
    let mut candidates = Vec::new();
    for (index, kind) in [
        Kind::AssistantNote,
        Kind::Reasoning,
        Kind::Task,
        Kind::UserRequest,
        Kind::Decision,
        Kind::Constraint,
        Kind::Command,
        Kind::FileRef,
        Kind::FileChange,
    ]
    .into_iter()
    .enumerate()
    {
        let mut item = candidate(&format!("kind-{index}"), 0, 1.0);
        item.segment.kind = kind;
        item.segment.text = "I'll check the logs.".into();
        if matches!(kind, Kind::AssistantNote | Kind::Reasoning | Kind::Task) {
            item.segment.ts += Duration::hours(24);
            item.fused_score = 10.0;
        }
        candidates.push(item);
    }
    let mut note = candidate("note", 0, 1.0);
    note.segment.kind = Kind::AssistantNote;
    note.segment.text = "The logs are clean.".into();
    candidates.push(note);

    let hits = rerank("logs", candidates.clone(), &RerankConfig::default(), 20);
    assert_eq!(hits.len(), 7);
    assert!(!hits.iter().any(|hit| {
        matches!(hit.kind, Kind::AssistantNote | Kind::Reasoning | Kind::Task)
            && hit.text == "I'll check the logs."
    }));
    assert!(hits.iter().any(|hit| hit.kind == Kind::UserRequest));
    assert!(hits.iter().any(|hit| hit.text == "The logs are clean."));
    assert!(hits.iter().all(|hit| (hit.score - 1.15).abs() < 0.00001
        || hit.kind == Kind::Command && (hit.score - 0.75).abs() < 0.00001));
    let mut reversed = candidates.clone();
    reversed.reverse();
    assert_eq!(hits, rerank("logs", reversed, &RerankConfig::default(), 20));

    let config = RerankConfig {
        drop_progress_narration: false,
        ..RerankConfig::default()
    };
    assert_eq!(rerank("logs", candidates, &config, 20).len(), 10);
    let mut dropped = candidate("dropped", 0, 1.0);
    dropped.segment.kind = Kind::Task;
    dropped.segment.text = "Checking logs".into();
    assert!(rerank("logs", vec![dropped], &RerankConfig::default(), 1).is_empty());
}

#[test]
fn reasoning_progress_narration_is_filtered_like_assistant_notes() {
    let mut narration = candidate("reasoning", 0, 1.0);
    narration.segment.kind = Kind::Reasoning;
    narration.segment.text = "I'll check the logs.".into();
    let hits = rerank("logs", vec![narration], &RerankConfig::default(), 10);
    assert!(hits.is_empty());
}

#[test]
fn bare_acknowledgements_are_filtered_even_when_progress_filter_is_disabled() {
    let mut acknowledgement = candidate("ack", 0, 1.0);
    acknowledgement.segment.kind = Kind::AssistantNote;
    acknowledgement.segment.text = "Great.".into();
    let mut answer = candidate("answer", 0, 1.0);
    answer.segment.kind = Kind::AssistantNote;
    answer.segment.text = "No problem. The path is src/main.rs.".into();
    let config = RerankConfig {
        drop_progress_narration: false,
        ..RerankConfig::default()
    };

    let hits = rerank("path", vec![acknowledgement, answer], &config, 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].text, "No problem. The path is src/main.rs.");
}

#[test]
fn acknowledgements_keep_keyed_tool_and_question_candidates() {
    let mut keyed = candidate("keyed", 0, 1.0);
    keyed.segment.kind = Kind::AssistantNote;
    keyed.segment.text = "Done.".into();
    keyed.segment.key = Some("task.status".into());
    let mut tool = candidate("tool", 0, 1.0);
    tool.segment.kind = Kind::AssistantNote;
    tool.segment.text = "Got it.".into();
    tool.segment.tool = Some("subagent".into());
    let mut question = candidate("question", 0, 1.0);
    question.segment.kind = Kind::AssistantNote;
    question.segment.text = "Done?".into();
    let config = RerankConfig {
        drop_progress_narration: false,
        ..RerankConfig::default()
    };

    let hits = rerank("status", vec![keyed, tool, question], &config, 10);
    assert_eq!(hits.len(), 3);
    assert!(
        hits.iter()
            .any(|hit| hit.key.as_deref() == Some("task.status"))
    );
    assert!(hits.iter().any(|hit| hit.text == "Got it."));
    assert!(hits.iter().any(|hit| hit.text == "Done?"));
}

#[test]
fn normalization_and_recency_use_newest_candidate() {
    let hits = rerank(
        "search",
        vec![candidate("old", 0, 2.0), candidate("new", 24, 1.0)],
        &RerankConfig::default(),
        10,
    );
    assert_eq!(hits[0].text, "old");
    assert_eq!(hits[0].harness, "h");
    assert!((hits[0].score - 1.075).abs() < 0.00001);
    assert!((hits[1].score - 0.65).abs() < 0.00001);
}

#[test]
fn ties_are_deterministic_and_k_is_respected() {
    let config = RerankConfig {
        recency_weight: 0.0,
        ..RerankConfig::default()
    };
    let candidates = vec![
        candidate("b", 1, 1.0),
        candidate("a", 1, 1.0),
        candidate("old", 0, 1.0),
    ];
    let hits = rerank("search", candidates.clone(), &config, 2);
    assert_eq!(
        hits.iter().map(|hit| hit.text.as_str()).collect::<Vec<_>>(),
        ["a", "b"]
    );
    let mut reversed = candidates;
    reversed.reverse();
    assert_eq!(hits, rerank("search", reversed, &config, 2));
    assert!(rerank("search", Vec::new(), &config, 3).is_empty());
    assert!(rerank("search", vec![candidate("a", 0, 1.0)], &config, 0).is_empty());
}

#[test]
fn distinct_messages_keep_the_best_chunk_and_fill_k() {
    let mut weaker = candidate("message", 0, 0.9);
    weaker.segment.chunk_index = 0;
    weaker.segment.text = "weaker chunk".into();
    let mut best = candidate("message", 0, 1.0);
    best.segment.chunk_index = 1;
    best.segment.text = "best chunk".into();
    let mut other_session = candidate("message", 0, 0.7);
    other_session.segment.session = "other".into();
    other_session.segment.text = "other session".into();
    let mut other_harness = candidate("message", 0, 0.6);
    other_harness.segment.harness = "other".into();
    other_harness.segment.text = "other harness".into();
    let mut missing_one = candidate("", 0, 0.5);
    missing_one.segment.text = "missing one".into();
    let mut missing_two = candidate("", 0, 0.4);
    missing_two.segment.text = "missing two".into();
    let candidates = vec![
        weaker,
        best,
        candidate("next", 0, 0.8),
        other_session,
        other_harness,
        missing_one,
        missing_two,
    ];
    let hits = rerank("search", candidates.clone(), &RerankConfig::default(), 6);
    assert_eq!(
        hits.iter().map(|hit| hit.text.as_str()).collect::<Vec<_>>(),
        [
            "weaker chunkbest chunk",
            "next",
            "other session",
            "other harness",
            "missing one",
            "missing two"
        ]
    );
    let mut reversed = candidates;
    reversed.reverse();
    assert_eq!(
        hits,
        rerank("search", reversed, &RerankConfig::default(), 6)
    );
}

#[test]
fn rerank_merges_best_scored_sibling_chunk_without_changing_hits() {
    let mut best = candidate("message", 0, 1.0);
    best.segment.chunk_index = 1;
    best.segment.text = "middle overlap-right".into();
    let mut sibling = candidate("message", 0, 0.9);
    sibling.segment.chunk_index = 0;
    sibling.segment.text = "left-middle overlap-".into();
    let other = candidate("other", 0, 0.8);

    let hits = rerank(
        "search",
        vec![best.clone(), sibling, other],
        &RerankConfig::default(),
        2,
    );
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].id, best.segment.id);
    assert_eq!(hits[0].text, "left-middle overlap-right");
    assert_eq!(hits[1].text, "other");
}

#[test]
fn rerank_strips_command_headers_when_chunks_join() {
    let mut first = candidate("command", 0, 1.0);
    first.segment.kind = Kind::Command;
    first.segment.chunk_index = 0;
    first.segment.text = "cargo test\nfirst output ".into();
    let mut later = candidate("command", 0, 0.9);
    later.segment.kind = Kind::Command;
    later.segment.chunk_index = 1;
    later.segment.text = "[command: cargo test]\nsecond output".into();
    let adjacent = rerank(
        "output",
        vec![first.clone(), later.clone()],
        &RerankConfig::default(),
        1,
    );
    assert_eq!(adjacent[0].text, "cargo test\nfirst output second output");
    assert!(!adjacent[0].text.contains("[command: "));

    first.segment.text = "[command: cargo test]\nfirst output".into();
    later.segment.chunk_index = 3;
    let non_adjacent_later = rerank(
        "output",
        vec![first.clone(), later.clone()],
        &RerankConfig::default(),
        1,
    );
    assert!(non_adjacent_later[0].text.contains("[command: cargo test]"));

    first.segment.chunk_index = 0;
    first.segment.text = "cargo test\nfirst output".into();
    let non_adjacent_first = rerank("output", vec![first, later], &RerankConfig::default(), 1);
    assert!(!non_adjacent_first[0].text.contains("[command: "));
}

#[test]
fn rerank_separates_non_adjacent_sibling_chunks() {
    let mut best = candidate("message", 0, 1.0);
    best.segment.chunk_index = 3;
    best.segment.text = "later".into();
    let mut sibling = candidate("message", 0, 0.9);
    sibling.segment.chunk_index = 0;
    sibling.segment.text = "earlier".into();

    let hits = rerank("search", vec![best, sibling], &RerankConfig::default(), 2);
    assert_eq!(hits[0].text, "earlier\n[...]\nlater");
}

#[test]
fn rerank_only_merges_siblings_from_the_same_source() {
    let mut best = candidate("message", 0, 1.0);
    best.segment.chunk_index = 1;
    best.segment.text = "best".into();
    let mut other_session = candidate("message", 0, 0.9);
    other_session.segment.session = "other".into();
    other_session.segment.chunk_index = 2;
    other_session.segment.text = "other session".into();
    let mut other_source = candidate("different", 0, 0.8);
    other_source.segment.chunk_index = 2;
    other_source.segment.text = "other source".into();

    let hits = rerank(
        "search",
        vec![best, other_session, other_source],
        &RerankConfig::default(),
        3,
    );
    assert_eq!(hits[0].text, "best");
    assert_eq!(hits.len(), 3);
}

#[test]
fn rerank_leaves_single_chunks_and_disabled_dedup_unchanged() {
    let single = candidate("single", 0, 1.0);
    let mut first = candidate("repeated", 0, 0.9);
    first.segment.chunk_index = 0;
    first.segment.text = "first".into();
    let mut second = candidate("repeated", 0, 0.8);
    second.segment.chunk_index = 1;
    second.segment.text = "second".into();
    let mut policy = MemoryPolicy::default();
    policy.rerank.one_chunk_per_source = false;
    let options = RerankOptions {
        config: &RerankConfig::default(),
        policy: &policy,
        latest: &LatestKeys::new(),
        currents: &HashMap::new(),
        explain: false,
    };
    let hits = rerank_with("search", vec![single, first, second], 3, &options);
    assert_eq!(texts(&hits), ["single", "first", "second"]);
}

fn full_task_collapse() -> RerankConfig {
    RerankConfig {
        task_collapse_keep_older: 0,
        ..RerankConfig::default()
    }
}

fn session_task_candidates() -> Vec<Candidate> {
    let mut old_task = candidate("old-task", 0, 1.0);
    old_task.segment.kind = Kind::Task;
    old_task.segment.ts = "2026-01-01T00:00:00Z".parse().unwrap();
    let mut new_task = candidate("new-task", 1, 0.4);
    new_task.segment.kind = Kind::Task;
    new_task.segment.ts = "2026-01-02T00:00:00Z".parse().unwrap();
    let note = note("note", "approved implementation plan", false, 0.5);
    let mut separate_session_task = candidate("other-task", 0, 0.3);
    separate_session_task.segment.kind = Kind::Task;
    separate_session_task.segment.session = "other".into();
    let mut separate_harness_task = candidate("other-harness-task", 0, 0.2);
    separate_harness_task.segment.kind = Kind::Task;
    separate_harness_task.segment.harness = "other".into();
    vec![
        old_task,
        note,
        new_task,
        separate_session_task,
        separate_harness_task,
    ]
}

#[test]
fn only_newest_task_per_harness_and_session_keeps_ranked_position() {
    let query = "approved implementation plan";
    let hits = rerank(query, session_task_candidates(), &full_task_collapse(), 6);
    assert_eq!(
        texts(&hits),
        [
            "approved implementation plan",
            "new-task",
            "other-task",
            "other-harness-task",
            "old-task"
        ]
    );
    let mut reversed = session_task_candidates();
    reversed.reverse();
    assert_eq!(hits, rerank(query, reversed, &full_task_collapse(), 6));

    let disabled = RerankConfig {
        collapse_task_snapshots: false,
        ..RerankConfig::default()
    };
    let unchanged = rerank(query, session_task_candidates(), &disabled, 6);
    assert_eq!(
        texts(&unchanged),
        [
            "old-task",
            "approved implementation plan",
            "new-task",
            "other-task",
            "other-harness-task"
        ]
    );
}

#[test]
fn default_collapse_groups_newest_and_one_older_task_at_the_best_ranked_task() {
    let query = "approved implementation plan";
    let hits = rerank(
        query,
        session_task_candidates(),
        &RerankConfig::default(),
        6,
    );
    assert_eq!(
        texts(&hits),
        [
            "new-task",
            "old-task",
            "approved implementation plan",
            "other-task",
            "other-harness-task"
        ]
    );
    let mut reversed = session_task_candidates();
    reversed.reverse();
    assert_eq!(hits, rerank(query, reversed, &RerankConfig::default(), 6));
}

const HISTORICAL_TASK_QUERIES: [&str; 10] = [
    "What was still pending when the importer crashed?",
    "After the backend port, which steps were still pending on the pilot-3 todo list?",
    "Which tasks were open before rollout?",
    "Show the previous to-do list",
    "What tasks remained after rollout?",
    "What tasks did we finish yesterday?",
    "Which tasks were pending?",
    "What was on the to-do list before rollout?",
    "Which tasks were on my checklist last week?",
    "Show me the tasks from last month",
];

const COLLAPSING_TASK_QUERIES: [&str; 9] = [
    "What is still pending after the migration?",
    "approved implementation plan",
    "What was the prior state of the cache?",
    "What is the latest todo list compared to the previous one?",
    "Which tasks were open before the current rollout?",
    "What tasks did we finish?",
    "What is on the to-do list?",
    "What was on the current checklist?",
    "Which tasks were on hold before the last deploy?",
];

fn task_snapshot_candidates() -> Vec<Candidate> {
    let mut older = candidate("older snapshot", 0, 1.0);
    older.segment.kind = Kind::Task;
    let mut older_tail = older.clone();
    older_tail.segment.text = "older snapshot tail".into();
    older_tail.segment.chunk_index = 1;
    older_tail.segment.id = Uuid::from_u128(1);
    older_tail.fused_score = 0.95;
    let mut newer = candidate("newer snapshot", 2, 0.3);
    newer.segment.kind = Kind::Task;
    vec![
        older,
        older_tail,
        newer,
        candidate("a", 2, 0.9),
        candidate("b", 2, 0.8),
        candidate("c", 2, 0.7),
    ]
}

#[test]
fn historical_task_queries_keep_older_snapshots_at_their_scored_position() {
    for query in HISTORICAL_TASK_QUERIES {
        let hits = rerank(
            query,
            task_snapshot_candidates(),
            &RerankConfig::default(),
            3,
        );
        assert_eq!(texts(&hits), ["older snapshot tail", "a", "b"], "{query}");
        let mut reversed = task_snapshot_candidates();
        reversed.reverse();
        assert_eq!(
            hits,
            rerank(query, reversed, &RerankConfig::default(), 3),
            "{query}"
        );
        let all = rerank(
            query,
            task_snapshot_candidates(),
            &RerankConfig::default(),
            10,
        );
        assert_eq!(
            texts(&all),
            ["older snapshot tail", "a", "b", "c", "newer snapshot"],
            "{query}"
        );
    }
}

#[test]
fn current_and_ambiguous_task_queries_still_collapse_older_snapshots() {
    for query in COLLAPSING_TASK_QUERIES {
        let hits = rerank(query, task_snapshot_candidates(), &full_task_collapse(), 3);
        assert_eq!(texts(&hits), ["a", "b", "c"], "{query}");
    }
}

#[test]
fn current_and_ambiguous_task_queries_put_the_newest_snapshot_first_by_default() {
    for query in COLLAPSING_TASK_QUERIES {
        let hits = rerank(
            query,
            task_snapshot_candidates(),
            &RerankConfig::default(),
            3,
        );
        assert_eq!(
            texts(&hits),
            ["newer snapshot", "older snapshot tail", "a"],
            "{query}"
        );
    }
}

#[test]
fn disabled_collapse_in_config_or_policy_keeps_scored_order_for_any_query() {
    let disabled = RerankConfig {
        collapse_task_snapshots: false,
        ..RerankConfig::default()
    };
    let enabled = RerankConfig::default();
    let latest = LatestKeys::new();
    let currents = HashMap::new();
    for (config, policy_rerank) in [(&disabled, &enabled), (&enabled, &disabled)] {
        let policy = MemoryPolicy {
            rerank: policy_rerank.clone(),
            ..MemoryPolicy::default()
        };
        let options = RerankOptions {
            config,
            policy: &policy,
            latest: &latest,
            currents: &currents,
            explain: false,
        };
        for query in [HISTORICAL_TASK_QUERIES[0], COLLAPSING_TASK_QUERIES[0]] {
            let hits = rerank_with(query, task_snapshot_candidates(), 3, &options);
            assert_eq!(texts(&hits), ["older snapshot tail", "a", "b"], "{query}");
        }
    }
}

#[test]
fn rerank_wrappers_honor_disabled_collapse_in_config() {
    let disabled = RerankConfig {
        collapse_task_snapshots: false,
        ..RerankConfig::default()
    };
    let query = COLLAPSING_TASK_QUERIES[0];
    let expected = ["older snapshot tail", "a", "b"];
    let plain = rerank(query, task_snapshot_candidates(), &disabled, 3);
    assert_eq!(texts(&plain), expected);
    let keyed_run = rerank_keyed(
        query,
        task_snapshot_candidates(),
        &disabled,
        3,
        &LatestKeys::new(),
    );
    assert_eq!(keyed_run, plain);
    let with_currents = rerank_with_currents(
        query,
        task_snapshot_candidates(),
        &disabled,
        3,
        &LatestKeys::new(),
        &HashMap::new(),
    );
    assert_eq!(with_currents, plain);
    let collapsed = rerank(
        query,
        task_snapshot_candidates(),
        &RerankConfig::default(),
        3,
    );
    assert_eq!(
        texts(&collapsed),
        ["newer snapshot", "older snapshot tail", "a"]
    );
    let fully_collapsed = rerank(query, task_snapshot_candidates(), &full_task_collapse(), 3);
    assert_eq!(texts(&fully_collapsed), ["a", "b", "c"]);
}

#[test]
fn historical_task_intent_requires_task_and_past_wording_on_word_boundaries() {
    for query in HISTORICAL_TASK_QUERIES {
        assert!(is_historical_task_query(query), "{query}");
    }
    for query in [
        "SHOW THE PREVIOUS TO-DO LIST",
        "Earlier backlog?",
        "which checklist items were already done",
    ] {
        assert!(is_historical_task_query(query), "{query}");
    }
    for query in COLLAPSING_TASK_QUERIES {
        assert!(!is_historical_task_query(query), "{query}");
    }
    for query in [
        "What was the task about?",
        "Show the previoustodo list",
        "Show the pretasks from before",
        "The backlogged queue was open",
        "What was done before rollout?",
        "Show the previous to-do list now",
        "",
    ] {
        assert!(!is_historical_task_query(query), "{query}");
    }
}

#[test]
fn equal_scored_chunks_select_deterministically() {
    let mut later = candidate("message", 0, 1.0);
    later.segment.chunk_index = 1;
    later.segment.text = "later".into();
    let mut earlier = candidate("message", 0, 1.0);
    earlier.segment.text = "earlier".into();
    let hits = rerank(
        "search",
        vec![later.clone(), earlier.clone()],
        &RerankConfig::default(),
        2,
    );
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].text, "earlierlater");
    assert_eq!(
        hits,
        rerank("search", vec![earlier, later], &RerankConfig::default(), 2)
    );
}

#[test]
fn zero_scores_only_get_recency() {
    let hits = rerank(
        "search",
        vec![candidate("old", 0, 0.0), candidate("new", 24, 0.0)],
        &RerankConfig::default(),
        2,
    );
    assert_eq!(hits[0].text, "new");
    assert!((hits[0].score - 0.15).abs() < 0.00001);
    assert!((hits[1].score - 0.075).abs() < 0.00001);
}

#[test]
fn answering_notes_rank_above_questions_with_higher_fused_scores() {
    for kind in [Kind::AssistantNote, Kind::Decision] {
        let question = candidate("Who is the QA sign-off owner?", 0, 1.0);
        let mut answer = candidate("QA sign-off owner is Dana Reyes.", 0, 0.8);
        answer.segment.kind = kind;
        let hits = rerank(
            "QA sign-off owner",
            vec![question, answer],
            &RerankConfig::default(),
            2,
        );
        assert_eq!(hits[0].kind, kind);
    }
}

#[test]
fn non_question_user_requests_are_not_penalized() {
    let hits = rerank(
        "QA owner",
        vec![candidate("Record the QA owner.", 0, 1.0)],
        &RerankConfig::default(),
        1,
    );
    assert!((hits[0].score - 1.15).abs() < 0.00001);
    assert!(is_question("  WHO owns this  "));
    assert!(is_question("Tell me the owner?  "));
    assert!(!is_question("Record the owner."));
}

#[test]
fn absence_only_hits_rank_below_facts() {
    let mut absence = candidate("absence", 0, 1.0);
    absence.segment.kind = Kind::AssistantNote;
    absence.segment.text = "Deploy window: not recorded.".into();
    let mut fact = candidate("fact", 0, 0.7);
    fact.segment.kind = Kind::AssistantNote;
    fact.segment.text = "Deploy window: Friday.".into();
    let hits = rerank(
        "deploy window",
        vec![absence, fact],
        &RerankConfig::default(),
        2,
    );
    assert_eq!(hits[0].text, "Deploy window: Friday.");
    assert!((hits[1].score - 0.55).abs() < 0.00001);
}

#[test]
fn prose_query_demotes_only_commands() {
    let mut command = candidate("a command", 0, 1.0);
    command.segment.kind = Kind::Command;
    let mut note = candidate("z note", 0, 1.0);
    note.segment.kind = Kind::AssistantNote;
    let config = RerankConfig {
        prose_command_factor: 0.6,
        ..RerankConfig::default()
    };
    let hits = rerank("what was decided", vec![command, note], &config, 2);
    assert_eq!(hits[0].kind, Kind::AssistantNote);
    assert_eq!(hits[1].kind, Kind::Command);
    assert!((hits[0].score - 1.15).abs() < 0.00001);
    assert!((hits[1].score - 0.75).abs() < 0.00001);
}

#[test]
fn identifier_query_keeps_command_at_full_weight() {
    let mut command = candidate("command", 0, 1.0);
    command.segment.kind = Kind::Command;
    let config = RerankConfig {
        prose_command_factor: 0.4,
        ..RerankConfig::default()
    };
    for query in ["src/main.rs", "module::name", "item2", "camelCase"] {
        let hits = rerank(query, vec![command.clone()], &config, 1);
        assert!((hits[0].score - 1.15).abs() < 0.00001);
    }
}

#[test]
fn flag_query_keeps_command_at_full_weight_without_identifier_bonus() {
    let mut command = candidate("command", 0, 1.0);
    command.segment.kind = Kind::Command;
    command.segment.text = "--verbose --dry-run -k".into();
    let config = RerankConfig {
        prose_command_factor: 0.4,
        ..RerankConfig::default()
    };
    for query in ["--verbose", "use --dry-run", "-k"] {
        let hits = rerank(query, vec![command.clone()], &config, 1);
        assert!((hits[0].score - 1.15).abs() < 0.00001, "{query}");
    }
    for query in ["-", "--", "---verbose", "-?"] {
        let hits = rerank(query, vec![command.clone()], &config, 1);
        assert!((hits[0].score - 0.55).abs() < 0.00001, "{query}");
    }
}

#[test]
fn command_factor_one_is_a_no_op() {
    let mut command = candidate("command", 0, 1.0);
    command.segment.kind = Kind::Command;
    let config = RerankConfig {
        prose_command_factor: 1.0,
        ..RerankConfig::default()
    };
    let hits = rerank("what was decided", vec![command], &config, 1);
    assert!((hits[0].score - 1.15).abs() < 0.00001);
}

#[test]
fn exact_identifier_beats_newer_semantic_neighbour() {
    let mut task = candidate("task", 24, 1.0);
    task.segment.kind = Kind::Task;
    task.segment.text = "fix retry deadline".into();
    let mut command = candidate("command", 0, 1.0);
    command.segment.kind = Kind::Command;
    command.segment.text = "deadline_exceeded_in_retry_loop".into();
    let hits = rerank(
        "deadline_exceeded_in_retry_loop",
        vec![task, command],
        &RerankConfig::default(),
        2,
    );
    assert_eq!(hits[0].kind, Kind::Command);
    assert!((hits[0].score - (1.075 + RerankConfig::DEFAULT_EXACT_MATCH_BONUS)).abs() < 0.00001);
    assert_eq!(hits[1].kind, Kind::Task);
    assert!((hits[1].score - 1.15).abs() < 0.00001);
}

const BOUNDARY_TEST_EXACT_MATCH_BONUS: f32 = 0.5;

fn boundary_candidates() -> Vec<Candidate> {
    let mut false_match = candidate("false", 0, 1.0);
    false_match.segment.kind = Kind::AssistantNote;
    false_match.segment.text = "sha1_v100_legacy and my_route_handler_old".into();
    let mut true_match = candidate("true", 0, 0.8);
    true_match.segment.kind = Kind::AssistantNote;
    true_match.segment.text = "Implemented route_handler for payment ledger.".into();
    vec![false_match, true_match]
}

#[test]
fn identifier_boundary_match_ranks_above_substrings() {
    let config = RerankConfig {
        exact_match_bonus: BOUNDARY_TEST_EXACT_MATCH_BONUS,
        ..RerankConfig::default()
    };
    let hits = rerank("v1 route_handler", boundary_candidates(), &config, 2);
    assert_eq!(
        hits[0].text,
        "Implemented route_handler for payment ledger."
    );
    assert!((hits[0].score - 1.2).abs() < 0.00001);
    assert!((hits[1].score - 1.15).abs() < 0.00001);
}

#[test]
fn default_bonus_does_not_lift_a_weaker_partial_boundary_match_above_a_substring_match() {
    let hits = rerank(
        "v1 route_handler",
        boundary_candidates(),
        &RerankConfig::default(),
        2,
    );
    assert_eq!(hits[0].text, "sha1_v100_legacy and my_route_handler_old");
    assert!((hits[0].score - 1.15).abs() < 0.00001);
    assert_eq!(
        hits[1].text,
        "Implemented route_handler for payment ledger."
    );
    let half_bonus = RerankConfig::DEFAULT_EXACT_MATCH_BONUS / 2.0;
    assert!((hits[1].score - (0.95 + half_bonus)).abs() < 0.00001);
}

#[test]
fn partial_identifier_matches_receive_proportional_bonus() {
    let hits = rerank(
        "v1 route_handler",
        vec![candidate("route_handler", 0, 1.0)],
        &RerankConfig::default(),
        1,
    );
    let half_bonus = RerankConfig::DEFAULT_EXACT_MATCH_BONUS / 2.0;
    assert!(
        (hits[0].score - (1.15 + half_bonus)).abs() < 0.00001,
        "{}",
        hits[0].score
    );
}

#[test]
fn identifiers_score_proportional_case_sensitive_matches_in_text_or_path() {
    let mut matched = candidate("match", 0, 1.0);
    matched.segment.text = "run camelCase with item2 and mod::name".into();
    matched.segment.path = Some("src/invoice-worker.rs".into());
    let mut partial = matched.clone();
    partial.segment.source_id = "partial".into();
    partial.segment.text = "run camelcase with item2 and mod::name".into();
    let query = r#""camelCase", (src/invoice-worker.rs) item2 mod::name"#;
    let hits = rerank(query, vec![partial, matched], &RerankConfig::default(), 2);
    let full_bonus = RerankConfig::DEFAULT_EXACT_MATCH_BONUS;
    assert!((hits[0].score - (1.15 + full_bonus)).abs() < 0.00001);
    assert!((hits[1].score - (1.15 + 0.75 * full_bonus)).abs() < 0.00001);
    assert!(hits[0].text.contains("camelCase"));
}

#[test]
fn lowercase_hyphenated_words_are_not_identifiers() {
    for token in ["sign-off", "half-even", "follow-up", "invoice-worker"] {
        assert!(!is_identifier(token), "{token}");
    }
}

#[test]
fn technical_identifiers_remain_identifiers() {
    for token in [
        "X-Tide-Sig-v2",
        "tw_recovery_v3",
        "src/invoice-worker.rs",
        "mod::name",
        "item2",
        "camelCase",
        "invoice-Worker",
    ] {
        assert!(is_identifier(token), "{token}");
    }
}

#[test]
fn lowercase_hyphenated_prose_does_not_boost_file_changes() {
    let mut decision = candidate("decision", 0, 1.0);
    decision.segment.kind = Kind::Decision;
    decision.segment.text = "QA approval owner is Dana.".into();
    let mut file_change = candidate("file_change", 0, 0.8);
    file_change.segment.kind = Kind::FileChange;
    file_change.segment.text = "Update sign-off documentation.".into();
    let hits = rerank(
        "QA sign-off owner",
        vec![decision, file_change],
        &RerankConfig::default(),
        2,
    );
    assert_eq!(hits[0].kind, Kind::Decision);
    assert_eq!(hits[1].kind, Kind::FileChange);
}

#[test]
fn identifier_boundaries_cover_all_identifier_characters() {
    for ch in ['a', '2', 'é', '_', '-'] {
        assert!(!contains_identifier(&format!("{ch}item2"), "item2"));
        assert!(!contains_identifier(&format!("item2{ch}"), "item2"));
    }
    assert!(contains_identifier("(item2),", "item2"));
    assert!(contains_identifier("item2.", "item2"));
    assert!(!contains_identifier("item2.rs", "item2"));
    assert!(contains_identifier("xitem2 item2", "item2"));
    assert!(!contains_identifier("Item2", "item2"));
    assert!(contains_identifier("edited src/foo.rs today", "foo.rs"));
    assert!(contains_identifier("mod::item2", "item2"));
}

#[test]
fn plain_queries_do_not_get_identifier_bonus() {
    let hits = rerank(
        "fix retry deadline 123",
        vec![candidate("fix retry deadline 123", 0, 1.0)],
        &RerankConfig::default(),
        1,
    );
    assert!((hits[0].score - 1.15).abs() < 0.00001);
    for token in ["hello", "123", "foo-", "-foo", "FOO", "foo:bar"] {
        assert!(!is_identifier(token), "{token}");
    }
    for token in [
        "foo_bar",
        "foo.bar",
        "foo/bar",
        "foo::bar",
        "foo-Bar",
        "foo2",
        "camelCase",
    ] {
        assert!(is_identifier(token), "{token}");
    }
}

fn note(source: &str, text: &str, recalled: bool, score: f32) -> Candidate {
    let mut item = candidate(source, 0, score);
    item.segment.kind = Kind::AssistantNote;
    item.segment.text = text.into();
    item.segment.recalled = recalled;
    item
}

#[test]
fn recalled_notes_rank_below_unflagged_candidates_but_are_kept() {
    let candidates = vec![
        note(
            "echo",
            "webhook idempotency keys decision restated",
            true,
            1.0,
        ),
        note("original", "we chose webhook idempotency keys", false, 0.4),
        candidate("seed", 0, 0.2),
    ];
    let hits = rerank("webhook decision", candidates, &RerankConfig::default(), 6);
    let order: Vec<&str> = hits.iter().map(|hit| hit.text.as_str()).collect();
    assert_eq!(order.len(), 3);
    assert_eq!(order[2], "webhook idempotency keys decision restated");
}

#[test]
fn recalled_notes_keep_normal_order_when_nothing_else_is_ranked() {
    let candidates = vec![
        note("echo-a", "answer restated a", true, 1.0),
        note("echo-b", "answer restated b", true, 0.5),
    ];
    let hits = rerank("answer", candidates, &RerankConfig::default(), 6);
    assert_eq!(hits[0].text, "answer restated a");
    assert_eq!(hits.len(), 2);
}

#[test]
fn order_is_unchanged_by_the_recalled_field_when_nothing_is_flagged() {
    let build = || {
        vec![
            note("a", "alpha note", false, 0.9),
            candidate("b", 3, 0.7),
            note("c", "gamma note", false, 0.5),
        ]
    };
    let first: Vec<_> = rerank("alpha", build(), &RerankConfig::default(), 6)
        .into_iter()
        .map(|hit| hit.id)
        .collect();
    let mut flagged_all = build();
    for item in &mut flagged_all {
        item.segment.recalled = true;
    }
    let second: Vec<_> = rerank("alpha", flagged_all, &RerankConfig::default(), 6)
        .into_iter()
        .map(|hit| hit.id)
        .collect();
    assert_eq!(first, second);
}

fn keyed(source: &str, key: &str, kind: Kind, hours: i64, score: f32) -> Candidate {
    let mut item = candidate(source, hours, score);
    item.segment.kind = kind;
    item.segment.key = Some(key.into());
    item
}

fn latest_of(candidates: &[&Candidate]) -> LatestKeys {
    let mut latest = LatestKeys::new();
    for (key, value) in crate::key::latest_per_key(candidates.iter().map(|item| &item.segment)) {
        latest.insert(("p".to_owned(), key), value);
    }
    latest
}

#[test]
fn superseded_notes_rank_after_current_notes_regardless_of_score() {
    let old = keyed("old", "release.codename", Kind::Decision, 0, 1.0);
    let new = keyed("new", "release.codename", Kind::Constraint, 5, 0.1);
    let plain = candidate("plain", 0, 0.05);
    let latest = latest_of(&[&old, &new]);
    let hits = rerank_keyed(
        "codename",
        vec![old, new, plain],
        &RerankConfig::default(),
        6,
        &latest,
    );
    let order: Vec<&str> = hits.iter().map(|hit| hit.text.as_str()).collect();
    assert_eq!(order, ["new", "old", "plain"]);
    assert_eq!(
        hits.iter().map(|hit| hit.superseded).collect::<Vec<_>>(),
        [false, true, false]
    );
    assert_eq!(hits[0].key.as_deref(), Some("release.codename"));
    assert_eq!(hits[2].key, None);
}

#[test]
fn current_recalled_note_beats_superseded_unrecalled_note() {
    let mut old = keyed("old", "k.v", Kind::AssistantNote, 0, 1.0);
    old.segment.text = "old value".into();
    let mut new = keyed("new", "k.v", Kind::AssistantNote, 5, 0.2);
    new.segment.text = "new value restated".into();
    new.segment.recalled = true;
    let latest = latest_of(&[&old, &new]);
    let hits = rerank_keyed(
        "value",
        vec![old, new],
        &RerankConfig::default(),
        6,
        &latest,
    );
    assert_eq!(hits[0].text, "new value restated");
    assert!(!hits[0].superseded);
    assert!(hits[1].superseded);
}

#[test]
fn different_keys_on_one_topic_do_not_suppress_each_other() {
    let first = keyed("a", "release.codename", Kind::Decision, 0, 1.0);
    let second = keyed("b", "release.version", Kind::Decision, 5, 0.9);
    let latest = latest_of(&[&first, &second]);
    let hits = rerank_keyed(
        "release",
        vec![first, second],
        &RerankConfig::default(),
        6,
        &latest,
    );
    assert!(hits.iter().all(|hit| !hit.superseded));
}

#[test]
fn ranking_without_keys_is_identical_with_or_without_a_latest_map() {
    let build = || {
        vec![
            note("a", "alpha note", false, 0.9),
            candidate("b", 3, 0.7),
            note("c", "gamma note", true, 0.5),
            candidate("d", 1, 0.4),
        ]
    };
    let baseline = rerank("alpha", build(), &RerankConfig::default(), 6);
    let mut latest = LatestKeys::new();
    latest.insert(
        ("p".to_owned(), "other".to_owned()),
        KeyLatest {
            ts: "2026-01-01T00:00:00Z".parse().unwrap(),
            id: Uuid::from_u128(1),
            harness: "h".into(),
            session: "s".into(),
            source_id: "x".into(),
        },
    );
    let keyed_run = rerank_keyed("alpha", build(), &RerankConfig::default(), 6, &latest);
    assert_eq!(baseline, keyed_run);
    assert!(
        baseline
            .iter()
            .all(|hit| hit.key.is_none() && !hit.superseded)
    );
    let json = serde_json::to_value(&baseline[0]).unwrap();
    assert!(json.get("key").is_none());
    assert!(json.get("superseded").is_none());
}

fn currents_of(items: &[&Candidate]) -> HashMap<(String, String), Segment> {
    let latest = latest_of(items);
    let mut currents = HashMap::new();
    for item in items {
        let key = item.segment.key.clone().unwrap();
        let group = ("p".to_owned(), key);
        if latest[&group].is_same_note(&item.segment) {
            currents.insert(group, item.segment.clone());
        }
    }
    currents
}

fn texts(hits: &[SearchHit]) -> Vec<&str> {
    hits.iter().map(|hit| hit.text.as_str()).collect()
}

fn arranged(
    query: &str,
    candidates: Vec<Candidate>,
    all: &[&Candidate],
    k: usize,
) -> Vec<SearchHit> {
    rerank_with_currents(
        query,
        candidates,
        &RerankConfig::default(),
        k,
        &latest_of(all),
        &currents_of(all),
    )
}

#[test]
fn wording_drift_inserts_current_at_the_old_notes_position() {
    let old = keyed("old", "k.v", Kind::AssistantNote, 0, 0.9);
    let new = keyed("new", "k.v", Kind::AssistantNote, 5, 0.1);
    let others = [
        candidate("a", 0, 1.0),
        candidate("b", 0, 0.8),
        candidate("c", 0, 0.7),
    ];
    let mut candidates = vec![old.clone()];
    candidates.extend(others);
    let hits = arranged("q", candidates, &[&old, &new], 3);
    assert_eq!(texts(&hits), ["a", "new", "old"]);
    assert_eq!(
        hits.iter().map(|hit| hit.superseded).collect::<Vec<_>>(),
        [false, false, true]
    );
}

#[test]
fn historical_query_puts_current_first_then_old() {
    let old = keyed("old", "k.v", Kind::AssistantNote, 0, 1.0);
    let new = keyed("new", "k.v", Kind::AssistantNote, 5, 0.1);
    let hits = arranged(
        "q",
        vec![old.clone(), candidate("a", 0, 0.5)],
        &[&old, &new],
        2,
    );
    assert_eq!(texts(&hits), ["new", "old"]);
}

#[test]
fn only_newest_superseded_version_sits_next_to_current() {
    let v1 = keyed("v1", "k.v", Kind::AssistantNote, 0, 1.0);
    let v2 = keyed("v2", "k.v", Kind::AssistantNote, 1, 0.9);
    let v3 = keyed("v3", "k.v", Kind::AssistantNote, 2, 0.8);
    let current = keyed("cur", "k.v", Kind::AssistantNote, 9, 0.1);
    let hits = arranged(
        "q",
        vec![v1.clone(), v2.clone(), v3.clone(), candidate("a", 0, 0.5)],
        &[&v1, &v2, &v3, &current],
        6,
    );
    assert_eq!(texts(&hits), ["cur", "v3", "a", "v1", "v2"]);
}

#[test]
fn current_that_outranks_its_group_keeps_its_position() {
    let old = keyed("old", "k.v", Kind::AssistantNote, 0, 0.2);
    let new = keyed("new", "k.v", Kind::AssistantNote, 1, 1.0);
    let hits = arranged(
        "q",
        vec![old.clone(), new.clone(), candidate("a", 1, 0.9)],
        &[&old, &new],
        6,
    );
    assert_eq!(texts(&hits), ["new", "old", "a"]);
}

#[test]
fn recalled_current_is_placed_by_the_group_rule() {
    let old = keyed("old", "k.v", Kind::AssistantNote, 0, 1.0);
    let mut new = keyed("new", "k.v", Kind::AssistantNote, 5, 0.2);
    new.segment.recalled = true;
    let hits = arranged(
        "q",
        vec![old.clone(), new.clone(), candidate("a", 0, 0.5)],
        &[&old, &new],
        6,
    );
    assert_eq!(texts(&hits)[..2], ["new", "old"]);
}

fn explained_options<'a>(
    config: &'a RerankConfig,
    policy: &'a MemoryPolicy,
    latest: &'a LatestKeys,
    currents: &'a HashMap<(String, String), Segment>,
) -> RerankOptions<'a> {
    RerankOptions {
        config,
        policy,
        latest,
        currents,
        explain: true,
    }
}

#[test]
fn explanation_factors_reconstruct_each_final_score() {
    let config = RerankConfig::default();
    let policy = MemoryPolicy::default();
    let latest = LatestKeys::new();
    let currents = HashMap::new();
    let question = candidate("Who is the QA sign-off owner?", 0, 1.0);
    let mut command = candidate("cargo test --workspace", 2, 0.6);
    command.segment.kind = Kind::Command;
    let absence = candidate("I could not find the QA owner.", 1, 0.8);
    let hits = rerank_with(
        "QA sign-off owner",
        vec![question, command, absence],
        3,
        &explained_options(&config, &policy, &latest, &currents),
    );
    assert_eq!(hits.len(), 3);
    for hit in &hits {
        let explanation = hit.explain.as_ref().unwrap();
        let factored = explanation.normalized_fused_score
            * explanation.question_factor
            * explanation.absence_factor
            * explanation.prose_command_factor;
        let rebuilt = factored + explanation.recency + explanation.identifier_bonus;
        assert!((rebuilt - hit.score).abs() < 1e-6);
        assert_eq!(explanation.final_score, hit.score);
    }
    let by_text = |text: &str| {
        hits.iter()
            .find(|hit| hit.text == text)
            .and_then(|hit| hit.explain.clone())
            .unwrap()
    };
    assert_eq!(
        by_text("Who is the QA sign-off owner?").question_factor,
        config.question_request_factor
    );
    assert_eq!(
        by_text("cargo test --workspace").prose_command_factor,
        config.prose_command_factor
    );
    assert_eq!(by_text("cargo test --workspace").question_factor, 1.0);
    assert_eq!(
        by_text("I could not find the QA owner.").absence_factor,
        config.absence_factor
    );
}

#[test]
fn explanation_is_absent_unless_requested() {
    let hits = rerank(
        "QA owner",
        vec![candidate("Record the QA owner.", 0, 1.0)],
        &RerankConfig::default(),
        1,
    );
    assert!(hits.iter().all(|hit| hit.explain.is_none()));
    let json = serde_json::to_value(&hits[0]).unwrap();
    assert!(json.get("explain").is_none());
}

const EXPORT_BATCH_64: &str = "The nightly export job writes compressed batches to the archive bucket with a batch size of 64";
const EXPORT_BATCH_128: &str = "The nightly export job writes compressed batches to the archive bucket with a batch size of 128";

fn timed_note(source: &str, text: &str, hours: i64, score: f32) -> Candidate {
    let mut item = note(source, text, false, score);
    item.segment.ts += Duration::hours(hours);
    item
}

fn version_pair() -> (Candidate, Candidate) {
    (
        timed_note("older", EXPORT_BATCH_64, 0, 1.0),
        timed_note("newer", EXPORT_BATCH_128, 1, 0.5),
    )
}

fn without_reordering() -> RerankConfig {
    RerankConfig {
        defer_restatements: false,
        order_versions_newest_first: false,
        ..RerankConfig::default()
    }
}

#[test]
fn newer_version_takes_the_older_versions_position() {
    assert!(
        crate::equivalence::shingle_jaccard(EXPORT_BATCH_64, EXPORT_BATCH_128)
            >= RerankConfig::DEFAULT_VERSION_SIMILARITY
    );
    let (older, newer) = version_pair();
    let filler = timed_note("filler", "Logs rotate weekly on the build host", 0, 0.8);
    let candidates = vec![older, filler, newer];
    let scored = rerank(
        "nightly export",
        candidates.clone(),
        &without_reordering(),
        6,
    );
    assert_eq!(
        texts(&scored),
        [
            EXPORT_BATCH_64,
            "Logs rotate weekly on the build host",
            EXPORT_BATCH_128
        ]
    );
    let hits = rerank("nightly export", candidates, &RerankConfig::default(), 6);
    assert_eq!(
        texts(&hits),
        [
            EXPORT_BATCH_128,
            "Logs rotate weekly on the build host",
            EXPORT_BATCH_64
        ]
    );
    assert_eq!(hits[0].score, scored[2].score);
    assert_eq!(hits[2].score, scored[0].score);
}

#[test]
fn ineligible_or_dissimilar_pairs_keep_scored_order() {
    let (older, newer) = version_pair();
    let mut decision = newer.clone();
    decision.segment.kind = Kind::Decision;
    let mut keyed_older = older.clone();
    keyed_older.segment.key = Some("export.batch".into());
    let mut recalled_newer = newer.clone();
    recalled_newer.segment.recalled = true;
    let mut task_older = older.clone();
    task_older.segment.kind = Kind::Task;
    task_older.segment.session = "s1".into();
    let mut task_newer = newer.clone();
    task_newer.segment.kind = Kind::Task;
    task_newer.segment.session = "s2".into();
    let dissimilar_older = timed_note("older", "Batch size 64 for nightly export", 0, 1.0);
    let dissimilar_newer = timed_note("newer", "Batch size 128 for nightly export", 1, 0.5);
    let cases = [
        vec![older.clone(), decision],
        vec![keyed_older, newer],
        vec![older, recalled_newer],
        vec![task_older, task_newer],
        vec![dissimilar_older, dissimilar_newer],
    ];
    for candidates in cases {
        let expected = rerank(
            "nightly export",
            candidates.clone(),
            &without_reordering(),
            6,
        );
        let hits = rerank("nightly export", candidates, &RerankConfig::default(), 6);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits, expected);
    }
}

#[test]
fn versions_outside_the_order_window_are_not_moved() {
    let (older, newer) = version_pair();
    let mut candidates = vec![older];
    for index in 0..RerankConfig::VERSION_ORDER_WINDOW {
        candidates.push(timed_note(
            &format!("filler-{index}"),
            &format!("filler {index}"),
            0,
            0.9 - index as f32 * 0.001,
        ));
    }
    let mut newer = newer;
    newer.fused_score = 0.1;
    candidates.push(newer);
    let hits = rerank("nightly export", candidates, &RerankConfig::default(), 100);
    assert_eq!(hits.len(), RerankConfig::VERSION_ORDER_WINDOW + 2);
    assert_eq!(hits[0].text, EXPORT_BATCH_64);
    assert_eq!(hits.last().unwrap().text, EXPORT_BATCH_128);
}

#[test]
fn restatements_from_other_sources_move_after_all_other_candidates() {
    let candidates = vec![
        timed_note("first", "Use SQLite for storage.", 0, 1.0),
        timed_note("echo", "use sqlite   for storage", 0, 0.9),
        timed_note("other", "Logs rotate weekly on the build host", 0, 0.5),
        timed_note("last", "Deploys need two approvals", 0, 0.3),
    ];
    let hits = rerank("storage", candidates, &RerankConfig::default(), 6);
    assert_eq!(
        texts(&hits),
        [
            "Use SQLite for storage.",
            "Logs rotate weekly on the build host",
            "Deploys need two approvals",
            "use sqlite   for storage",
        ]
    );
}

#[test]
fn changed_values_and_other_kinds_are_not_deferred() {
    let config = RerankConfig {
        order_versions_newest_first: false,
        ..RerankConfig::default()
    };
    let mut decision_echo = timed_note("decision", "use sqlite for storage", 0, 0.8);
    decision_echo.segment.kind = Kind::Decision;
    let candidates = vec![
        timed_note("older", EXPORT_BATCH_64, 0, 1.0),
        timed_note("newer", EXPORT_BATCH_128, 0, 0.9),
        timed_note("first", "Use SQLite for storage.", 0, 0.85),
        decision_echo,
        timed_note("other", "Logs rotate weekly on the build host", 0, 0.5),
    ];
    let expected = rerank("storage", candidates.clone(), &without_reordering(), 6);
    assert_eq!(rerank("storage", candidates, &config, 6), expected);
}

#[test]
fn disabled_reordering_keeps_scored_order() {
    let (older, newer) = version_pair();
    let candidates = vec![
        older,
        timed_note("first", "Use SQLite for storage.", 0, 0.9),
        timed_note("echo", "use sqlite for storage", 0, 0.85),
        timed_note("other", "Logs rotate weekly on the build host", 0, 0.7),
        newer,
    ];
    let disabled = rerank("storage", candidates.clone(), &without_reordering(), 6);
    assert_eq!(
        texts(&disabled),
        [
            EXPORT_BATCH_64,
            "Use SQLite for storage.",
            "use sqlite for storage",
            "Logs rotate weekly on the build host",
            EXPORT_BATCH_128,
        ]
    );
    let scores = disabled.iter().map(|hit| hit.score).collect::<Vec<_>>();
    assert!(scores.windows(2).all(|pair| pair[0] >= pair[1]));
    let enabled = rerank("storage", candidates, &RerankConfig::default(), 6);
    assert_eq!(
        texts(&enabled),
        [
            EXPORT_BATCH_128,
            "Use SQLite for storage.",
            "Logs rotate weekly on the build host",
            EXPORT_BATCH_64,
            "use sqlite for storage",
        ]
    );
}
