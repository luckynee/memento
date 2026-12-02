use crate::cross_harness::cursors::Cursor;
use crate::cross_harness::import::import;
use crate::cross_harness::recall::{
    apply_injection_marker, is_recall_call, is_recall_command, is_recall_tool, mark_recalled_items,
    record_injection,
};
use crate::cross_harness::test_support::{DIGEST_FACTS, recall_item, recall_turn};
use crate::cross_harness::test_support::{ECHO_NOTE, NEW_WORK_NOTE, cli, fixture, mock};
use crate::cross_harness::transcript::{
    Transcript, codex_exec, needs_claude_retry, parse_transcript,
};
use crate::cross_harness::{Harness, ImportArgs, client};
use memento_core::protocol::{Role, ToolCall};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::fs::OpenOptions;
use std::io::Write;

#[test]
fn recall_tool_names_match_across_harness_prefixes() {
    for name in [
        "memory_search",
        "mcp__memento__memory_search",
        "memento_memento/memory_digest",
        "memento.memory_continue",
        "Memory_Search",
    ] {
        assert!(is_recall_tool(name), "{name}");
    }
    for name in ["bash", "memory_searching", "xmemory_search", "memory_note"] {
        assert!(!is_recall_tool(name), "{name}");
    }
}

#[test]
fn shell_recall_commands_match_executables_not_arguments() {
    for command in [
        "memento search 'past decision'",
        "/usr/local/bin/memento digest",
        "memento continue old-session",
        "echo ready && memento search question",
    ] {
        assert!(is_recall_command(command), "{command}");
    }
    for command in [
        "echo memento search",
        "other-memento search",
        "relative/memento search",
        "memento note search",
        "memento searcher",
        "echo 'memento search'",
    ] {
        assert!(!is_recall_command(command), "{command}");
    }
}

#[test]
fn recalled_turn_marks_only_that_turns_assistant_items() {
    let mut items = vec![
        recall_item("u1", Role::User, "question", false, None),
        recall_item(
            "t1",
            Role::Tool,
            "",
            false,
            Some("mcp__memento__memory_search"),
        ),
        recall_item("a1", Role::Assistant, "answer from memory", false, None),
        recall_item("u2", Role::User, "other", false, None),
        recall_item("a2", Role::Assistant, "plain answer", false, None),
    ];
    mark_recalled_items(&mut items);
    let flags: Vec<bool> = items.iter().map(|item| item.recalled).collect();
    assert_eq!(flags, [false, false, true, false, false]);
}

#[test]
fn agy_recall_tool_marks_turn_assistant_items() {
    let mut items = vec![
        recall_item("u1", Role::User, "q", false, None),
        recall_item("t1", Role::Tool, "", false, Some("memento.memory_digest")),
        recall_item("a1", Role::Assistant, "restated", false, None),
    ];
    mark_recalled_items(&mut items);
    assert!(items[2].recalled);
    assert!(!items[0].recalled);
}

#[test]
fn recall_turn_flags_echo_and_keeps_new_work_clear() {
    let mut items = recall_turn(Some(DIGEST_FACTS));
    mark_recalled_items(&mut items);
    assert!(items[2].recalled);
    assert!(!items[3].recalled);
}

#[test]
fn recall_turn_without_output_text_flags_every_assistant_item() {
    for output in [None, Some("  ")] {
        let mut items = recall_turn(output);
        mark_recalled_items(&mut items);
        assert!(items[2].recalled);
        assert!(items[3].recalled);
    }
}

#[test]
fn agy_recall_uses_following_result_text_as_reference() {
    let mut items = recall_turn(None);
    items.insert(2, {
        let mut result = recall_item("r1", Role::Tool, "", false, Some("agy_result"));
        result.tool.as_mut().unwrap().output = Some(DIGEST_FACTS.into());
        result
    });
    mark_recalled_items(&mut items);
    assert!(items[3].recalled);
    assert!(!items[4].recalled);
}

