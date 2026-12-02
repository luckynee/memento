use crate::cross_harness::hooks::generic::{GenericInput, generic_hook};
use crate::cross_harness::test_support::{cli, mock};
use crate::cross_harness::transcript::item;
use chrono::Utc;
use memento_core::protocol::Role;
use serde_json::json;
#[test]
fn generic_hook_registers_claims_ingests_and_releases() {
    let temp = tempfile::tempdir().unwrap();
    let (url, server) = mock(vec![
        "{}",
        r#"{"claimed":true,"parent_harness":"opencode","parent":"parent","digest":"remember"}"#,
        r#"{"segments":1,"skipped":0}"#,
        r#"{"released":true,"removed":[]}"#,
    ]);
    let cli = cli(&url);
    let mut input: GenericInput = serde_json::from_value(json!({
        "event":"session_start",
        "session_id":"child",
        "cwd":temp.path(),
        "parent":{"harness":"opencode","session":"parent","cutoff":"2026-11-18T10:00:00Z"}
    }))
    .unwrap();
    let output = generic_hook(&cli, "custom", &input, false).unwrap();
    assert!(
        output["context"]
            .as_str()
            .unwrap()
            .contains("<memento-continuation>")
    );
    input.event = "turn_end".into();
    input.items = Some(vec![item(
        "one".into(),
        Utc::now(),
        Role::User,
        "hello".into(),
        false,
    )]);
    assert_eq!(
        generic_hook(&cli, "custom", &input, false).unwrap(),
        json!({})
    );
    input.event = "session_deleted".into();
    assert_eq!(
        generic_hook(&cli, "custom", &input, false).unwrap(),
        json!({})
    );
    input.event = "session_end".into();
    assert_eq!(
        generic_hook(&cli, "custom", &input, false).unwrap(),
        json!({})
    );
    input.event = "unknown".into();
    assert_eq!(
        generic_hook(&cli, "custom", &input, false).unwrap(),
        json!({})
    );
    input.event = "session_start".into();
    input.is_subagent = true;
    assert_eq!(
        generic_hook(&cli, "custom", &input, false).unwrap(),
        json!({})
    );
    let requests = server.join().unwrap();
    assert_eq!(requests[0]["parent_harness"], "opencode");
    assert_eq!(requests[0]["parent"], "parent");
    assert_eq!(requests[0]["parent_cutoff"], "2026-11-18T10:00:00Z");
    assert_eq!(requests[1]["harness"], "custom");
    assert_eq!(requests[2]["items"][0]["text"], "hello");
    assert_eq!(requests[3]["reason"], "deleted");
}
