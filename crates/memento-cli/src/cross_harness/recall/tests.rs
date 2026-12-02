use super::*;
use crate::cross_harness::tests::{DIGEST_FACTS, recall_item, recall_turn};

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
