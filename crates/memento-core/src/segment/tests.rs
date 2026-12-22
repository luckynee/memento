use super::*;
use crate::protocol::ToolCall;
use serde_json::{Value, json};
use std::collections::HashSet;

fn item(role: Role, text: &str) -> IngestItem {
    IngestItem {
        source_id: "source".into(),
        ts: "2026-11-18T10:00:00Z".parse().unwrap(),
        role,
        text: text.into(),
        injected: false,
        recalled: false,
        reasoning: false,
        key: None,
        kind_hint: None,
        tool: None,
    }
}

fn tool_item(name: &str, input: Value, output: Option<&str>, ok: bool) -> IngestItem {
    let mut item = item(Role::Tool, "ignored");
    item.tool = Some(ToolCall {
        name: name.into(),
        input,
        output: output.map(str::to_owned),
        ok,
    });
    item
}

fn run(items: Vec<IngestItem>, policy: &SegmentPolicy) -> SegmentOutcome {
    segment_items(
        &IngestRequest {
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            items,
        },
        policy,
    )
}

#[test]
fn user_and_assistant_hints() {
    let mut items = vec![item(Role::User, "request")];
    for hint in [
        None,
        Some(Kind::Decision),
        Some(Kind::Constraint),
        Some(Kind::Task),
        Some(Kind::Command),
    ] {
        let mut assistant = item(Role::Assistant, "note");
        assistant.kind_hint = hint;
        items.push(assistant);
    }
    let outcome = run(items, &SegmentPolicy::default());
    assert_eq!(
        outcome.segments.iter().map(|s| s.kind).collect::<Vec<_>>(),
        vec![
            Kind::UserRequest,
            Kind::AssistantNote,
            Kind::Decision,
            Kind::Constraint,
            Kind::Task,
            Kind::AssistantNote
        ]
    );
    assert_eq!(outcome.segments[0].text, "request");
    assert_eq!(outcome.skipped, 0);
    for (hint, expected) in [
        (Some(Kind::Decision), Kind::Decision),
        (Some(Kind::Constraint), Kind::Constraint),
        (Some(Kind::Task), Kind::UserRequest),
        (Some(Kind::Command), Kind::UserRequest),
        (None, Kind::UserRequest),
    ] {
        let mut user = item(Role::User, "user text");
        user.kind_hint = hint;
        assert_eq!(
            run(vec![user], &SegmentPolicy::default()).segments[0].kind,
            expected
        );
    }
}

#[test]
fn reasoning_assistant_is_segmented_separately_and_tool_flag_is_ignored() {
    let mut reasoning = item(Role::Assistant, "I should verify the stored value.");
    reasoning.reasoning = true;
    let mut tool = tool_item("bash", json!({"command": "echo ok"}), Some("ok"), true);
    tool.reasoning = true;
    let outcome = run(vec![reasoning, tool], &SegmentPolicy::default());
    assert_eq!(
        outcome
            .segments
            .iter()
            .map(|segment| segment.kind)
            .collect::<Vec<_>>(),
        vec![Kind::Reasoning, Kind::Command]
    );
}

#[test]
fn shell_command_headers_are_added_only_to_later_chunks() {
    let policy = SegmentPolicy {
        chunk_max_chars: 180,
        chunk_overlap_chars: 20,
        ..SegmentPolicy::default()
    };
    let command = "cd /workspace; set -e && # ignored\ncargo test";
    let output = "output line with enough words ".repeat(30);
    let outcome = run(
        vec![tool_item(
            "bash",
            json!({"command": command}),
            Some(&output),
            true,
        )],
        &policy,
    );
    assert!(outcome.segments.len() > 1);
    assert!(!outcome.segments[0].text.starts_with("[command: "));
    assert!(
        outcome.segments[1]
            .text
            .starts_with("[command: cargo test]\n")
    );
    assert!(
        outcome
            .segments
            .iter()
            .all(|segment| segment.text.chars().count() <= policy.chunk_max_chars)
    );
}

#[test]
fn short_empty_and_non_command_tool_text_keep_their_existing_chunking() {
    let short = run(
        vec![tool_item(
            "bash",
            json!({"command": "cargo test"}),
            Some("short output"),
            true,
        )],
        &SegmentPolicy::default(),
    );
    assert_eq!(short.segments[0].text, "cargo test\nshort output");

    let empty_command = run(
        vec![tool_item(
            "bash",
            json!({"command": ""}),
            Some("output"),
            true,
        )],
        &SegmentPolicy::default(),
    );
    assert_eq!(empty_command.segments[0].text, "output");
    assert!(
        empty_command
            .segments
            .iter()
            .all(|segment| !segment.text.starts_with("[command: "))
    );

    let file_change = run(
        vec![tool_item(
            "edit",
            json!({"filePath":"src/lib.rs","newString":"changed"}),
            Some(""),
            true,
        )],
        &SegmentPolicy::default(),
    );
    assert!(!file_change.segments[0].text.starts_with("[command: "));
}

#[test]
fn skips_only_unkeyed_bare_assistant_acknowledgements() {
    let mut keyed_acknowledgement = item(Role::Assistant, "Got it.");
    keyed_acknowledgement.key = Some("task.status".into());
    let mut decision_acknowledgement = item(Role::Assistant, "Got it.");
    decision_acknowledgement.kind_hint = Some(Kind::Decision);
    let outcome = run(
        vec![
            item(Role::Assistant, "Great."),
            item(Role::User, "Got it."),
            decision_acknowledgement,
            keyed_acknowledgement,
        ],
        &SegmentPolicy::default(),
    );

    assert_eq!(outcome.skipped, 1);
    assert_eq!(
        outcome
            .segments
            .iter()
            .map(|segment| segment.kind)
            .collect::<Vec<_>>(),
        [Kind::UserRequest, Kind::Decision, Kind::AssistantNote]
    );
    assert_eq!(outcome.segments[0].text, "Got it.");
    assert_eq!(outcome.segments[1].text, "Got it.");
    assert_eq!(outcome.segments[2].key.as_deref(), Some("task.status"));
}

