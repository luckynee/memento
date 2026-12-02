use crate::cross_harness::test_support::fixture;
use crate::cross_harness::transcript::{parse_transcript, wait_for_claude_turn};
use crate::cross_harness::{Harness, ImportArgs};
use serde_json::json;
use std::fs;
use std::path::Path;
use std::time::Duration;

#[test]
fn claude_fixture_pairs_tools_and_filters_scaffolding() {
    let parsed = parse_transcript(&fixture("claude.jsonl"), Harness::ClaudeCode, 0).unwrap();
    assert_eq!(parsed.session.as_deref(), Some("claude-session"));
    assert_eq!(parsed.cwd.as_deref(), Some(Path::new("/tmp")));
    assert_eq!(parsed.items.len(), 4);
    assert_eq!(parsed.items.iter().filter(|item| item.injected).count(), 1);
    assert!(
        !parsed
            .items
            .iter()
            .any(|item| item.text.contains("private") || item.text == "ignored")
    );
    let tool = parsed
        .items
        .iter()
        .find_map(|item| item.tool.as_ref())
        .unwrap();
    assert_eq!(tool.name, "edit");
    assert_eq!(
        tool.input,
        json!({"filePath":"a.rs","oldString":"old","newString":"new"})
    );
    assert_eq!(tool.output.as_deref(), Some("failed"));
    assert!(!tool.ok);
    assert_eq!(parsed.pending.len(), 1);
    assert_eq!(parsed.complete_offset, parsed.turn_start.unwrap());
}

#[test]
fn claude_answer_matching_normalizes_whitespace_and_suffixes() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("transcript.jsonl");
    let user = json!({"type":"user","timestamp":"2026-11-18T10:00:00Z","uuid":"user","message":{"content":"Question"}});
    let answer = json!({"type":"assistant","timestamp":"2026-11-18T10:00:01Z","uuid":"answer","message":{"content":[{"type":"text","text":"Intro:  "},{"type":"text","text":"The decision\nwas A. "}]}});
    fs::write(&path, format!("{user}\n{answer}\n")).unwrap();
    let args = ImportArgs {
        harness: Harness::ClaudeCode,
        transcript: path,
        session: Some("session".into()),
        project: Some(temp.path().to_path_buf()),
        full: false,
        identity_harness: None,
        expected_answer: None,
    };
    for expected in [
        "  Intro: The decision was A.\n",
        "The decision  was A.",
        "Prefix Intro: The decision was A.",
    ] {
        assert!(
            wait_for_claude_turn(&args, Some(expected), Duration::ZERO).unwrap(),
            "expected immediate completion for {expected:?}"
        );
    }
    assert!(!wait_for_claude_turn(&args, Some("different"), Duration::ZERO).unwrap());
}