#[test]
fn later_user_turn_releases_abandoned_calls_in_both_harnesses() {
    for (harness, name, user) in [
        (
            Harness::ClaudeCode,
            "claude.jsonl",
            json!({"type":"user","timestamp":"2026-11-18T10:00:10Z","uuid":"later","message":{"role":"user","content":"continue"}}),
        ),
        (
            Harness::Codex,
            "codex.jsonl",
            json!({"type":"response_item","timestamp":"2026-11-18T10:00:10Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"continue"}]}}),
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("transcript.jsonl");
        fs::copy(fixture(name), &path).unwrap();
        let before = parse_transcript(&path, harness, 0).unwrap();
        assert_eq!(before.pending.len(), 1);
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(file, "{user}").unwrap();
        let after = parse_transcript(&path, harness, before.complete_offset).unwrap();
        assert!(after.pending.is_empty());
        assert_eq!(after.complete_offset, after.turn_start.unwrap());
        assert_eq!(after.items.last().unwrap().text, "continue");
        let next = parse_transcript(&path, harness, after.complete_offset).unwrap();
        assert_eq!(next.items.len(), 1);
    }
}

#[test]
fn incomplete_turn_replays_recall_and_user_source() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("transcript.jsonl");
    let user = json!({"type":"user","sessionId":"session","timestamp":"2026-11-18T10:00:00Z","uuid":"user","message":{"content":"What was decided?"}});
    let call = json!({"type":"assistant","timestamp":"2026-11-18T10:00:01Z","uuid":"call","message":{"content":[{"type":"tool_use","id":"search","name":"memory_search","input":{}}]}});
    let result = json!({"type":"user","timestamp":"2026-11-18T10:00:02Z","uuid":"result","message":{"content":[{"type":"tool_result","tool_use_id":"search","content":"memory"}]}});
    fs::write(&path, format!("{user}\n{call}\n{result}\n")).unwrap();
    let state = temp.path().join("state");
    let (url, server) = mock(vec![
        r#"{"segments":1,"skipped":1}"#,
        r#"{"segments":1,"skipped":1,"duplicates":1}"#,
    ]);
    let cli = cli(&url);
    let args = ImportArgs {
        harness: Harness::ClaudeCode,
        transcript: path.clone(),
        session: None,
        project: Some(temp.path().to_path_buf()),
        full: false,
        identity_harness: None,
        expected_answer: None,
    };
    let client = client(&cli, false).unwrap();
    import(&cli, &args, &client, &state).unwrap();
    let cursors: BTreeMap<String, Cursor> =
        serde_json::from_slice(&fs::read(state.join("cursors.json")).unwrap()).unwrap();
    assert_eq!(cursors.values().next().unwrap().offset, 0);
    let parsed = parse_transcript(&path, Harness::ClaudeCode, 0).unwrap();
    assert!(needs_claude_retry(&parsed, Some("The decision was A.")));
    let answer = json!({"type":"assistant","timestamp":"2026-11-18T10:00:03Z","uuid":"answer","message":{"content":[{"type":"text","text":"The decision was A."}]}});
    writeln!(
        OpenOptions::new().append(true).open(&path).unwrap(),
        "{answer}"
    )
    .unwrap();
    let parsed = parse_transcript(&path, Harness::ClaudeCode, 0).unwrap();
    assert!(!needs_claude_retry(&parsed, Some("The decision was A.")));
    assert!(needs_claude_retry(&parsed, Some("Different answer")));
    import(&cli, &args, &client, &state).unwrap();
    let requests = server.join().unwrap();
    assert_eq!(requests[0]["items"][0]["source_id"], "user");
    assert_eq!(requests[1]["items"][0]["source_id"], "user");
    assert_eq!(requests[1]["items"][2]["source_id"], "answer");
    assert_eq!(requests[1]["items"][2]["recalled"], true);
}

#[test]
fn shell_recall_is_detected_in_agy_claude_and_codex_transcripts() {
    let ts = "2026-01-01T00:00:00Z";
    let mut agy = Transcript::default();
    agy.agy(&json!({"type":"USER_INPUT","step_index":0,"created_at":ts,"content":"question"}));
    agy.agy(&json!({"type":"PLANNER_RESPONSE","step_index":1,"created_at":ts,"tool_calls":[{"name":"run_command","args":{"CommandLine":"memento search question"}}]}));
    agy.agy(&json!({"type":"PLANNER_RESPONSE","step_index":2,"created_at":ts,"content":"answer"}));
    mark_recalled_items(&mut agy.items);
    assert!(
        agy.items
            .iter()
            .any(|item| item.role == Role::Assistant && item.recalled)
    );

    let mut claude = Transcript::default();
    claude.claude(
        &json!({"type":"user","uuid":"u","timestamp":ts,"message":{"content":"question"}}),
        0,
    );
    claude.claude(&json!({"type":"assistant","uuid":"a","timestamp":ts,"message":{"content":[{"type":"tool_use","id":"c","name":"Bash","input":{"command":"/usr/bin/memento digest"}}]}}), 1);
    claude.claude(&json!({"type":"user","uuid":"r","timestamp":ts,"message":{"content":[{"type":"tool_result","tool_use_id":"c","content":"ok"}]}}), 2);
    claude.claude(
        &json!({"type":"assistant","uuid":"b","timestamp":ts,"message":{"content":"answer"}}),
        3,
    );
    mark_recalled_items(&mut claude.items);
    assert!(
        claude
            .items
            .iter()
            .any(|item| item.role == Role::Assistant && item.recalled)
    );

    let mut codex = Transcript::default();
    codex.codex(&json!({"type":"response_item","timestamp":ts,"payload":{"type":"message","role":"user","content":"question"}}), 0);
    codex.codex(&json!({"type":"response_item","timestamp":ts,"payload":{"type":"custom_tool_call","name":"exec","call_id":"c","input":"await tools.exec_command({cmd: 'memento continue old'});"}}), 1);
    codex.codex(&json!({"type":"response_item","timestamp":ts,"payload":{"type":"custom_tool_call_output","call_id":"c","output":"ok"}}), 2);
    codex.codex(&json!({"type":"response_item","timestamp":ts,"payload":{"type":"message","role":"assistant","content":"answer"}}), 3);
    mark_recalled_items(&mut codex.items);
    assert!(
        codex
            .items
            .iter()
            .any(|item| item.role == Role::Assistant && item.recalled)
    );
    let (name, input) = codex_exec(
        "await tools.exec_command({cmd: 'pwd'}); await tools.exec_command({cmd: 'memento search question'});",
    );
    assert!(is_recall_call(&ToolCall {
        name,
        input,
        output: None,
        ok: true,
    }));
}

#[test]
fn codex_exec_keeps_inner_recall_tool_name() {
    let (name, _) = codex_exec("const r = await tools.mcp__memento__memory_search({query: 'x'});");
    assert_eq!(name, "mcp__memento__memory_search");
    assert!(is_recall_tool(&name));
    let (name, _) = codex_exec("await tools.mcp__other__thing({});");
    assert_eq!(name, "exec");
}

#[test]
fn injection_marker_flags_first_turn_once() {
    let state = tempfile::tempdir().unwrap();
    record_injection(state.path(), "claude-code", "s1", "");
    let mut items = vec![
        recall_item("m", Role::User, "meta", true, None),
        recall_item("u1", Role::User, "first", false, None),
        recall_item("a1", Role::Assistant, "echo", false, None),
        recall_item("u2", Role::User, "second", false, None),
        recall_item("a2", Role::Assistant, "fresh", false, None),
    ];
    apply_injection_marker(state.path(), "claude-code", "s1", &mut items);
    let flags: Vec<bool> = items.iter().map(|item| item.recalled).collect();
    assert_eq!(flags, [false, false, true, false, false]);
    let mut later = vec![
        recall_item("u3", Role::User, "third", false, None),
        recall_item("a3", Role::Assistant, "fresh", false, None),
    ];
    apply_injection_marker(state.path(), "claude-code", "s1", &mut later);
    assert!(later.iter().all(|item| !item.recalled));
}

#[test]
fn injection_marker_with_text_keeps_new_work_clear() {
    let state = tempfile::tempdir().unwrap();
    record_injection(state.path(), "claude-code", "s2", DIGEST_FACTS);
    let mut items = vec![
        recall_item("u1", Role::User, "first", false, None),
        recall_item("a1", Role::Assistant, ECHO_NOTE, false, None),
        recall_item("a2", Role::Assistant, NEW_WORK_NOTE, false, None),
    ];
    apply_injection_marker(state.path(), "claude-code", "s2", &mut items);
    let flags: Vec<bool> = items.iter().map(|item| item.recalled).collect();
    assert_eq!(flags, [false, true, false]);
}

#[test]
fn injection_marker_without_text_flags_every_assistant_item() {
    let state = tempfile::tempdir().unwrap();
    record_injection(state.path(), "claude-code", "s3", "");
    let mut items = vec![
        recall_item("u1", Role::User, "first", false, None),
        recall_item("a1", Role::Assistant, NEW_WORK_NOTE, false, None),
    ];
    apply_injection_marker(state.path(), "claude-code", "s3", &mut items);
    assert!(items[1].recalled);
}