#[test]
fn detects_explicit_user_decisions_and_constraints() {
    let cases = [
        (
            "For this Flask-based checkout service, record these agreed project decisions: We chose webhook idempotency keys over automatic retries because duplicate charges occurred in March. Never modify the legacy v1 checkout API. The upcoming release codename is Lantern. Please acknowledge these decisions.",
            Kind::Decision,
        ),
        (
            "We decided to use SQLite for local storage.",
            Kind::Decision,
        ),
        ("We chose Rust for the daemon.", Kind::Decision),
        (
            "We agreed to keep the public API backward compatible.",
            Kind::Decision,
        ),
        (
            "Decision: use a separate worker for imports.",
            Kind::Decision,
        ),
        (
            "Decision for the record: we choose Kafka over Pulsar.",
            Kind::Decision,
        ),
        (
            "Decision correction: use seven attempts instead of six.",
            Kind::Decision,
        ),
        (
            "We decided to use SQLite. What should we test next?",
            Kind::Decision,
        ),
        (
            "Decision: keep the public API stable. Can you check the tests?",
            Kind::Decision,
        ),
        (
            "Decisions:\n\n1. Keep re-embedding migrated rows.",
            Kind::Decision,
        ),
        (
            "Decisions (primary), implement them:\n1. Preserve backward compatibility.",
            Kind::Decision,
        ),
        (
            "The user chose: violet for the project branding.",
            Kind::Decision,
        ),
        (
            "Please record this project decision: the release is named Lantern.",
            Kind::Decision,
        ),
        (
            "Record these agreed decisions: deploy on Fridays.",
            Kind::Decision,
        ),
        (
            "Remember that the production API must always return a version header.",
            Kind::Constraint,
        ),
        ("The service must never log credentials.", Kind::Constraint),
        ("Never modify the legacy v1 checkout API.", Kind::Constraint),
        (
            "Never change the production database schema.",
            Kind::Constraint,
        ),
        (
            "From now on, always retain audit records.",
            Kind::Constraint,
        ),
    ];
    for (text, expected) in cases {
        let outcome = run(vec![item(Role::User, text)], &SegmentPolicy::default());
        assert_eq!(outcome.segments[0].kind, expected, "{text}");
        assert_eq!(outcome.segments[0].text, text);
    }
}

#[test]
fn ignores_task_questions_quotes_and_assistant_text() {
    let cases = [
        "Do not edit files or use subagents",
        "Do not edit files or delegate",
        "don't change anything yet",
        "never mind",
        "What did we decide about storage?",
        "Why did we choose SQLite?",
        "Did we decide to use SQLite?",
        "Can you tell me what we agreed on?",
        "From your memento memory: the release 4.2.0 checklist and which queue we chose.",
        "From your memento context: the version 4.2.0 release and which queue we chose.",
        "From your memento, which event bus did we choose?",
        "Using memory, what did we decide about storage?",
        "Do you remember which language we chose?",
        "Check memory for what we decided about the API.",
        "Please tell me which language we chose?",
        "What was the decision: retry or fail?",
        "```text\nWe decided to use SQLite.\n```",
        "The example is `we chose SQLite`.",
        "The transcript says \"we decided to use SQLite\".",
        "> We decided to use SQLite",
        "    We decided to use SQLite",
        "<system-reminder>We decided to use SQLite.</system-reminder>Check the tests.",
        "Never change anything yet.",
        "Never touch those files during this task.",
        "Please investigate the failing tests.",
        "We discussed using SQLite.",
        "From now on, run this test once.",
        "Decision: lift the no-message rule for exactly one warm-up turn.",
        "You are a subagent spawned by another session.\nThe demo says never modify the legacy API.",
    ];
    for text in cases {
        let outcome = run(vec![item(Role::User, text)], &SegmentPolicy::default());
        assert_eq!(outcome.segments[0].kind, Kind::UserRequest, "{text}");
    }
    let assistant = item(Role::Assistant, "We decided to use SQLite.");
    assert_eq!(
        run(vec![assistant], &SegmentPolicy::default()).segments[0].kind,
        Kind::AssistantNote
    );
    let mut injected = item(Role::User, "We decided to use SQLite.");
    injected.injected = true;
    assert!(
        run(vec![injected], &SegmentPolicy::default())
            .segments
            .is_empty()
    );
    let mut hinted = item(Role::User, "We decided to use SQLite.");
    hinted.kind_hint = Some(Kind::Constraint);
    assert_eq!(
        run(vec![hinted], &SegmentPolicy::default()).segments[0].kind,
        Kind::Constraint
    );
    let mut unsupported_hint = item(Role::User, "We decided to use SQLite.");
    unsupported_hint.kind_hint = Some(Kind::Task);
    assert_eq!(
        run(vec![unsupported_hint], &SegmentPolicy::default()).segments[0].kind,
        Kind::UserRequest
    );
}

#[test]
fn memory_lookup_instructions_and_embedded_questions_are_not_decisions() {
    for text in [
        "First call memory_search to find what retry limit we decided for payment webhooks and state it. Then create src/webhook.py",
        "Run memento search for the queue we decided on",
        "Please search your memory for the database we chose",
        "Look up in memory the cache we agreed on",
        "Recall what we agreed about retries",
        "Remind me which option we chose",
        "Tell me which option we chose",
        "Check whether we agreed on a limit",
        "Find what retry limit we decided",
        "Tell me why we chose SQLite",
        "Explain how we agreed on the schema",
    ] {
        let outcome = run(vec![item(Role::User, text)], &SegmentPolicy::default());
        assert_ne!(outcome.segments[0].kind, Kind::Decision, "{text}");
    }
}

#[test]
fn plain_decision_statements_stay_decisions() {
    for text in [
        "We decided to use SQLite because it is simple.",
        "Record these project decisions: use SQLite, retry 5 times.",
        "Given the load, we chose Postgres.",
        "Okay. We agreed on five retries.",
    ] {
        let outcome = run(vec![item(Role::User, text)], &SegmentPolicy::default());
        assert_eq!(outcome.segments[0].kind, Kind::Decision, "{text}");
    }
}

#[test]
fn question_veto_is_scoped_to_the_matching_sentence() {
    for text in [
        "From your memento memory, which queue did we choose? We decided to use SQLite.",
        "Using memory, what did we decide? Decision: retain the public API.",
        "We chose SQLite. From your memento, which queue did we choose?",
    ] {
        let outcome = run(vec![item(Role::User, text)], &SegmentPolicy::default());
        assert_eq!(outcome.segments[0].kind, Kind::Decision, "{text}");
    }
}

#[test]
fn edit_tools_capture_path_and_truncate_input() {
    let policy = SegmentPolicy {
        edit_input_max_chars: 8,
        ..SegmentPolicy::default()
    };
    for name in ["EDIT", "write", "patch", "apply_patch", "multiedit"] {
        let outcome = run(
            vec![tool_item(
                name,
                json!({"filePath": "é.rs", "path": "other", "diff": "🙂🙂🙂🙂🙂🙂🙂🙂🙂"}),
                Some("ignored"),
                true,
            )],
            &policy,
        );
        let segment = &outcome.segments[0];
        assert_eq!(segment.kind, Kind::FileChange);
        assert_eq!(segment.path.as_deref(), Some("é.rs"));
        assert!(segment.text.starts_with(&format!("{name} é.rs\n")));
        assert!(segment.text.contains("...[truncated "));
        assert!(!segment.text.contains("ignored"));
    }
    assert_eq!(
        truncate_prefix("é界🙂abc", 3),
        "é界🙂...[truncated 3 chars]"
    );
}

