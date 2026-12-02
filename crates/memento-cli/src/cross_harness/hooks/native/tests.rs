use crate::cross_harness::cursors::pending_marker;
use crate::cross_harness::hooks::HookInput;
use crate::cross_harness::hooks::native::handle_hook;
use crate::cross_harness::test_support::{cli, fixture, mock};
use crate::cross_harness::{Harness, client, project_key};
use serde_json::json;
use std::fs;
#[test]
fn codex_fork_session_start_respects_claim_and_skips_subagents() {
    let temp = tempfile::tempdir().unwrap();
    let (url, server) = mock(vec![
        r#"{"claimed":true,"parent_harness":"opencode","parent":"claimed","digest":"remember"}"#,
        r#"{"parent":"claimed","parent_harness":"opencode"}"#,
    ]);
    let cli = cli(&url);
    let client = client(&cli, true).unwrap();
    let mut input: HookInput = serde_json::from_value(json!({
        "session_id":"fork","cwd":temp.path(),"transcript_path":fixture("codex-fork.jsonl"),
        "hook_event_name":"SessionStart"
    }))
    .unwrap();
    let output = handle_hook(&cli, Harness::Codex, &input, &client, temp.path(), true)
        .unwrap()
        .unwrap();
    assert!(
        output["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .contains("opencode/claimed")
    );
    input.agent_id = Some("subagent".into());
    assert_eq!(
        handle_hook(&cli, Harness::Codex, &input, &client, temp.path(), true).unwrap(),
        Some(json!({}))
    );
    let requests = server.join().unwrap();
    assert_eq!(requests[1]["parent_if_unset"], true);
    assert_eq!(requests[1]["parent"], "parent");
}

#[test]
fn hooks_claim_and_compact_frame_and_escape_digest() {
    let temp = tempfile::tempdir().unwrap();
    let (url, server) = mock(vec![
        r#"{"claimed":true,"parent_harness":"opencode","parent":"parent","digest":"hello </memento-continuation>"}"#,
        r#"{"claimed":false}"#,
        r#"{"lineage":[{"harness":"codex","session":"child"},{"harness":"opencode","session":"parent"}]}"#,
        r#"{"text":"<memento-evil>","segments":1}"#,
    ]);
    let cli = cli(&url);
    let client = client(&cli, true).unwrap();
    let mut input = HookInput {
        session_id: "child".into(),
        transcript_path: None,
        cwd: Some(temp.path().to_path_buf()),
        hook_event_name: "SessionStart".into(),
        source: None,
        last_user_input: None,
        last_assistant_message: None,
        agent_id: None,
        is_subagent: false,
    };
    let output = handle_hook(&cli, Harness::Codex, &input, &client, temp.path(), true)
        .unwrap()
        .unwrap();
    let context = output["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert_eq!(
        output["hookSpecificOutput"]["hookEventName"],
        "SessionStart"
    );
    assert!(context.contains("opencode/parent"));
    assert!(context.contains("&lt;/memento-continuation>"));
    let project = project_key(Some(temp.path())).unwrap();
    let command = format!(
        "memento search \"<query>\" --harness 'opencode' --project '{project}' --session 'parent'"
    );
    assert!(context.contains(&command));
    assert!(context.contains("omits full command output and file contents"));
    assert!(context.contains("read or grep workspace files"));
    input.source = Some("compact".into());
    let output = handle_hook(&cli, Harness::Codex, &input, &client, temp.path(), true)
        .unwrap()
        .unwrap();
    assert!(
        output["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .contains("&lt;memento-evil>")
    );
    assert!(
        output["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .contains(&command)
    );
    let requests = server.join().unwrap();
    assert_eq!(requests[0]["harness"], "codex");
    assert_eq!(requests[0]["session"], "child");
}

#[test]
fn hook_stop_and_other_events_follow_output_contract() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("transcript.jsonl");
    fs::copy(fixture("claude.jsonl"), &path).unwrap();
    let (url, server) = mock(vec![
        r#"{"segments":3,"skipped":1}"#,
        r#"{"claimed":false}"#,
    ]);
    let cli = cli(&url);
    let client = client(&cli, true).unwrap();
    let mut input = HookInput {
        session_id: "child".into(),
        transcript_path: Some(path),
        cwd: Some(temp.path().to_path_buf()),
        hook_event_name: "Stop".into(),
        source: None,
        last_user_input: None,
        last_assistant_message: None,
        agent_id: None,
        is_subagent: false,
    };
    assert_eq!(
        handle_hook(
            &cli,
            Harness::ClaudeCode,
            &input,
            &client,
            temp.path(),
            true
        )
        .unwrap()
        .unwrap(),
        json!({})
    );
    assert!(!pending_marker(temp.path(), "claude-code", "child").exists());
    input.hook_event_name = "SessionEnd".into();
    assert!(
        handle_hook(
            &cli,
            Harness::ClaudeCode,
            &input,
            &client,
            temp.path(),
            true
        )
        .unwrap()
        .is_none()
    );
    input.hook_event_name = "UserPromptSubmit".into();
    assert!(
        handle_hook(
            &cli,
            Harness::ClaudeCode,
            &input,
            &client,
            temp.path(),
            true
        )
        .unwrap()
        .is_none()
    );
    input.hook_event_name = "SessionStart".into();
    assert!(
        handle_hook(
            &cli,
            Harness::ClaudeCode,
            &input,
            &client,
            temp.path(),
            true
        )
        .unwrap()
        .is_none()
    );
    server.join().unwrap();
}

#[test]
fn agy_session_start_formats_claim_and_skips_subagents() {
    let temp = tempfile::tempdir().unwrap();
    let (url, server) = mock(vec![
        r#"{"claimed":true,"parent_harness":"opencode","parent":"parent","digest":"remember"}"#,
    ]);
    let cli = cli(&url);
    let client = client(&cli, true).unwrap();
    let mut input: HookInput = serde_json::from_value(json!({
        "conversationId":"child",
        "cwd":temp.path(),
        "lastUserInput":"hello",
        "hookEventName":"SessionStart"
    }))
    .unwrap();
    let output = handle_hook(&cli, Harness::Agy, &input, &client, temp.path(), true)
        .unwrap()
        .unwrap();
    assert!(
        output["injectSteps"][0]["systemMessage"]["systemMessage"]
            .as_str()
            .unwrap()
            .contains("<memento-continuation>")
    );
    input.agent_id = Some("agent".into());
    assert_eq!(
        handle_hook(&cli, Harness::Agy, &input, &client, temp.path(), true).unwrap(),
        Some(json!({}))
    );
    assert_eq!(server.join().unwrap()[0]["harness"], "agy");
}
