use crate::cross_harness::cursors::{
    Cursor, auto_gc_stamp, pending_marker, wait_for_pending_marker, write_pending_marker,
};
use crate::cross_harness::import::{SessionPresence, detect_session, import};
use crate::cross_harness::test_support::{cli, fixture, mock};
use crate::cross_harness::{Harness, ImportArgs, client};
use memento_core::protocol::SessionRecord;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::fs::OpenOptions;
use std::io::Write;
use std::thread;
use std::time::{Duration, Instant};

#[test]
fn auto_gc_stamp_limits_each_project_without_spawning() {
    let temp = tempfile::tempdir().unwrap();
    assert!(auto_gc_stamp(temp.path(), "first", 100).unwrap());
    assert!(!auto_gc_stamp(temp.path(), "first", 86499).unwrap());
    assert!(auto_gc_stamp(temp.path(), "first", 86500).unwrap());
    assert!(auto_gc_stamp(temp.path(), "second", 101).unwrap());
}

#[test]
fn pending_marker_waits_and_removes_stale_state() {
    let temp = tempfile::tempdir().unwrap();
    let marker = pending_marker(temp.path(), "claude-code", "session/one");
    assert!(marker.starts_with(temp.path().join("pending")));
    assert_ne!(
        marker,
        pending_marker(temp.path(), "claude-code", "session_2fone")
    );
    write_pending_marker(&marker).unwrap();
    assert!(!wait_for_pending_marker(&marker, Duration::from_millis(120)).unwrap());
    let removal = marker.clone();
    let thread = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        fs::remove_file(removal).unwrap();
    });
    let started = Instant::now();
    assert!(wait_for_pending_marker(&marker, Duration::from_secs(2)).unwrap());
    assert!(started.elapsed() >= Duration::from_millis(100));
    thread.join().unwrap();
    fs::write(&marker, b"1").unwrap();
    assert!(wait_for_pending_marker(&marker, Duration::from_secs(1)).unwrap());
    assert!(!marker.exists());
    let first = marker.with_file_name(format!(
        "{}.1-1",
        marker.file_name().unwrap().to_string_lossy()
    ));
    let second = marker.with_file_name(format!(
        "{}.1-2",
        marker.file_name().unwrap().to_string_lossy()
    ));
    write_pending_marker(&first).unwrap();
    write_pending_marker(&second).unwrap();
    fs::remove_file(&first).unwrap();
    assert!(!wait_for_pending_marker(&marker, Duration::from_millis(10)).unwrap());
    fs::write(&first, b"1").unwrap();
    assert!(!wait_for_pending_marker(&marker, Duration::from_millis(10)).unwrap());
    assert!(!first.exists());
    fs::remove_file(&second).unwrap();
    assert!(wait_for_pending_marker(&marker, Duration::from_millis(10)).unwrap());
}

#[test]
#[cfg(unix)]
fn gc_detects_harness_presence_in_isolated_directories() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let claude = temp.path().join("claude/projects");
    let codex = temp.path().join("codex");
    let binary = temp.path().join("opencode");
    fs::write(&binary, "#!/bin/sh\nprintf 'HTTP 404'\nexit 1\n").unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let mut record: SessionRecord = serde_json::from_value(json!({
        "harness": "opencode",
        "project": "project",
        "session": "abc"
    }))
    .unwrap();
    let cursors = BTreeMap::new();
    assert_eq!(
        detect_session(
            &record,
            &cursors,
            &claude,
            &codex,
            binary.as_os_str(),
            temp.path()
        ),
        SessionPresence::Deleted
    );
    fs::write(
        &binary,
        "#!/bin/sh\nprintf 'Could not reach server'\nexit 1\n",
    )
    .unwrap();
    assert!(matches!(
        detect_session(
            &record,
            &cursors,
            &claude,
            &codex,
            binary.as_os_str(),
            temp.path()
        ),
        SessionPresence::Unknown(_)
    ));
    record.harness = "claude-code".into();
    assert!(matches!(
        detect_session(
            &record,
            &cursors,
            &claude,
            &codex,
            binary.as_os_str(),
            temp.path()
        ),
        SessionPresence::Unknown(_)
    ));
    fs::create_dir_all(claude.join("slug")).unwrap();
    assert_eq!(
        detect_session(
            &record,
            &cursors,
            &claude,
            &codex,
            binary.as_os_str(),
            temp.path()
        ),
        SessionPresence::Deleted
    );
    fs::write(claude.join("slug/abc.jsonl"), "").unwrap();
    assert_eq!(
        detect_session(
            &record,
            &cursors,
            &claude,
            &codex,
            binary.as_os_str(),
            temp.path()
        ),
        SessionPresence::Alive
    );
    record.harness = "codex".into();
    fs::create_dir_all(codex.join("archived_sessions")).unwrap();
    fs::write(codex.join("archived_sessions/rollout-abc.jsonl"), "").unwrap();
    assert_eq!(
        detect_session(
            &record,
            &cursors,
            &claude,
            &codex,
            binary.as_os_str(),
            temp.path()
        ),
        SessionPresence::Alive
    );
}