#[test]
fn shell_tools_include_output_tail_for_both_statuses() {
    let policy = SegmentPolicy {
        failed_output_max_chars: 3,
        successful_output_max_chars: 4,
        ..SegmentPolicy::default()
    };
    for name in ["bash", "SHELL"] {
        let success = run(
            vec![tool_item(
                name,
                json!({"command": "run"}),
                Some("secret output"),
                true,
            )],
            &policy,
        );
        assert_eq!(success.segments[0].kind, Kind::Command);
        assert_eq!(
            success.segments[0].text,
            "run\nse\n...[9 chars omitted]...\nut"
        );
        let failure = run(
            vec![tool_item(
                name,
                json!({"command": "run"}),
                Some("é界🙂abc"),
                false,
            )],
            &policy,
        );
        assert_eq!(
            failure.segments[0].text,
            "run\nExit status: failed\né\n...[3 chars omitted]...\nbc"
        );
        for output in [None, Some("")] {
            let outcome = run(
                vec![tool_item(name, json!({"command": "run"}), output, true)],
                &policy,
            );
            assert_eq!(outcome.segments[0].text, "run");
        }
    }
}

#[test]
fn shell_commands_are_truncated_after_file_path_detection() {
    let command = format!(
        "echo {}\n{}",
        "x".repeat(SegmentPolicy::DEFAULT_COMMAND_MAX_CHARS),
        "y".repeat(200)
    );
    let outcome = run(
        vec![tool_item(
            "bash",
            json!({"command": command}),
            Some("result"),
            true,
        )],
        &SegmentPolicy::default(),
    );
    assert_eq!(outcome.segments[0].text, "echo ");

    let short_command = run(
        vec![tool_item(
            "bash",
            json!({"command": "echo short"}),
            Some("result"),
            true,
        )],
        &SegmentPolicy::default(),
    );
    assert_eq!(short_command.segments[0].text, "echo short\nresult");

    let file_path = "src/".to_owned() + &"a".repeat(600) + ".rs";
    let file_command = format!("cat \"{file_path}\"");
    let file_paths = vec![file_path];
    let file_ref = run(
        vec![tool_item(
            "bash",
            json!({"command": file_command}),
            Some("ignored output"),
            true,
        )],
        &SegmentPolicy::default(),
    );
    assert_eq!(file_ref.segments[0].kind, Kind::FileRef);
    assert_eq!(file_ref.segments[0].paths, file_paths);

    let failed_command_text = "x".repeat(SegmentPolicy::DEFAULT_COMMAND_MAX_CHARS + 1);
    let failed_command = run(
        vec![tool_item(
            "bash",
            json!({"command": failed_command_text}),
            Some("failure"),
            false,
        )],
        &SegmentPolicy::default(),
    );
    assert!(failed_command.segments[0].text.starts_with("x"));
}

#[test]
fn completed_commands_reporting_nonzero_exit_use_failure_rendering() {
    let policy = SegmentPolicy {
        failed_output_max_chars: 40,
        successful_output_max_chars: 4,
        ..SegmentPolicy::default()
    };
    let reported_failure = run(
        vec![tool_item(
            "bash",
            json!({"command": "run"}),
            Some("error: missing file\nExit code: 2"),
            true,
        )],
        &policy,
    );
    assert_eq!(
        reported_failure.segments[0].text,
        "run\nerror: missing file\nExit code: 2"
    );
    let reported_success = run(
        vec![tool_item(
            "bash",
            json!({"command": "run"}),
            Some("all good\nExit code: 0"),
            true,
        )],
        &policy,
    );
    assert_eq!(
        reported_success.segments[0].text,
        "run\nal\n...[17 chars omitted]...\n 0"
    );
    assert!(reports_nonzero_exit("Process exited with code 1"));
    assert!(reports_nonzero_exit("Exit status: failed"));
    assert!(!reports_nonzero_exit("exit code: 0\nok"));
    assert!(!reports_nonzero_exit("no exit line"));
}

#[test]
fn failed_commands_preserve_or_add_exit_status_after_truncation() {
    let policy = SegmentPolicy {
        failed_output_max_chars: 10,
        ..SegmentPolicy::default()
    };
    for (output, expected) in [
        (None, "run\nExit status: failed".to_string()),
        (
            Some("Exit code: 7\nlong output tail"),
            "run\nExit code: 7\nExit \n...[19 chars omitted]...\n tail".to_string(),
        ),
    ] {
        let outcome = run(
            vec![tool_item("bash", json!({"command": "run"}), output, false)],
            &policy,
        );
        assert_eq!(outcome.segments[0].text, expected);
    }
    let outcome = run(
        vec![tool_item(
            "bash",
            json!({"command": "run"}),
            Some("Exit code: 7"),
            false,
        )],
        &SegmentPolicy::default(),
    );
    assert_eq!(outcome.segments[0].text, "run\nExit code: 7");
    for header in [
        "Exit code 1",
        "exit code 1",
        "EXIT CODE: 1",
        "process EXITED with CODE 1",
    ] {
        let output = format!("{header}\n{}", "x".repeat(100));
        let outcome = run(
            vec![tool_item(
                "bash",
                json!({"command": "run"}),
                Some(&output),
                false,
            )],
            &policy,
        );
        assert!(
            outcome.segments[0]
                .text
                .starts_with(&format!("run\n{header}\n"))
        );
        assert!(!outcome.segments[0].text.contains("Exit status: failed"));
    }
}

#[test]
fn long_successful_output_keeps_head_and_tail_without_splitting_characters() {
    let policy = SegmentPolicy {
        successful_output_max_chars: 10,
        ..SegmentPolicy::default()
    };
    let outcome = run(
        vec![tool_item(
            "bash",
            json!({"command": "run"}),
            Some("abcde12345last"),
            true,
        )],
        &policy,
    );
    assert_eq!(
        outcome.segments[0].text,
        "run\nabcde\n...[4 chars omitted]...\n5last"
    );

    let output = format!("{}界{}", "a".repeat(5), "z".repeat(5));
    let outcome = run(
        vec![tool_item(
            "bash",
            json!({"command": "run"}),
            Some(&output),
            true,
        )],
        &policy,
    );
    assert_eq!(
        outcome.segments[0].text,
        "run\naaaaa\n...[1 chars omitted]...\nzzzzz"
    );

    let exact_limit = "abcde12345";
    let outcome = run(
        vec![tool_item(
            "bash",
            json!({"command": "run"}),
            Some(exact_limit),
            true,
        )],
        &policy,
    );
    assert_eq!(outcome.segments[0].text, format!("run\n{exact_limit}"));
}

