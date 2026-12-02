use crate::cross_harness::install::hooks::merge_hooks;
use crate::cross_harness::install::install;
use crate::cross_harness::{Harness, InstallArgs, InstallSubagentMemory};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
#[test]
fn agy_hooks_merge_and_are_idempotent() {
    let mut hooks = json!({"other":{"Stop":[{"command":"other"}]}});
    merge_hooks(
        &mut hooks,
        Harness::Agy,
        Path::new("/usr/bin/memento"),
        None,
    )
    .unwrap();
    let first = hooks.clone();
    merge_hooks(
        &mut hooks,
        Harness::Agy,
        Path::new("/usr/bin/memento"),
        None,
    )
    .unwrap();
    assert_eq!(hooks, first);
    assert_eq!(hooks["other"]["Stop"][0]["command"], "other");
    assert_eq!(
        hooks["memento"]["SessionStart"][0]["command"],
        "/usr/bin/memento hook agy"
    );
    assert_eq!(hooks["memento"]["Stop"][0]["timeout"], 30);
}

#[test]
fn subagent_install_merges_switches_and_removes_only_own_hook() {
    for harness in [Harness::ClaudeCode, Harness::Codex] {
        let mut value =
            json!({"hooks":{"SubagentStart":[{"matcher":"worker","hooks":[{"command":"other"}]}]}});
        merge_hooks(
            &mut value,
            harness,
            Path::new("/bin/memento"),
            Some(InstallSubagentMemory::Digest),
        )
        .unwrap();
        let first = value.clone();
        merge_hooks(
            &mut value,
            harness,
            Path::new("/bin/memento"),
            Some(InstallSubagentMemory::Digest),
        )
        .unwrap();
        assert_eq!(value, first);
        assert_eq!(
            value["hooks"]["SubagentStart"][1]["hooks"][0]["command"],
            format!(
                "/bin/memento hook {} --subagent-memory digest",
                harness.name()
            )
        );
        merge_hooks(
            &mut value,
            harness,
            Path::new("/bin/memento"),
            Some(InstallSubagentMemory::Filtered),
        )
        .unwrap();
        assert_eq!(
            value["hooks"]["SubagentStart"][1]["hooks"][0]["command"],
            format!(
                "/bin/memento hook {} --subagent-memory filtered",
                harness.name()
            )
        );
        merge_hooks(&mut value, harness, Path::new("/bin/memento"), None).unwrap();
        assert_eq!(
            value["hooks"]["SubagentStart"],
            json!([{"matcher":"worker","hooks":[{"command":"other"}]}])
        );
    }
}

#[test]
fn reinstall_recognizes_old_paths_and_preserves_unrelated_handlers() {
    for harness in [Harness::ClaudeCode, Harness::Codex] {
        let old = format!(
            "'/old directory/memento' hook {} --old-flag",
            harness.name()
        );
        let unrelated = format!("/bin/other hook {} --label memento", harness.name());
        let mut value = json!({"hooks": {
            "SessionStart": [{"hooks":[{"command":old},{"command":unrelated}]}],
            "Stop": [{"hooks":[{"command":old,"async":true},{"command":unrelated}]}],
            "SessionEnd": [{"hooks":[{"command":old},{"command":unrelated}]}],
            "SubagentStart": [{"hooks":[{"command":old},{"command":unrelated}]}]
        }});
        merge_hooks(
            &mut value,
            harness,
            Path::new("/new/memento"),
            Some(InstallSubagentMemory::Off),
        )
        .unwrap();
        for event in ["SessionStart", "Stop"] {
            let handlers = value["hooks"][event][0]["hooks"].as_array().unwrap();
            assert_eq!(handlers.len(), 2);
            assert_eq!(
                handlers[0]["command"],
                format!("/new/memento hook {}", harness.name())
            );
            assert_eq!(handlers[1]["command"], unrelated);
        }
        assert!(value["hooks"]["Stop"][0]["hooks"][0].get("async").is_none());
        for event in ["SessionEnd", "SubagentStart"] {
            assert_eq!(
                value["hooks"][event][0]["hooks"],
                json!([{"command":unrelated}])
            );
        }
    }
}

#[test]
fn agy_reinstall_updates_old_paths_without_removing_other_handlers() {
    let mut value = json!({"memento":{"SessionStart":[{"command":"'/old path/memento' hook agy --old"},{"command":"/bin/other memento"}],"Stop":[{"command":"/old/memento hook agy"},{"command":"/bin/other memento"}]}});
    merge_hooks(&mut value, Harness::Agy, Path::new("/new/memento"), None).unwrap();
    for event in ["SessionStart", "Stop"] {
        assert_eq!(value["memento"][event].as_array().unwrap().len(), 2);
        assert_eq!(
            value["memento"][event][0]["command"],
            "/new/memento hook agy"
        );
        assert_eq!(value["memento"][event][1]["command"], "/bin/other memento");
    }
}