#[test]
fn cursor_waits_for_results_and_incomplete_lines() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("transcript.jsonl");
    fs::copy(fixture("claude.jsonl"), &path).unwrap();
    let state = temp.path().join("state");
    let (url, server) = mock(vec![
        r#"{"segments":3,"skipped":1}"#,
        r#"{"segments":0,"skipped":4}"#,
        r#"{"segments":1,"skipped":0}"#,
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
    let first = import(&cli, &args, &client, &state).unwrap();
    assert_eq!((first.segments, first.skipped), (3, 1));
    let cursor: BTreeMap<String, Cursor> =
        serde_json::from_slice(&fs::read(state.join("cursors.json")).unwrap()).unwrap();
    let first_offset = cursor.values().next().unwrap().offset;
    let mut file = OpenOptions::new().append(true).open(&path).unwrap();
    let result = r#"{"type":"user","timestamp":"2026-11-18T10:00:06Z","uuid":"u5","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"c2","content":"ok"}]}}"#;
    write!(file, "{result}").unwrap();
    let interim = import(&cli, &args, &client, &state).unwrap();
    assert_eq!((interim.segments, interim.skipped), (0, 4));
    let cursor: BTreeMap<String, Cursor> =
        serde_json::from_slice(&fs::read(state.join("cursors.json")).unwrap()).unwrap();
    assert_eq!(cursor.values().next().unwrap().offset, first_offset);
    writeln!(file).unwrap();
    let last = import(&cli, &args, &client, &state).unwrap();
    assert_eq!((last.segments, last.skipped), (1, 0));
    let requests = server.join().unwrap();
    assert_eq!(requests[0]["items"].as_array().unwrap().len(), 4);
    assert_eq!(requests[1]["items"].as_array().unwrap().len(), 4);
    assert_eq!(requests[2]["items"].as_array().unwrap().len(), 5);
    assert_eq!(requests[2]["items"][4]["tool"]["output"], "ok");
}

#[test]
fn codex_cursor_replays_pending_plan_and_full_import() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("transcript.jsonl");
    fs::copy(fixture("codex.jsonl"), &path).unwrap();
    let state = temp.path().join("state");
    let (url, server) = mock(vec![
        r#"{"segments":5,"skipped":0}"#,
        r#"{"segments":1,"skipped":0}"#,
        r#"{"segments":6,"skipped":0}"#,
    ]);
    let cli = cli(&url);
    let mut args = ImportArgs {
        harness: Harness::Codex,
        transcript: path.clone(),
        session: None,
        project: Some(temp.path().to_path_buf()),
        full: false,
        identity_harness: None,
        expected_answer: None,
    };
    let client = client(&cli, false).unwrap();
    assert_eq!(import(&cli, &args, &client, &state).unwrap().segments, 5);
    let mut file = OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(file, r#"{{"type":"response_item","timestamp":"2026-11-18T10:00:10Z","payload":{{"type":"function_call_output","call_id":"c3","output":"ok"}}}}"#).unwrap();
    assert_eq!(import(&cli, &args, &client, &state).unwrap().segments, 1);
    args.full = true;
    assert_eq!(import(&cli, &args, &client, &state).unwrap().segments, 6);
    let requests = server.join().unwrap();
    assert_eq!(requests[1]["items"][5]["tool"]["name"], "todowrite");
    assert_eq!(
        requests[1]["items"][5]["tool"]["input"]["todos"],
        json!([{"content":"work","status":"in_progress"}])
    );
    assert_eq!(requests[2]["items"].as_array().unwrap().len(), 6);
}

#[test]
fn failed_ingest_does_not_advance_cursor() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("transcript.jsonl");
    fs::copy(fixture("codex.jsonl"), &path).unwrap();
    let state = temp.path().join("state");
    let (url, server) = mock(vec!["not valid JSON"]);
    let cli = cli(&url);
    let args = ImportArgs {
        harness: Harness::Codex,
        transcript: path,
        session: None,
        project: Some(temp.path().to_path_buf()),
        full: false,
        identity_harness: None,
        expected_answer: None,
    };
    assert!(import(&cli, &args, &client(&cli, false).unwrap(), &state).is_err());
    server.join().unwrap();
    assert!(!state.join("cursors.json").exists());
}