#[test]
fn long_failed_output_keeps_exit_header_and_real_tail() {
    let policy = SegmentPolicy {
        failed_output_max_chars: 10,
        ..SegmentPolicy::default()
    };
    let outcome = run(
        vec![tool_item(
            "bash",
            json!({"command": "run"}),
            Some("abcde12345last"),
            false,
        )],
        &policy,
    );
    assert!(
        outcome.segments[0]
            .text
            .starts_with("run\nExit status: failed\n")
    );
    assert!(outcome.segments[0].text.ends_with("5last"));
    assert!(outcome.segments[0].text.contains("[4 chars omitted]"));
}

#[test]
fn simple_shell_file_views_store_paths_without_contents() {
    for (command, expected) in [
        ("cat src/part18.rs", vec!["src/part18.rs"]),
        ("cat -n 'a b.rs' \"c.rs\"", vec!["a b.rs", "c.rs"]),
        ("head -10 a.rs", vec!["a.rs"]),
        ("head -n 5 a.rs", vec!["a.rs"]),
        ("tail -20 a.rs", vec!["a.rs"]),
        ("tail -n 5 a.rs", vec!["a.rs"]),
        ("nl a.rs", vec!["a.rs"]),
        ("nl -ba a.rs", vec!["a.rs"]),
        ("less a.rs", vec!["a.rs"]),
        ("more a.rs", vec!["a.rs"]),
        ("bat --plain a.rs", vec!["a.rs"]),
        ("sed -n '1,20p' a.rs", vec!["a.rs"]),
    ] {
        let outcome = run(
            vec![tool_item(
                "bash",
                json!({"command":command}),
                Some("private file contents"),
                true,
            )],
            &SegmentPolicy::default(),
        );
        assert_eq!(outcome.segments[0].kind, Kind::FileRef, "{command}");
        assert_eq!(outcome.segments[0].paths, expected, "{command}");
        assert!(!outcome.segments[0].text.contains("private file contents"));
    }
}

#[test]
fn shell_commands_with_complex_or_unsafe_shapes_stay_commands() {
    for command in [
        "cat a.rs | grep hello",
        "cat a.rs > b.rs",
        "cat a.rs; echo done",
        "cat a.rs && echo done",
        "cat $(echo a.rs)",
        "cat `echo a.rs`",
        "cat *.rs",
        "cat",
        "cat -",
        "head -n 5",
        "sed -i '1p' a.rs",
        "sed -n '1w file' a.rs",
        "sed -n '1p' a.rs; rm b.rs",
        "bat --output=out a.rs",
        "cat 'unfinished",
    ] {
        let outcome = run(
            vec![tool_item(
                "bash",
                json!({"command":command}),
                Some("command output"),
                true,
            )],
            &SegmentPolicy::default(),
        );
        assert_eq!(outcome.segments[0].kind, Kind::Command, "{command}");
    }
}

#[test]
fn default_limits_and_subagent_reports() {
    let policy = SegmentPolicy::default();
    assert_eq!(
        (policy.chunk_max_chars, policy.chunk_overlap_chars),
        (1000, 150)
    );
    assert_eq!(
        (
            policy.successful_output_max_chars,
            policy.failed_output_max_chars
        ),
        (8000, 8000)
    );
    assert_eq!(
        (
            policy.edit_input_max_chars,
            policy.subagent_output_max_chars
        ),
        (8000, 8000)
    );
    assert_eq!(policy.command_max_chars, 2000);
    for name in ["task", "SUBAGENT"] {
        let output = "é".repeat(8001);
        let outcome = run(
            vec![tool_item(name, json!({}), Some(&output), true)],
            &policy,
        );
        assert!(outcome.segments.len() > 1);
        assert!(
            outcome
                .segments
                .iter()
                .all(|segment| segment.kind == Kind::AssistantNote)
        );
        assert!(outcome.segments[0].text.starts_with(&format!("{name}\n")));
        assert!(
            outcome
                .segments
                .last()
                .unwrap()
                .text
                .ends_with("...[truncated 1 chars]")
        );
        for empty in [None, Some(""), Some(" \n")] {
            let outcome = run(vec![tool_item(name, json!({}), empty, true)], &policy);
            assert_eq!(outcome.skipped, 1);
            assert!(outcome.segments.is_empty());
        }
    }
}

#[test]
fn subagent_launch_acknowledgements_are_dropped() {
    let acknowledgement = "The subagent is working in the background (sessionID: ses_123). You will be notified when it completes.";
    let current_acknowledgement = "The subagent is working in the background (sessionID: ses_dbaa98797ffeTEGRRdUB9dp7Yt). You will receive a <background-result kind=\"subagent\"> message when it goes idle, and again after each later round of work.\nDO NOT sleep, poll, proactively check on its progress, or duplicate this subagent's work.\nWork on non-overlapping tasks, or briefly tell the user what you launched and end your response.\nTo send it follow-ups or change its instructions while it runs, call subagent again with this sessionID.";
    let outcome = run(
        vec![
            tool_item(
                "task",
                json!({"description": "Review the implementation"}),
                Some(acknowledgement),
                true,
            ),
            tool_item(
                "subagent",
                json!({"description": "Review the implementation"}),
                Some(current_acknowledgement),
                true,
            ),
        ],
        &SegmentPolicy::default(),
    );
    assert!(outcome.segments.is_empty());
    assert_eq!(outcome.skipped, 2);
    let report = run(
        vec![tool_item(
            "task",
            json!({"description": "Review the implementation"}),
            Some("The subagent is working in the background, but this is a report."),
            true,
        )],
        &SegmentPolicy::default(),
    );
    assert_eq!(report.segments[0].kind, Kind::AssistantNote);
}

#[test]
fn question_tools_store_answers_as_user_requests() {
    let output = "User has answered your questions: \"What should the command be called?\"=\"pz\", \"Where should flows live?\"=\".projectz/ in your repo (Recommended)\". You can now continue with the user's answers in mind.";
    let outcome = run(
        vec![tool_item(
            "question",
            json!({"questions": [
                {"question": "What should the command be called?"},
                {"question": "Where should flows live?"}
            ]}),
            Some(output),
            true,
        )],
        &SegmentPolicy::default(),
    );
    assert_eq!(outcome.segments.len(), 1);
    assert_eq!(outcome.segments[0].kind, Kind::UserRequest);
    assert_eq!(
        outcome.segments[0].text,
        "Q: What should the command be called?\nA: pz\nQ: Where should flows live?\nA: .projectz/ in your repo (Recommended)"
    );
    for output in [None, Some("Question dismissed"), Some("Question errored")] {
        let outcome = run(
            vec![tool_item(
                "question",
                json!({"questions": [{"question": "What should the command be called?"}]}),
                output,
                false,
            )],
            &SegmentPolicy::default(),
        );
        assert!(outcome.segments.is_empty());
        assert_eq!(outcome.skipped, 1);
    }
}

