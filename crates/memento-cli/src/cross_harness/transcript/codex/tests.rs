use crate::cross_harness::Harness;
use crate::cross_harness::test_support::fixture;
use crate::cross_harness::transcript::codex::codex_output;
use crate::cross_harness::transcript::{Transcript, codex_exec, parse_transcript};
use memento_core::protocol::IngestRequest;
use serde_json::json;

#[test]
fn codex_fixture_pairs_tools_and_detects_exit_code() {
    let parsed = parse_transcript(&fixture("codex.jsonl"), Harness::Codex, 0).unwrap();
    assert_eq!(parsed.session.as_deref(), Some("codex-session"));
    assert_eq!(parsed.items.len(), 5);
    assert_eq!(parsed.items.iter().filter(|item| item.injected).count(), 2);
    assert!(
        !parsed
            .items
            .iter()
            .any(|item| item.text.contains("private"))
    );
    let tools: Vec<_> = parsed
        .items
        .iter()
        .filter_map(|item| item.tool.as_ref())
        .collect();
    assert_eq!(tools[0].name, "bash");
    assert_eq!(tools[0].input["command"], "false");
    assert!(!tools[0].ok);
    assert_eq!(tools[1].name, "apply_patch");
    assert_eq!(tools[1].input["input"], "*** Update File: a.rs");
    assert!(tools[1].ok);
    assert_eq!(parsed.complete_offset, parsed.turn_start.unwrap());
}

#[test]
fn codex_exec_fixture_maps_and_pairs_each_branch() {
    let parsed = parse_transcript(&fixture("codex-exec.jsonl"), Harness::Codex, 0).unwrap();
    assert!(parsed.pending.is_empty());
    let tools: Vec<_> = parsed
        .items
        .iter()
        .filter_map(|item| item.tool.as_ref())
        .collect();
    assert_eq!(tools.len(), 11);
    assert_eq!(tools[0].name, "bash");
    assert_eq!(tools[0].input["command"], "ignored");
    assert_eq!(tools[0].output.as_deref(), Some("done"));
    assert_eq!(tools[1].name, "apply_patch");
    assert_eq!(
        tools[1].input["patchText"],
        "*** Begin Patch\n*** Add File: open.rs\n+hello`)"
    );
    assert_eq!(tools[2].name, "bash");
    assert_eq!(tools[2].input["command"], "printf 'hello'");
    assert!(!tools[2].ok);
    assert_eq!(tools[3].input["command"], "echo \"hello\"");
    assert_eq!(tools[4].input["command"], "printf `hello`");
    assert_eq!(
        tools[5].input["command"],
        "exec tools.exec_command({cmd: value}); tools.exec_command({cmd: 'not first'})"
    );
    assert_eq!(
        tools[6].input["command"],
        "exec await tools.other({}); await tools.web__run('ignored')"
    );
    assert_eq!(tools[7].name, "websearch");
    assert_eq!(tools[7].input["query"], "look up `rust`");
    assert_eq!(tools[8].name, "websearch");
    assert_eq!(tools[8].input["query"], "web");
    assert_eq!(tools[9].name, "exec");
    assert_eq!(tools[9].input, json!({}));
    assert_eq!(tools[10].name, "exec");
    assert_eq!(tools[10].input, json!({}));
    let segmented = memento_core::segment::segment_items(
        &IngestRequest {
            harness: "codex".to_string(),
            project: "project".to_string(),
            session: "session".to_string(),
            items: parsed.items,
        },
        &memento_core::segment::SegmentPolicy::default(),
    );
    assert!(segmented.segments.iter().any(|segment| segment.kind
        == memento_core::protocol::Kind::Command
        && segment.text.starts_with("ignored")));
    assert!(
        !segmented
            .segments
            .iter()
            .any(|segment| segment.text.contains("private result"))
    );
}

