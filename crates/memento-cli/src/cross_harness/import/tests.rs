use crate::cross_harness::cursors::Cursor;
use crate::cross_harness::import::{
    SessionPresence, codex_parent_rollout, detect_session, import, import_hook_transcript,
};
use crate::cross_harness::test_support::{cli, fixture, mock};
use crate::cross_harness::{Harness, ImportArgs, client};
use memento_core::protocol::SessionRecord;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::time::Duration;
#[test]
fn codex_resolves_parent_rollout_not_child() {
    let temp = tempfile::tempdir().unwrap();
    let day = temp.path().join("sessions/2026/11/20");
    fs::create_dir_all(&day).unwrap();
    let parent = day.join("rollout-2026-11-20-parent.jsonl");
    fs::write(&parent, "").unwrap();
    fs::write(day.join("rollout-2026-11-20-child.jsonl"), "").unwrap();
    assert_eq!(
        codex_parent_rollout(&temp.path().join("sessions"), "parent").unwrap(),
        Some(parent)
    );
    assert_eq!(
        codex_parent_rollout(&temp.path().join("sessions"), "missing").unwrap(),
        None
    );
}

#[test]
fn agy_session_presence_checks_database_brain_and_notes() {
    let temp = tempfile::tempdir().unwrap();
    let mut record: SessionRecord = serde_json::from_value(json!({
        "harness":"agy","project":"project","session":"conversation"
    }))
    .unwrap();
    let presence = |record: &SessionRecord| {
        detect_session(
            record,
            &BTreeMap::new(),
            temp.path(),
            temp.path(),
            std::ffi::OsStr::new("unused"),
            temp.path(),
        )
    };
    assert_eq!(presence(&record), SessionPresence::Deleted);
    fs::create_dir_all(temp.path().join("conversations")).unwrap();
    fs::write(temp.path().join("conversations/conversation.db"), "").unwrap();
    assert_eq!(presence(&record), SessionPresence::Alive);
    fs::remove_file(temp.path().join("conversations/conversation.db")).unwrap();
    fs::create_dir_all(temp.path().join("brain/conversation")).unwrap();
    assert_eq!(presence(&record), SessionPresence::Alive);
    record.session = "agy-notes".into();
    assert_eq!(presence(&record), SessionPresence::Alive);
}

#[test]
fn codex_fork_import_links_with_cutoff_and_repeats_after_cursor() {
    let temp = tempfile::tempdir().unwrap();
    let (url, server) = mock(vec![
        r#"{"parent":"parent"}"#,
        r#"{"segments":2,"skipped":0}"#,
        r#"{"parent":"claimed","parent_harness":"opencode"}"#,
    ]);
    let cli = cli(&url);
    let client = client(&cli, false).unwrap();
    let args = ImportArgs {
        harness: Harness::Codex,
        transcript: fixture("codex-fork.jsonl"),
        session: None,
        project: Some(temp.path().to_path_buf()),
        full: false,
        identity_harness: None,
        expected_answer: None,
    };
    import(&cli, &args, &client, temp.path()).unwrap();
    import(&cli, &args, &client, temp.path()).unwrap();
    let requests = server.join().unwrap();
    assert_eq!(requests[0]["session"], "fork");
    assert_eq!(requests[0]["parent"], "parent");
    assert_eq!(requests[0]["parent_harness"], "codex");
    assert_eq!(requests[0]["parent_cutoff"], "2026-11-20T10:00:00Z");
    assert_eq!(requests[0]["parent_if_unset"], true);
    assert_eq!(requests[1]["items"].as_array().unwrap().len(), 2);
    assert_eq!(requests[2], requests[0]);
}

#[test]
fn claude_timeout_imports_available_transcript() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("transcript.jsonl");
    let user = json!({"type":"user","sessionId":"session","timestamp":"2026-11-18T10:00:00Z","uuid":"user","message":{"content":"Question"}});
    let answer = json!({"type":"assistant","timestamp":"2026-11-18T10:00:01Z","uuid":"answer","message":{"content":[{"type":"text","text":"Available answer"}]}});
    fs::write(&path, format!("{user}\n{answer}\n")).unwrap();
    let (url, server) = mock(vec![r#"{"segments":2,"skipped":0}"#]);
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
    let state = temp.path().join("state");
    let response = import_hook_transcript(
        &cli,
        &args,
        &client(&cli, false).unwrap(),
        &state,
        Some("different answer"),
        Duration::from_millis(1),
    )
    .unwrap();
    assert_eq!(response.segments, 2);
    let requests = server.join().unwrap();
    assert_eq!(requests[0]["items"][1]["text"], "Available answer");
    let cursors: BTreeMap<String, Cursor> =
        serde_json::from_slice(&fs::read(state.join("cursors.json")).unwrap()).unwrap();
    assert_eq!(
        cursors.values().next().unwrap().offset,
        fs::metadata(path).unwrap().len()
    );
}