#[test]
fn patch_paths_are_ordered_deduplicated_and_recorded() {
    let patch = "*** Begin Patch\n*** Update File: src/a.rs\n*** Add File: src/b.rs\n*** Move to: src/c.rs\n*** Delete File: src/a.rs\n+++ b/src/d.rs\n*** End Patch";
    for key in ["patch", "patchText", "diff", "input"] {
        let outcome = run(
            vec![tool_item("apply_patch", json!({key: patch}), None, true)],
            &SegmentPolicy::default(),
        );
        let segment = &outcome.segments[0];
        assert_eq!(segment.path.as_deref(), Some("src/a.rs"));
        assert_eq!(
            segment.paths,
            ["src/a.rs", "src/b.rs", "src/c.rs", "src/d.rs"]
        );
        assert!(
            segment
                .text
                .starts_with("apply_patch src/a.rs, src/b.rs, src/c.rs, src/d.rs\n")
        );
    }
    let outcome = run(
        vec![tool_item(
            "patch",
            json!({"path": "explicit", "diff": "+++ b/unified.rs\n+change"}),
            None,
            true,
        )],
        &SegmentPolicy::default(),
    );
    assert_eq!(outcome.segments[0].path.as_deref(), Some("explicit"));
    assert_eq!(outcome.segments[0].paths, ["explicit", "unified.rs"]);
    assert!(
        outcome.segments[0]
            .text
            .starts_with("patch explicit, unified.rs\n")
    );
}

#[test]
fn file_change_bodies_render_raw_inputs_and_fallback_json() {
    let policy = SegmentPolicy::default();
    for key in ["patchText", "patch", "diff", "input"] {
        let outcome = run(
            vec![tool_item(
                "patch",
                json!({key: "line 1\nline 2"}),
                None,
                true,
            )],
            &policy,
        );
        assert_eq!(outcome.segments[0].text, "patch \nline 1\nline 2");
    }
    let cases = [
        (
            json!({"path": "a", "oldString": "before\nold", "newString": "after\nnew"}),
            "edit a\n--- old\nbefore\nold\n+++ new\nafter\nnew",
        ),
        (
            json!({"path": "a", "content": "first\nsecond"}),
            "edit a\nfirst\nsecond",
        ),
        (
            json!({"path": "a", "other": 42}),
            "edit a\n{\"other\":42,\"path\":\"a\"}",
        ),
        (
            json!({"path": "a", "patch": "patch", "patchText": "preferred", "content": "ignored"}),
            "edit a\npreferred",
        ),
    ];
    for (input, expected) in cases {
        let outcome = run(vec![tool_item("edit", input, None, true)], &policy);
        assert_eq!(outcome.segments[0].text, expected);
    }
}

#[test]
fn file_changes_and_commands_are_truncated_before_chunking() {
    let policy = SegmentPolicy::default();
    let edit = run(
        vec![tool_item(
            "edit",
            json!({"path": "file", "diff": "x".repeat(8100)}),
            None,
            true,
        )],
        &policy,
    );
    assert!(edit.segments.len() > 1);
    assert!(edit
        .segments
        .iter()
        .all(|segment| segment.kind == Kind::FileChange && segment.text.chars().count() <= 1000));
    assert!(
        edit.segments
            .last()
            .unwrap()
            .text
            .contains("...[truncated ")
    );
    let output = format!("Exit status: failed\n{}", "é".repeat(32100));
    let command = run(
        vec![tool_item(
            "bash",
            json!({"command": "echo ".to_owned() + &"x".repeat(8100)}),
            Some(&output),
            false,
        )],
        &policy,
    );
    assert!(command.segments.len() > 1);
    assert!(
        command
            .segments
            .iter()
            .all(|segment| segment.kind == Kind::Command && segment.text.chars().count() <= 1000)
    );
    assert!(
        command
            .segments
            .iter()
            .any(|segment| segment.text.contains("chars omitted"))
    );
}

#[test]
fn configurable_tool_sets_and_unknown_tools() {
    let mut policy = SegmentPolicy::default();
    policy.subagent_tools.insert("custom".into());
    let outcome = run(
        vec![
            tool_item("CUSTOM", json!({}), Some("report"), true),
            tool_item("mcp", json!({}), Some("ignored"), true),
            tool_item("lsp", json!({}), Some("ignored"), true),
        ],
        &policy,
    );
    assert_eq!(outcome.segments.len(), 1);
    assert_eq!(outcome.segments[0].text, "CUSTOM\nreport");
    assert_eq!(outcome.skipped, 2);
}

#[test]
fn read_tools_record_only_target_and_use_path_precedence() {
    for (name, input, target) in [
        (
            "read",
            json!({"filePath": "first", "path": "second"}),
            "first",
        ),
        ("grep", json!({"path": "dir", "pattern": "needle"}), "dir"),
        ("glob", json!({"pattern": "*.rs"}), ""),
        ("list", json!({"file": "dir"}), "dir"),
        (
            "webfetch",
            json!({"url": "https://example.test", "path": "ignored"}),
            "https://example.test",
        ),
        (
            "websearch",
            json!({"query": "search", "pattern": "ignored"}),
            "search",
        ),
    ] {
        let outcome = run(
            vec![tool_item(name, input, Some("never stored"), true)],
            &SegmentPolicy::default(),
        );
        let segment = &outcome.segments[0];
        assert_eq!(segment.kind, Kind::FileRef);
        let expected_path = (!target.is_empty()).then_some(target);
        assert_eq!(segment.path.as_deref(), expected_path);
        let expected_text = match (name, target) {
            ("grep", "dir") => "grep \"needle\" in dir".to_owned(),
            ("glob", "") => "glob \"*.rs\"".to_owned(),
            _ => format!("{name} {target}"),
        };
        assert_eq!(segment.text, expected_text);
        if target.is_empty() {
            assert!(segment.paths.is_empty());
        }
    }
}

