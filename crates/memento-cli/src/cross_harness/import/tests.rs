use super::*;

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
