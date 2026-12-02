use crate::cross_harness::Harness;
use crate::cross_harness::test_support::fixture;
use crate::cross_harness::transcript::{parse_transcript, resolve_agy_transcript};
use std::fs;

#[test]
fn agy_fixture_and_transcript_resolution() {
    let temp = tempfile::tempdir().unwrap();
    let logs = temp.path().join("logs");
    fs::create_dir(&logs).unwrap();
    let short = logs.join("transcript.jsonl");
    let full = logs.join("transcript_full.jsonl");
    fs::copy(fixture("agy.jsonl"), &short).unwrap();
    assert_eq!(resolve_agy_transcript(temp.path()), short);
    fs::copy(&short, &full).unwrap();
    assert_eq!(resolve_agy_transcript(temp.path()), full);
    assert_eq!(resolve_agy_transcript(&short), full);
    let parsed = parse_transcript(&full, Harness::Agy, 0).unwrap();
    assert_eq!(parsed.items.len(), 5);
    assert_eq!(parsed.items[0].text, "Please inspect the issue");
    assert_eq!(parsed.items[1].text, "I'll check it.");
    assert_eq!(parsed.items[2].tool.as_ref().unwrap().name, "bash");
    assert_eq!(
        parsed.items[2].tool.as_ref().unwrap().input["command"],
        "false"
    );
    assert_eq!(parsed.items[3].tool.as_ref().unwrap().name, "read");
    assert_eq!(
        parsed.items[3].tool.as_ref().unwrap().input["filePath"],
        "src/main.rs"
    );
    assert!(!parsed.items[4].tool.as_ref().unwrap().ok);
    assert_eq!(
        parsed.items[4].tool.as_ref().unwrap().output.as_deref(),
        Some("failed command")
    );
    assert!(
        !serde_json::to_string(&parsed.items)
            .unwrap()
            .contains("private thought")
    );
    assert_eq!(parsed.complete_offset, 0);
}