#[test]
fn grep_and_glob_patterns_remain_searchable_without_becoming_paths() {
    let grep = run(
        vec![tool_item(
            "grep",
            json!({"path": "/workspace/src", "pattern": r"retry_\w+\d"}),
            Some("secret match output"),
            true,
        )],
        &SegmentPolicy::default(),
    );
    let segment = &grep.segments[0];
    assert_eq!(segment.text, r#"grep "retry_\w+\d" in /workspace/src"#);
    assert_eq!(segment.path.as_deref(), Some("/workspace/src"));
    assert_eq!(segment.paths, vec!["/workspace/src"]);
    assert!(!segment.text.contains("secret match output"));

    let glob = run(
        vec![tool_item(
            "glob",
            json!({"pattern": "**/retry_*.rs"}),
            Some("secret match output"),
            true,
        )],
        &SegmentPolicy::default(),
    );
    let segment = &glob.segments[0];
    assert_eq!(segment.text, r#"glob "**/retry_*.rs""#);
    assert_eq!(segment.path, None);
    assert!(segment.paths.is_empty());
    assert!(!segment.text.contains("secret match output"));
}

fn single_segment_text(name: &str, input: Value, ok: bool) -> String {
    let outcome = run(
        vec![tool_item(
            name,
            input,
            Some("file contents output secret"),
            ok,
        )],
        &SegmentPolicy::default(),
    );
    assert_eq!(outcome.segments.len(), 1);
    outcome.segments[0].text.clone()
}

#[test]
fn successful_reads_record_valid_requested_line_ranges() {
    for (input, expected) in [
        (
            json!({"filePath": "src/lib.rs", "offset": 101, "limit": 20}),
            "read src/lib.rs (requested lines 101-120)",
        ),
        (
            json!({"filePath": "src/lib.rs", "offset": 7, "limit": 1}),
            "read src/lib.rs (requested line 7)",
        ),
        (
            json!({"path": "src/lib.rs", "offset": 40}),
            "read src/lib.rs (requested start line 40)",
        ),
        (
            json!({"file": "src/lib.rs", "limit": 50}),
            "read src/lib.rs (requested first 50 lines)",
        ),
        (
            json!({"filePath": "src/lib.rs", "limit": 1}),
            "read src/lib.rs (requested first line)",
        ),
        (
            json!({"filePath": "src/lib.rs", "offset": 1, "limit": u32::MAX}),
            "read src/lib.rs (requested lines 1-4294967295)",
        ),
        (
            json!({"filePath": "src/lib.rs", "offset": u32::MAX, "limit": 1}),
            "read src/lib.rs (requested line 4294967295)",
        ),
        (
            json!({"filePath": "src/lib.rs", "offset": u32::MAX}),
            "read src/lib.rs (requested start line 4294967295)",
        ),
        (
            json!({"filePath": "src/lib.rs", "offset": 5, "limit": null}),
            "read src/lib.rs (requested start line 5)",
        ),
    ] {
        assert_eq!(
            single_segment_text("read", input.clone(), true),
            expected,
            "{input}"
        );
    }
    assert_eq!(
        single_segment_text(
            "Read",
            json!({"filePath": "a.rs", "offset": 3, "limit": 2}),
            true
        ),
        "Read a.rs (requested lines 3-4)"
    );
}

#[test]
fn malformed_read_ranges_keep_original_text() {
    for (offset, limit) in [
        (json!(0), json!(20)),
        (json!(101), json!(0)),
        (json!(-1), json!(20)),
        (json!(101), json!(-20)),
        (json!("101"), json!(20)),
        (json!(101), json!("20")),
        (json!(1.5), json!(20)),
        (json!(101), json!(20.0)),
        (json!(true), json!(20)),
        (json!([101]), json!(20)),
        (json!({"line": 101}), json!(20)),
        (json!(u64::from(u32::MAX) + 1), json!(20)),
        (json!(101), json!(u64::from(u32::MAX) + 1)),
        (json!(u32::MAX), json!(2)),
        (json!(u32::MAX - 9), json!(11)),
        (json!(u64::MAX), json!(u64::MAX)),
        (json!(1e300), json!(20)),
    ] {
        let input = json!({"filePath": "src/lib.rs", "offset": offset, "limit": limit});
        assert_eq!(
            single_segment_text("read", input.clone(), true),
            "read src/lib.rs",
            "{input}"
        );
    }
    for input in [
        json!({"filePath": "src/lib.rs", "offset": "abc"}),
        json!({"filePath": "src/lib.rs", "limit": -5}),
        json!({"filePath": "src/lib.rs"}),
        json!({"filePath": "src/lib.rs", "offset": null, "limit": null}),
    ] {
        assert_eq!(
            single_segment_text("read", input.clone(), true),
            "read src/lib.rs",
            "{input}"
        );
    }
}

#[test]
fn read_ranges_never_include_output_or_unrelated_fields() {
    let text = single_segment_text(
        "read",
        json!({
            "filePath": "src/lib.rs",
            "offset": 101,
            "limit": 20,
            "note": "unrelated input secret",
            "range": "lines 9000-9999",
            "content": "inline content secret"
        }),
        true,
    );
    assert_eq!(text, "read src/lib.rs (requested lines 101-120)");
    for leaked in ["secret", "9000", "output", "content", "note"] {
        assert!(!text.contains(leaked), "{leaked}");
    }
}

#[test]
fn read_ranges_keep_ids_paths_and_tool_stable() {
    let render = |input: Value| {
        let mut item = tool_item("read", input, Some("contents"), true);
        item.source_id = "msg-1".into();
        run(vec![item], &SegmentPolicy::default()).segments
    };
    let plain = render(json!({"filePath": "src/lib.rs"}));
    let ranged = render(json!({"filePath": "src/lib.rs", "offset": 101, "limit": 20}));
    assert_eq!(plain.len(), 1);
    assert_eq!(ranged.len(), 1);
    assert_eq!(ranged[0].text, "read src/lib.rs (requested lines 101-120)");
    let mut ranged_without_text = ranged[0].clone();
    ranged_without_text.text = plain[0].text.clone();
    assert_eq!(ranged_without_text, plain[0]);
    assert_eq!(ranged[0].path.as_deref(), Some("src/lib.rs"));
    assert_eq!(ranged[0].paths, vec!["src/lib.rs".to_owned()]);
}

#[test]
fn read_ranges_leave_other_tools_failures_and_non_file_targets_unchanged() {
    let range = |mut input: Value| {
        input["offset"] = json!(101);
        input["limit"] = json!(20);
        input
    };
    for (name, input, expected) in [
        (
            "grep",
            range(json!({"path": "dir", "pattern": "needle"})),
            "grep \"needle\" in dir",
        ),
        ("glob", range(json!({"pattern": "*.rs"})), "glob \"*.rs\""),
        ("list", range(json!({"path": "dir"})), "list dir"),
        (
            "webfetch",
            range(json!({"url": "https://example.test"})),
            "webfetch https://example.test",
        ),
        (
            "websearch",
            range(json!({"query": "search"})),
            "websearch search",
        ),
        ("read", range(json!({"pattern": "*.rs"})), "read *.rs"),
        ("read", range(json!({"filePath": ""})), "read "),
        ("read", range(json!({"filePath": 7})), "read "),
    ] {
        assert_eq!(
            single_segment_text(name, input.clone(), true),
            expected,
            "{name} {input}"
        );
    }
    assert_eq!(
        single_segment_text("read", range(json!({"filePath": "src/lib.rs"})), false),
        "read src/lib.rs"
    );
}

#[test]
fn todos_render_and_unrecognized_or_empty_items_are_skipped() {
    let todo = tool_item(
        "TODOWRITE",
        json!({"todos": [
            {"content": "first", "status": "pending"},
            {"content": "second", "status": "completed"}
        ]}),
        None,
        true,
    );
    let outcome = run(
        vec![
            todo,
            tool_item("unknown", json!({}), None, true),
            item(Role::User, " \n "),
            item(Role::Tool, ""),
            tool_item("todowrite", json!({"todos": []}), None, true),
        ],
        &SegmentPolicy::default(),
    );
    assert_eq!(outcome.segments.len(), 1);
    assert_eq!(outcome.segments[0].kind, Kind::Task);
    assert_eq!(
        outcome.segments[0].text,
        "- [pending] first\n- [completed] second"
    );
    assert_eq!(outcome.skipped, 4);
}

#[test]
fn chunks_have_stable_ids_and_metadata() {
    let policy = SegmentPolicy {
        chunk_max_chars: 5,
        chunk_overlap_chars: 2,
        ..SegmentPolicy::default()
    };
    let outcome = run(vec![item(Role::User, "abcdefghij")], &policy);
    assert_eq!(outcome.segments.len(), 3);
    for (index, segment) in outcome.segments.iter().enumerate() {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "this test iterates exactly three chunks"
        )]
        let chunk_index = index as u32;
        assert_eq!(segment.chunk_index, chunk_index);
        assert_eq!(segment.id, point_id("h", "s", "source", chunk_index));
        assert_eq!(
            (&*segment.harness, &*segment.project, &*segment.session),
            ("h", "p", "s")
        );
        assert_eq!(segment.source_id, "source");
    }
}

