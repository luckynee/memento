use crate::cross_harness::{project_argument_key, project_key};
use std::fs;
use std::path::Path;
use std::process::Command;
#[test]
fn nonexistent_project_arguments_stay_verbatim() {
    let missing = Path::new("memento-missing-project-identifier");
    assert!(!missing.exists());
    assert_eq!(
        project_argument_key(missing).unwrap(),
        "memento-missing-project-identifier"
    );
}

#[test]
fn directory_commands_still_reject_missing_directories() {
    assert!(project_key(Some(Path::new("memento-missing-project-identifier"))).is_err());
}

#[test]
fn project_key_resolves_main_and_linked_worktree() {
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main");
    let worktree = temp.path().join("linked");
    fs::create_dir(&main).unwrap();
    for arguments in [
        vec!["init", "-q"],
        vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.test",
            "commit",
            "--allow-empty",
            "-qm",
            "init",
        ],
        vec![
            "worktree",
            "add",
            "-q",
            "-b",
            "other",
            worktree.to_str().unwrap(),
        ],
    ] {
        assert!(
            Command::new("git")
                .args(arguments)
                .current_dir(&main)
                .status()
                .unwrap()
                .success()
        );
    }
    let expected = main.canonicalize().unwrap().to_str().unwrap().to_string();
    assert_eq!(project_key(Some(&main)).unwrap(), expected);
    assert_eq!(project_key(Some(&worktree)).unwrap(), expected);
    assert_eq!(
        project_key(Some(temp.path())).unwrap(),
        temp.path().canonicalize().unwrap().to_str().unwrap()
    );
}