#[test]
fn codex_exec_rejects_dynamic_strings_and_truncates_by_character() {
    for script in [
        "tools.exec_command({cmd: `echo ${secret}`})",
        "tools.exec_command({cmd: 'echo ' + secret})",
        "tools.exec_command({not_cmd: 'hello'})",
        "tools.exec_command({options: {cmd: 'nested'}})",
        "tools.exec_command({other: cmd: 'invalid'})",
        "tools.exec_command(() => ({cmd: 'deferred'}))",
        "tools.exec_command({cmd: 'unterminated})",
    ] {
        let (name, input) = codex_exec(script);
        assert_eq!(name, "bash");
        assert_eq!(input["command"], format!("exec {script}"));
    }
    let script = format!("tools.other('{}')", "🙂".repeat(1200));
    let (name, input) = codex_exec(&script);
    assert_eq!(name, "bash");
    assert_eq!(
        input["command"].as_str().unwrap(),
        format!("exec {}", script.chars().take(1000).collect::<String>())
    );
    let (_, input) = codex_exec("tools.web__run(`query ${value}`)");
    assert_eq!(input["query"], "web");
    let (_, input) = codex_exec("tools.exec_command({workdir: '/tmp', cmd: 'pwd'})");
    assert_eq!(input["command"], "pwd");
    let (_, input) = codex_exec("tools.exec_command({options: {cmd: 'nested'}, cmd: 'pwd'})");
    assert_eq!(input["command"], "pwd");
}

#[test]
fn codex_outputs_decode_plain_headers_and_json_wrappers() {
    for header in ["Process exited with code 1", "Exit code: 1"] {
        let (output, ok) = codex_output(&json!(format!("{header}\nERROR_CODE_42")));
        assert!(!ok);
        assert!(output.contains("ERROR_CODE_42"));
    }
    let (output, ok) = codex_output(&json!(
        r#"{"output":"ERROR_CODE_42","metadata":{"exit_code":1}}"#
    ));
    assert_eq!(output, "Exit code: 1\nERROR_CODE_42");
    assert!(!ok);
    let (output, ok) = codex_output(&json!(r#"{"output":"Exit code: 7\nfailed","exit_code":7}"#));
    assert_eq!(output, "Exit code: 7\nfailed");
    assert!(!ok);
    let (output, ok) = codex_output(&json!({"metadata":{"exit_code":2}}));
    assert_eq!(output, "Exit code: 2\n");
    assert!(!ok);
    let (output, ok) = codex_output(&json!({"output":"ok","metadata":{"exit_code":0}}));
    assert_eq!(output, "ok");
    assert!(ok);
    let (name, input) = codex_exec(
        "await tools.apply_patch(`*** Begin Patch\n*** End Patch`); await tools.exec_command({cmd: 'python3 check.py'})",
    );
    assert_eq!(name, "bash");
    assert_eq!(input["command"], "python3 check.py");
}

#[test]
fn codex_output_strips_only_complete_code_mode_envelopes() {
    let raw = json!([
        {"type":"input_text","text":"Script completed\nWall time 0.1 seconds\nOutput:\n"},
        {"type":"input_text","text":"running ledger consistency check\nERROR: ERR_CURSOR_GAP_9902\n"}
    ]);
    let (output, ok) = codex_output(&raw);
    assert_eq!(
        output,
        "running ledger consistency check\nERROR: ERR_CURSOR_GAP_9902\n"
    );
    assert!(ok);
    let (output, ok) = codex_output(&json!("Script completed\nordinary output"));
    assert_eq!(output, "Script completed\nordinary output");
    assert!(ok);
    let (output, ok) = codex_output(&json!({
        "output":"Script completed\nWall time 0.1 seconds\nOutput:\nerror",
        "metadata":{"exit_code":1}
    }));
    assert_eq!(output, "Exit code: 1\nerror");
    assert!(!ok);
}

#[test]
fn codex_fork_metadata_matches_session_and_nonfork_is_unchanged() {
    let parsed = parse_transcript(&fixture("codex.jsonl"), Harness::Codex, 0).unwrap();
    assert!(parsed.codex_forks.is_empty());
    let parsed = parse_transcript(&fixture("codex-fork.jsonl"), Harness::Codex, u64::MAX).unwrap();
    assert!(!parsed.codex_forks.contains_key("other-session"));
    assert_eq!(parsed.codex_forks["fork"].parent, "parent");
    let mut parsed = Transcript::default();
    for parent in ["", "same"] {
        parsed.codex(
            &json!({"type":"session_meta","payload":{
                "id":"same","forked_from_id":parent,"timestamp":"2026-11-20T10:00:00Z"
            }}),
            0,
        );
    }
    assert!(parsed.codex_forks.is_empty());
}