#[test]
fn scaffold_blocks_are_stripped_from_both_text_roles() {
    let policy = SegmentPolicy::default();
    for tag in &policy.scaffold_strip_tags {
        for role in [Role::User, Role::Assistant] {
            let text = format!("before <{tag} key=\"a > b\">\nsecret\n</{tag}> after");
            let outcome = run(vec![item(role, &text)], &policy);
            assert_eq!(outcome.segments[0].text, "before  after", "{tag}");
        }
    }
}

#[test]
fn scaffold_regression_unclosed_prose() {
    let text = "We noticed <system-reminder> and kept the important decision.";
    assert_eq!(strip_default_scaffolding(text), text);
}

#[test]
fn scaffold_regression_backticked_mention() {
    let text = "Check how `<system-reminder>` works before changing this.";
    assert_eq!(strip_default_scaffolding(text), text);
}

#[test]
fn scaffold_regression_interleaved_names() {
    let text =
        "Header <system-reminder>mentions <subagent> tag</system-reminder> IMPORTANT DECISION";
    assert_eq!(
        strip_default_scaffolding(text),
        "Header  IMPORTANT DECISION"
    );
}

#[test]
fn scaffold_regression_unclosed_then_complete() {
    let text = "Before <system-reminder> keep <subagent>hidden</subagent> after";
    assert_eq!(
        strip_default_scaffolding(text),
        "Before <system-reminder> keep  after"
    );
}

#[test]
fn scaffold_unwrap_nested_adjacent_case_and_unclosed() {
    let policy = SegmentPolicy::default();
    let cases = [
        ("a<command-args x='1'>keep</command-args>b", "akeepb"),
        ("a<SYSTEM-REMINDER>hide</sYsTeM-rEmInDeR>b", "ab"),
        (
            "a<subagent>outer<subagent>inner</subagent>end</subagent>b",
            "ab",
        ),
        (
            "a<subagent>x</subagent><skill_content>y</skill_content>b",
            "ab",
        ),
        (
            "a<subagent>x<system-reminder>y</system-reminder>z</subagent>b",
            "ab",
        ),
        (
            "a<system-reminder attr='x'>unfinished",
            "a<system-reminder attr='x'>unfinished",
        ),
        (
            "a<system-reminderish>keep</system-reminderish>b",
            "a<system-reminderish>keep</system-reminderish>b",
        ),
        ("é<COMMAND-ARGS>🙂</COMMAND-ARGS>界", "é🙂界"),
    ];
    for (text, expected) in cases {
        assert_eq!(strip_scaffolding(text, &policy), expected);
    }
}

#[test]
fn injected_empty_ignored_and_self_commands_are_skipped() {
    let mut injected = item(Role::User, "injected");
    injected.injected = true;
    let mut policy = SegmentPolicy::default();
    policy.edit_tools.insert("skill".into());
    let mut items = vec![
        injected,
        item(Role::User, "<system-reminder>hidden</system-reminder>"),
        item(Role::Assistant, "<subagent>unclosed"),
    ];
    for name in ["SKILL", "memory_search", "question", "execute"] {
        items.push(tool_item(name, json!({"path": "x"}), Some("output"), true));
    }
    for command in ["  memento digest", "\nmementod serve"] {
        items.push(tool_item(
            "shell",
            json!({"command": command}),
            Some("output"),
            true,
        ));
    }
    items.push(tool_item(
        "shell",
        json!({"command": "memento-other"}),
        None,
        true,
    ));
    let outcome = run(items, &policy);
    assert_eq!(outcome.skipped, 8);
    assert_eq!(outcome.segments.len(), 2);
    assert_eq!(outcome.segments[0].text, "<subagent>unclosed");
    assert_eq!(outcome.segments[1].text, "memento-other");
}

#[test]
fn key_is_copied_to_user_and_assistant_segments_only() {
    let mut assistant = item(Role::Assistant, "codename is Beta");
    assistant.key = Some("release.codename".into());
    let mut user = item(Role::User, "codename is Beta");
    user.key = Some("release.codename".into());
    let mut tool = tool_item("bash", json!({"command": "ls"}), Some("out"), true);
    tool.key = Some("release.codename".into());
    let request = IngestRequest {
        harness: "h".into(),
        project: "p".into(),
        session: "s".into(),
        items: vec![assistant, user, tool, item(Role::Assistant, "plain")],
    };
    let keys: Vec<Option<String>> = segment_items(&request, &SegmentPolicy::default())
        .segments
        .into_iter()
        .map(|segment| segment.key)
        .collect();
    assert_eq!(
        keys,
        [
            Some("release.codename".to_owned()),
            Some("release.codename".to_owned()),
            None,
            None
        ]
    );
}

#[test]
fn recalled_flag_is_kept_for_assistant_segments_only() {
    let mut assistant = item(Role::Assistant, "restated memory answer");
    assistant.recalled = true;
    let mut user = item(Role::User, "a user request");
    user.recalled = true;
    let outcome = run(vec![user, assistant], &SegmentPolicy::default());
    let flags: Vec<(Kind, bool)> = outcome
        .segments
        .iter()
        .map(|segment| (segment.kind, segment.recalled))
        .collect();
    assert_eq!(
        flags,
        vec![(Kind::UserRequest, false), (Kind::AssistantNote, true)]
    );
}

fn user_segments(text: &str) -> Vec<(String, Kind, Option<String>, String)> {
    run(vec![item(Role::User, text)], &SegmentPolicy::default())
        .segments
        .into_iter()
        .map(|segment| (segment.source_id, segment.kind, segment.key, segment.text))
        .collect()
}