#[test]
fn install_merges_is_idempotent_and_backs_up() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join(".codex");
    fs::create_dir(&directory).unwrap();
    let path = directory.join("hooks.json");
    let original =
        br#"{"other":true,"hooks":{"Stop":[{"hooks":[{"type":"command","command":"existing"}]}]}}"#;
    fs::write(&path, original).unwrap();
    let args = InstallArgs {
        harness: Harness::Codex,
        project: None,
        user: true,
        dry_run: false,
        subagent_memory: None,
    };
    install(&args, temp.path(), Path::new("/usr/bin/memento")).unwrap();
    assert_eq!(fs::read(path.with_extension("json.bak")).unwrap(), original);
    let first = fs::read(&path).unwrap();
    let merged: Value = serde_json::from_slice(&first).unwrap();
    assert_eq!(merged["other"], true);
    assert_eq!(merged["hooks"]["Stop"].as_array().unwrap().len(), 2);
    assert_eq!(
        merged["hooks"]["SessionStart"][0]["matcher"],
        "startup|resume|compact"
    );
    assert_eq!(
        merged["hooks"]["SessionStart"][0]["hooks"][0]["additionalContextLimit"],
        5000
    );
    assert!(
        merged["hooks"]["Stop"][1]["hooks"][0]
            .get("async")
            .is_none()
    );
    assert!(merged["hooks"].get("SessionEnd").is_none());
    assert_eq!(
        merged["hooks"]["SubagentStart"][0]["hooks"][0]["command"],
        "/usr/bin/memento hook codex --subagent-memory digest"
    );
    install(&args, temp.path(), Path::new("/usr/bin/memento")).unwrap();
    assert_eq!(fs::read(&path).unwrap(), first);
    assert_eq!(fs::read(path.with_extension("json.bak")).unwrap(), original);
    let dry = InstallArgs {
        harness: Harness::ClaudeCode,
        project: Some(temp.path().to_path_buf()),
        user: false,
        dry_run: true,
        subagent_memory: None,
    };
    let output: Value = serde_json::from_str(
        &install(&dry, temp.path(), Path::new("/bin/memento"))
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        output["hooks"]["Stop"][0]["hooks"][0]["command"],
        "/bin/memento hook claude-code"
    );
    assert!(
        output["hooks"]["Stop"][0]["hooks"][0]
            .get("async")
            .is_none()
    );
    assert!(!temp.path().join(".claude/settings.json").exists());
    assert!(output["hooks"].get("SubagentStart").is_none());

    let disabled = InstallArgs {
        subagent_memory: Some(InstallSubagentMemory::Off),
        ..args
    };
    install(&disabled, temp.path(), Path::new("/usr/bin/memento")).unwrap();
    let disabled: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(disabled["hooks"].get("SubagentStart").is_none());
}

#[test]
fn reinstall_removes_only_matching_session_end_handlers_and_updates_stop() {
    for harness in [Harness::ClaudeCode, Harness::Codex] {
        let command = format!("/bin/memento hook {}", harness.name());
        let mut value = json!({"hooks": {
            "Stop": [{"hooks": [{"type":"command","command": command,"async":true}, {"command":"other","async":true}]}],
            "SessionEnd": [
                {"matcher":"x","hooks":[{"command":command},{"command":"other"}]},
                {"hooks":[{"command":command}]},
                {"hooks":[]}
            ]
        }});
        merge_hooks(&mut value, harness, Path::new("/bin/memento"), None).unwrap();
        assert!(value["hooks"]["Stop"][0]["hooks"][0].get("async").is_none());
        assert_eq!(value["hooks"]["Stop"][0]["hooks"][1]["async"], true);
        if matches!(harness, Harness::Codex) {
            assert_eq!(value["hooks"]["Stop"][0]["hooks"][0]["timeout"], 30);
        }
        assert_eq!(value["hooks"]["SessionEnd"].as_array().unwrap().len(), 2);
        assert_eq!(
            value["hooks"]["SessionEnd"][0]["hooks"],
            json!([{"command":"other"}])
        );
        assert_eq!(value["hooks"]["SessionEnd"][1]["hooks"], json!([]));
    }
}