#[test]
fn decision_line_becomes_keyed_decision_segment() {
    let segments = user_segments("Decision Release_Codename: Falcon");
    assert_eq!(
        segments,
        [(
            "source#decision-0".to_owned(),
            Kind::Decision,
            Some("release.codename".to_owned()),
            "decision release.codename: Falcon".to_owned()
        )]
    );
    assert_eq!(
        user_segments("  DECISION db.engine:   sqlite  ")[0].3,
        "decision db.engine: sqlite"
    );
}

#[test]
fn only_namespaced_keys_are_recognized() {
    assert_eq!(user_segments("Decision update: use Postgres")[0].2, None);
    let dotted = user_segments("decision release.codename: Falcon");
    assert_eq!(dotted[0].2.as_deref(), Some("release.codename"));
    let underscored = user_segments("decision release_codename: Falcon");
    assert_eq!(underscored[0].2.as_deref(), Some("release.codename"));
    assert_eq!(underscored[0].3, "decision release.codename: Falcon");
    assert_eq!(
        user_segments("decision db/engine: x")[0].2.as_deref(),
        Some("db.engine")
    );
    assert_eq!(
        user_segments("decision db-engine: x")[0].2.as_deref(),
        Some("db-engine")
    );
}

#[test]
fn decision_list_marker_forms_are_accepted() {
    for text in [
        "- decision a.b: x",
        "* decision a.b: x",
        "  -   decision a.b: x",
    ] {
        let segments = user_segments(text);
        assert_eq!(segments.len(), 1, "{text}");
        assert_eq!(segments[0].2.as_deref(), Some("a.b"));
    }
    assert_eq!(user_segments("-decision a.b: x")[0].1, Kind::UserRequest);
}

#[test]
fn decision_lines_are_removed_from_the_rest_of_the_message() {
    let segments = user_segments(
        "Please keep the cache small.\ndecision release.codename: Falcon\nThanks a lot.",
    );
    assert_eq!(segments.len(), 2);
    assert_eq!(segments[0].0, "source#decision-0");
    assert_eq!(segments[1].0, "source");
    assert_eq!(segments[1].2, None);
    assert_eq!(segments[1].3, "Please keep the cache small.\nThanks a lot.");
    assert!(!segments[1].3.contains("Falcon"));
}

#[test]
fn decision_only_message_stores_no_extra_segment() {
    let outcome = run(
        vec![item(Role::User, "decision a.b: x\ndecision c.d: y")],
        &SegmentPolicy::default(),
    );
    assert_eq!(outcome.segments.len(), 2);
    assert_eq!(outcome.skipped, 0);
    assert!(outcome.segments.iter().all(|s| s.source_id != "source"));
}

#[test]
fn decision_lines_inside_code_fences_are_ignored() {
    for text in [
        "```\ndecision a.b: x\n```",
        "~~~\ndecision a.b: x\n~~~",
        "before\n```text\ndecision a.b: x\n```\nafter",
    ] {
        let segments = user_segments(text);
        assert_eq!(segments.len(), 1, "{text}");
        assert_eq!(segments[0].0, "source");
        assert_eq!(segments[0].2, None);
        assert!(segments[0].3.contains("decision a.b: x"));
    }
    let after_fence = user_segments("```\ncode\n```\ndecision a.b: x");
    assert_eq!(after_fence.len(), 2);
}

#[test]
fn invalid_or_incomplete_decision_lines_stay_normal_text() {
    for text in [
        "decision a$b: x",
        "decision : x",
        "decision a b: x",
        "decision a.b:",
        "decision a.b: ",
        "decisions a.b: x",
        "decision a.b x",
        "Decision update: use Postgres",
        "Decision correction: use seven attempts instead of six.",
        "decision release: Falcon",
    ] {
        let segments = user_segments(text);
        assert_eq!(segments.len(), 1, "{text}");
        assert_eq!(segments[0].0, "source");
        assert_eq!(segments[0].2, None);
        assert_eq!(segments[0].3, text);
    }
}

#[test]
fn assistant_and_tool_decision_lines_are_ignored() {
    let outcome = run(
        vec![
            item(Role::Assistant, "decision a.b: x"),
            tool_item(
                "bash",
                json!({"command": "echo decision a.b: x"}),
                None,
                true,
            ),
        ],
        &SegmentPolicy::default(),
    );
    assert!(outcome.segments.iter().all(|s| s.key.is_none()));
    assert!(
        outcome
            .segments
            .iter()
            .all(|s| !s.source_id.contains(DECISION_SOURCE_MARKER))
    );
}

#[test]
fn two_keys_in_one_message_get_distinct_sources() {
    let segments = user_segments("decision a.one: x\ndecision b.two: y");
    assert_eq!(
        segments
            .iter()
            .map(|s| (s.0.as_str(), s.2.as_deref()))
            .collect::<Vec<_>>(),
        [
            ("source#decision-0", Some("a.one")),
            ("source#decision-1", Some("b.two"))
        ]
    );
    let ids: HashSet<Uuid> = run(
        vec![item(Role::User, "decision a.one: x\ndecision b.two: y")],
        &SegmentPolicy::default(),
    )
    .segments
    .iter()
    .map(|s| s.id)
    .collect();
    assert_eq!(ids.len(), 2);
}

#[test]
fn same_key_twice_keeps_only_the_last() {
    let segments = user_segments("decision a.b: first\nnote\ndecision A_B: second");
    assert_eq!(segments.len(), 2);
    assert_eq!(segments[0].3, "decision a.b: second");
    assert_eq!(segments[1].3, "note");
}

#[test]
fn explicit_keyed_user_items_are_not_scanned() {
    let mut keyed = item(Role::User, "decision a.b: x");
    keyed.key = Some("other".into());
    let outcome = run(vec![keyed], &SegmentPolicy::default());
    assert_eq!(outcome.segments.len(), 1);
    assert_eq!(outcome.segments[0].source_id, "source");
    assert_eq!(outcome.segments[0].key.as_deref(), Some("other"));
}

#[test]
fn messages_without_decision_syntax_are_segmented_unchanged() {
    let text = "line one\r\n  indented\n\ndecision without colon\n\n";
    let segments = user_segments(text);
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].0, "source");
    assert_eq!(segments[0].1, Kind::UserRequest);
    let expected = chunk_text(
        &strip_scaffolding(text, &SegmentPolicy::default()),
        SegmentPolicy::default().chunk_max_chars,
        SegmentPolicy::default().chunk_overlap_chars,
    );
    assert_eq!(vec![segments[0].3.clone()], expected);
}

#[test]
fn base_source_id_strips_only_decision_suffix() {
    assert_eq!(base_source_id("m#decision-3"), "m");
    assert_eq!(base_source_id("m#decision-"), "m#decision-");
    assert_eq!(base_source_id("m#decision-x"), "m#decision-x");
    assert_eq!(base_source_id("m"), "m");
}
