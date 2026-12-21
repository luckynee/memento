use super::reapply::saved_opencode_options;
use super::*;

#[test]
fn purge_warning_states_memory_count_and_plugin_path() {
    let lines = purge_warning_lines(
        Path::new("/data/memento.db"),
        true,
        Some(10),
        Path::new("/data/opencode-plugin"),
    );
    assert_eq!(
        lines[0],
        "This permanently deletes 10 memories in the native database (/data/memento.db)."
    );
    assert_eq!(
        lines[1],
        "WARNING: purge will destroy /data/opencode-plugin, native database, state, and model cache:"
    );
    let bare = purge_warning_lines(Path::new("/data/memento.db"), false, None, Path::new("/p"));
    assert_eq!(bare.len(), 1);
    assert!(!bare[0].contains("Compose"));
    let unknown = purge_warning_lines(Path::new("/data/memento.db"), true, None, Path::new("/p"));
    assert!(unknown[0].contains("could not be read"));
}

#[test]
fn legacy_docker_gate_rejects_explicit_docker_and_offers_migration_for_saved_docker() {
    use crate::daemon::DaemonMode::{Docker, External, Native};
    assert_eq!(
        legacy_docker_gate(Some(Docker), Native),
        LegacyDockerGate::Rejected
    );
    assert_eq!(
        legacy_docker_gate(Some(Docker), Docker),
        LegacyDockerGate::Rejected
    );
    assert_eq!(
        legacy_docker_gate(None, Docker),
        LegacyDockerGate::OfferMigration
    );
    assert_eq!(
        legacy_docker_gate(Some(Native), Docker),
        LegacyDockerGate::NotLegacy
    );
    assert_eq!(
        legacy_docker_gate(Some(External), Docker),
        LegacyDockerGate::NotLegacy
    );
    assert_eq!(
        legacy_docker_gate(None, Native),
        LegacyDockerGate::NotLegacy
    );
}

#[test]
fn docker_mode_rejection_points_to_native_external_and_migration() {
    let message = docker_mode_removed_error().message;
    assert!(message.contains("--daemon native"));
    assert!(message.contains("--daemon external"));
    assert!(message.contains("memento daemon migrate"));
}

#[test]
fn prune_tip_names_the_safe_command() {
    assert!(PRUNE_DOCKER_TIP.contains("memento daemon prune-docker"));
}

use clap::Parser;

#[test]
fn new_setups_default_to_native_and_saved_setups_keep_their_mode() {
    use crate::daemon::DaemonMode::*;
    assert_eq!(default_daemon_mode(true, Docker), Native);
    assert_eq!(default_daemon_mode(false, Docker), Docker);
    assert_eq!(default_daemon_mode(false, External), External);
}

fn context(root: &Path) -> Context {
    Context {
        scope: Scope::Project,
        project: root.join("project"),
        home: root.join("home"),
        xdg: root.join("xdg"),
        executable: root.join("bin/memento"),
        plugin: Some(root.join("adapters/opencode")),
        skills_source: None,
        install_skills: true,
        embedded_plugin: false,
        url: "http://127.0.0.1:7377".into(),
        daemon_mode: crate::daemon::DaemonMode::External,
        embedding_model: EmbeddingModel::Arctic,
        resume: None,
        primer: None,
        compaction: None,
    }
}

#[test]
fn embedding_model_aliases_resolve_to_expected_repository_ids() {
    assert_eq!(EmbeddingModel::Arctic.alias(), "arctic");
    assert_eq!(
        EmbeddingModel::Arctic.model_id(),
        "Snowflake/snowflake-arctic-embed-s"
    );
    assert_eq!(EmbeddingModel::MementoEmbedS.alias(), "memento-embed-s");
    assert_eq!(
        EmbeddingModel::MementoEmbedS.model_id(),
        "luckynee/memento-embed-s"
    );
}

#[test]
fn external_mode_rejects_embedding_model_selection_with_operator_guidance() {
    let error = external_embedding_model_error();
    assert!(error.message.contains("daemon operator"));
    assert!(error.message.contains("MEMENTO_EMBEDDING_MODEL"));
}

#[test]
fn external_mode_without_embedding_flag_does_not_select_native_model() {
    let saved = serde_json::Map::new();
    assert_eq!(
        embedding_model_from_setup(&saved).unwrap(),
        EmbeddingModel::Arctic
    );
}

#[test]
fn saved_embedding_model_defaults_to_arctic_and_preserves_opt_in_choice() {
    let empty = serde_json::Map::new();
    assert_eq!(
        embedding_model_from_setup(&empty).unwrap(),
        EmbeddingModel::Arctic
    );
    let saved = serde_json::json!({"embedding_model":"memento-embed-s"});
    assert_eq!(
        embedding_model_from_setup(saved.as_object().unwrap()).unwrap(),
        EmbeddingModel::MementoEmbedS
    );
}

#[test]
fn refresh_keeps_saved_embedding_model_in_the_reapplied_setup_arguments() {
    let saved = serde_json::json!({"embedding_model":"memento-embed-s"});
    let model = embedding_model_from_setup(saved.as_object().unwrap()).unwrap();
    let args = SetupArgs {
        harness: vec![],
        scope: Some(Scope::User),
        project: None,
        subagent_memory: vec![],
        resume: None,
        primer: None,
        compaction: None,
        skills: false,
        no_skills: true,
        skills_source: None,
        opencode_plugin: None,
        yes: true,
        start_daemon: false,
        daemon: Some(crate::daemon::DaemonMode::Native),
        embedding_model: Some(model),
        dry_run: false,
    };
    assert_eq!(args.embedding_model, Some(EmbeddingModel::MementoEmbedS));
}

#[test]
fn opencode_native_autostart_preserves_options_and_comments() {
    let temp = tempfile::tempdir().unwrap();
    let mut context = context(temp.path());
    context.daemon_mode = crate::daemon::DaemonMode::Native;
    fs::create_dir_all(&context.project).unwrap();
    let path = context.project.join("opencode.jsonc");
    fs::write(&path, "{\n // keep\n \"plugins\": [{\"package\":\"/x/adapters/opencode\", \"options\":{\"custom\":42}}]\n}").unwrap();
    let native = opencode_merge(&path, &context, true).unwrap();
    assert!(native.contains("// keep"));
    let root = CstRootNode::parse(&native, &ParseOptions::default()).unwrap();
    let value = root.object_value().unwrap().to_serde_value().unwrap();
    assert_eq!(value["plugins"][0]["options"]["custom"], 42);
    assert_eq!(value["plugins"][0]["options"]["autostart"], true);
    assert_eq!(
        value["plugins"][0]["options"]["mementoBin"],
        context.executable.to_str().unwrap()
    );
    fs::write(&path, native).unwrap();
    context.daemon_mode = crate::daemon::DaemonMode::Docker;
    let docker = opencode_merge(&path, &context, true).unwrap();
    assert!(docker.contains("// keep"));
    let root = CstRootNode::parse(&docker, &ParseOptions::default()).unwrap();
    let value = root.object_value().unwrap().to_serde_value().unwrap();
    assert_eq!(value["plugins"][0]["options"]["custom"], 42);
    assert!(value["plugins"][0]["options"].get("autostart").is_none());
    assert!(value["plugins"][0]["options"].get("mementoBin").is_none());
}

#[test]
fn remove_opencode_preserves_foreign_entries_and_comments() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(temp.path());
    fs::create_dir_all(&context.project).unwrap();
    let path = config_path(&REGISTRY[0], &context);
    fs::write(&path, "{\n // keep\n \"plugins\": [{\"package\":\"foreign\"},{\"package\":\"/x/memento/opencode-plugin\"}],\n \"setting\":42\n}").unwrap();
    let output = remove_opencode(&REGISTRY[0], &context).unwrap().unwrap();
    assert!(output.contains("// keep"));
    let value = CstRootNode::parse(&output, &ParseOptions::default())
        .unwrap()
        .to_serde_value()
        .unwrap();
    assert_eq!(value["plugins"], json!([{"package":"foreign"}]));
    assert_eq!(value["setting"], 42);
}

#[test]
fn remove_hooks_preserves_foreign_hooks_and_prunes_empty_events() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(temp.path());
    let entry = &REGISTRY[2];
    let path = config_path(entry, &context);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, json!({"hooks":{"SessionStart":[{"matcher":"x","hooks":[{"command":"memento hook codex"},{"command":"foreign"}]}],"Stop":[{"hooks":[{"command":"memento hook codex"}]}]},"other":1}).to_string()).unwrap();
    let value: Value =
        serde_json::from_str(&remove_hook(entry, &context).unwrap().unwrap()).unwrap();
    assert_eq!(
        value,
        json!({"hooks":{"SessionStart":[{"matcher":"x","hooks":[{"command":"foreign"}]}]},"other":1})
    );
}

#[test]
fn shared_skill_directory_retained_for_remaining_integration_and_errors() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(temp.path());
    let codex = &REGISTRY[2];
    let agy = &REGISTRY[3];
    let path = config_path(agy, &context);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        r#"{"memento":{"Stop":[{"command":"memento hook agy"}]}}"#,
    )
    .unwrap();
    assert!(skill_removal_blocker(&skill_path(codex, &context), &[codex], &context).is_some());
    fs::write(&path, "{").unwrap();
    assert!(
        skill_removal_blocker(&skill_path(codex, &context), &[codex], &context)
            .unwrap()
            .contains("ambiguous")
    );
}

#[test]
fn receipt_removal_preserves_installer_fields_and_other_harnesses() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(temp.path());
    let mut receipt = json!({"method":"script","version":"1","setup":{"scope":"project","project":context.project,"harnesses":["opencode","codex"],"subagent_memory":{"opencode":true,"codex":true},"opencode_plugin":"/x"}}).as_object().unwrap().clone();
    assert!(update_removed_receipt(
        &mut receipt,
        &[&REGISTRY[0]],
        &context
    ));
    assert_eq!(receipt["setup"]["harnesses"], json!(["codex"]));
    assert!(receipt["setup"].get("opencode_plugin").is_none());
    assert!(
        receipt["setup"]["subagent_memory"]
            .get("opencode")
            .is_none()
    );
    assert!(update_removed_receipt(
        &mut receipt,
        &[&REGISTRY[2]],
        &context
    ));
    assert!(!receipt.contains_key("setup"));
    assert_eq!(receipt["method"], "script");
    assert_eq!(receipt["version"], "1");
}

#[test]
fn purge_requires_managed_and_confirmation() {
    assert!(purge_allowed(false, false, true, None).is_err());
    assert!(purge_allowed(true, false, false, None).is_err());
    assert!(purge_allowed(true, true, true, Some("yes")).is_err());
    assert!(purge_allowed(true, true, true, Some("purge")).is_ok());
    assert!(purge_allowed(true, false, true, None).is_ok());
}

#[test]
fn integration_round_trip_for_each_harness() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(temp.path());
    fs::create_dir_all(&context.project).unwrap();
    for entry in REGISTRY {
        let path = config_path(entry, &context);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let initial = if entry.hook.is_none() {
            json!({"plugins":[{"package":"foreign"}],"other":true})
        } else {
            json!({"other":true})
        };
        fs::write(&path, initial.to_string()).unwrap();
        (entry.apply)(entry, &context, entry.subagent_default.unwrap_or(false)).unwrap();
        let output = (entry.plan_remove)(entry, &context).unwrap().unwrap();
        let result: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(result, initial, "{}", entry.id);
    }
}

#[test]
fn registry_defaults_and_scope_plans() {
    let temp = tempfile::tempdir().unwrap();
    let mut context = context(temp.path());
    assert_eq!(
        REGISTRY
            .iter()
            .map(|entry| entry.subagent_default)
            .collect::<Vec<_>>(),
        vec![Some(true), Some(false), Some(true), None]
    );
    for scope in [Scope::Project, Scope::User] {
        context.scope = scope;
        for entry in REGISTRY {
            assert!(entry.scopes.contains(&scope));
            let change =
                (entry.plan)(entry, &context, entry.subagent_default.unwrap_or(false)).unwrap();
            assert_eq!(change.path, config_path(entry, &context));
        }
    }
    assert!(!context.home.exists());
    assert!(!context.project.exists());
}

#[test]
fn summary_describes_each_subagent_decision() {
    assert_eq!(memory_summary(&REGISTRY[0], true), "subagentMemory digest");
    assert_eq!(memory_summary(&REGISTRY[0], false), "subagentMemory off");
    assert_eq!(memory_summary(&REGISTRY[1], false), "subagent memory off");
    assert_eq!(
        memory_summary(&REGISTRY[2], true),
        "subagent memory on (SubagentStart --subagent-memory digest)"
    );
    assert_eq!(
        memory_summary(&REGISTRY[3], false),
        "subagent memory not supported"
    );
}

#[test]
fn flag_parsing_and_invalid_memory() {
    let cli = Cli::try_parse_from([
        "memento",
        "setup",
        "--harness",
        "opencode,codex",
        "--scope",
        "project",
        "--subagent-memory",
        "opencode=on,codex=off",
        "--primer",
        "on",
        "--no-skills",
        "--yes",
        "--dry-run",
    ])
    .unwrap();
    let crate::Command::Setup(args) = cli.command else {
        panic!("expected setup")
    };
    assert_eq!(args.harness, ["opencode", "codex"]);
    assert_eq!(args.primer, Some(Toggle::On));
    assert!(Cli::try_parse_from(["memento", "setup", "--primer", "invalid"]).is_err());
    assert!(!parse_memory(&args.subagent_memory).unwrap()["codex"]);
    assert!(parse_memory(&["agy=off".into()]).is_err());
    assert!(parse_memory(&["codex=invalid".into()]).is_err());
}

#[test]
fn non_tty_without_yes_fails() {
    let cli = Cli::try_parse_from(["memento", "setup"]).unwrap();
    let crate::Command::Setup(ref args) = cli.command else {
        panic!("expected setup")
    };
    if !io::stdin().is_terminal() {
        assert!(run(&cli, args).unwrap_err().message.contains("--yes"));
    }
}

#[test]
fn opencode_merge_preserves_other_settings_and_jsonc() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(temp.path());
    fs::create_dir_all(&context.project).unwrap();
    let path = context.project.join("opencode.jsonc");
    let initial: Value =
        serde_json::from_str(&opencode_merge(&path, &context, true).unwrap()).unwrap();
    assert_eq!(initial["plugins"][0]["options"]["subagentMemory"], "digest");
    fs::write(&path, r#"{"other":42,"plugins":[{"package":"foreign"}]}"#).unwrap();
    let merged: Value =
        serde_json::from_str(&opencode_merge(&path, &context, false).unwrap()).unwrap();
    assert_eq!(merged["other"], 42);
    assert_eq!(merged["plugins"][0]["package"], "foreign");
    assert_eq!(merged["plugins"][1]["options"]["subagentMemory"], "off");
    fs::write(
        &path,
        r#"{"plugins":[{"package":"/old/adapters/opencode","options":{"jev":false,"url":"old"}}]}"#,
    )
    .unwrap();
    let updated: Value =
        serde_json::from_str(&opencode_merge(&path, &context, true).unwrap()).unwrap();
    assert_eq!(updated["plugins"].as_array().unwrap().len(), 1);
    assert_eq!(updated["plugins"][0]["options"]["jev"], false);
    assert_eq!(updated["plugins"][0]["options"]["url"], context.url);
    let jsonc = "{\n // keep this\n \"plugins\": [],\n}";
    fs::write(&path, jsonc).unwrap();
    apply_opencode(&REGISTRY[0], &context, true).unwrap();
    let merged = fs::read_to_string(&path).unwrap();
    assert!(merged.contains("// keep this"));
    let root = CstRootNode::parse(&merged, &ParseOptions::default()).unwrap();
    assert_eq!(
        root.to_serde_value().unwrap()["plugins"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn opencode_resume_primer_and_compaction_merge_and_saved_options() {
    let temp = tempfile::tempdir().unwrap();
    let mut context = context(temp.path());
    fs::create_dir_all(&context.project).unwrap();
    let path = context.project.join("opencode.jsonc");
    fs::write(&path, r#"{"plugins":[{"package":"/old/adapters/opencode","options":{"resume":{"idleMinutes":12},"projectPrimer":{"budget":1234},"compaction":"memento","other":42}}]}"#).unwrap();
    let preserved: Value =
        serde_json::from_str(&opencode_merge(&path, &context, true).unwrap()).unwrap();
    assert_eq!(
        preserved["plugins"][0]["options"]["resume"]["idleMinutes"],
        12
    );
    assert_eq!(preserved["plugins"][0]["options"]["compaction"], "memento");
    context.resume = Some(Toggle::On);
    context.primer = Some(Toggle::On);
    context.compaction = Some(Compaction::Memento);
    let enabled: Value =
        serde_json::from_str(&opencode_merge(&path, &context, true).unwrap()).unwrap();
    assert_eq!(
        enabled["plugins"][0]["options"]["resume"]["idleMinutes"],
        12
    );
    assert_eq!(
        enabled["plugins"][0]["options"]["projectPrimer"]["budget"],
        1234
    );
    fs::write(&path, enabled.to_string()).unwrap();
    context.resume = Some(Toggle::Off);
    context.primer = Some(Toggle::Off);
    context.compaction = Some(Compaction::Native);
    let disabled: Value =
        serde_json::from_str(&opencode_merge(&path, &context, true).unwrap()).unwrap();
    assert!(disabled["plugins"][0]["options"].get("resume").is_none());
    assert!(
        disabled["plugins"][0]["options"]
            .get("projectPrimer")
            .is_none()
    );
    assert!(
        disabled["plugins"][0]["options"]
            .get("compaction")
            .is_none()
    );
    assert_eq!(disabled["plugins"][0]["options"]["other"], 42);
    fs::write(&path, disabled.to_string()).unwrap();
    context.resume = Some(Toggle::On);
    context.primer = Some(Toggle::On);
    context.compaction = Some(Compaction::Memento);
    let enabled: Value =
        serde_json::from_str(&opencode_merge(&path, &context, true).unwrap()).unwrap();
    assert_eq!(enabled["plugins"][0]["options"]["resume"], true);
    assert_eq!(enabled["plugins"][0]["options"]["projectPrimer"], true);
    assert_eq!(enabled["plugins"][0]["options"]["compaction"], "memento");
    assert_eq!(
        saved_opencode_options(
            &json!({"opencode_resume":true,"opencode_primer":true,"opencode_compaction":"memento"})
        ),
        (
            Some(Toggle::On),
            Some(Toggle::On),
            Some(Compaction::Memento)
        )
    );
    assert_eq!(saved_opencode_options(&json!({})), (None, None, None));
    assert_eq!(
        saved_opencode_options(
            &json!({"opencode_resume":false,"opencode_primer":false,"opencode_compaction":"native"})
        ),
        (
            Some(Toggle::Off),
            Some(Toggle::Off),
            Some(Compaction::Native)
        )
    );
}

#[test]
fn opencode_jsonc_update_is_idempotent_and_keeps_comments() {
    let temp = tempfile::tempdir().unwrap();
    let mut context = context(temp.path());
    context.plugin = Some(temp.path().join("memento/opencode-plugin"));
    fs::create_dir_all(&context.project).unwrap();
    let path = context.project.join("opencode.jsonc");
    fs::write(
        &path,
        format!(
            "{{\n  // root comment\n  \"plugins\": [{{\n    \"package\": \"{}/\",\n    \"options\": {{\n      // option comment\n      \"jev\": false,\n      \"url\": \"old\",\n    }},\n  }},],\n}}",
            context.plugin.as_ref().unwrap().display()
        ),
    )
    .unwrap();
    apply_opencode(&REGISTRY[0], &context, true).unwrap();
    apply_opencode(&REGISTRY[0], &context, false).unwrap();
    let merged = fs::read_to_string(&path).unwrap();
    assert!(merged.contains("// root comment"));
    assert!(merged.contains("// option comment"));
    let root = CstRootNode::parse(&merged, &ParseOptions::default()).unwrap();
    let value = root.to_serde_value().unwrap();
    assert_eq!(value["plugins"].as_array().unwrap().len(), 1);
    assert_eq!(value["plugins"][0]["options"]["jev"], false);
    assert_eq!(value["plugins"][0]["options"]["subagentMemory"], "off");
}

#[test]
fn invalid_opencode_config_fails_plan_and_apply_with_snippet() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(temp.path());
    fs::create_dir_all(&context.project).unwrap();
    let path = context.project.join("opencode.jsonc");
    fs::write(&path, "{\"plugins\": [invalid]}").unwrap();
    for error in [
        plan_opencode(&REGISTRY[0], &context, true).err().unwrap(),
        apply_opencode(&REGISTRY[0], &context, true).unwrap_err(),
    ] {
        assert!(error.message.contains(path.to_str().unwrap()));
        assert!(error.message.contains("Add this entry"));
        assert!(error.message.contains("\"package\""));
    }
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        "{\"plugins\": [invalid]}"
    );
}

#[test]
fn dry_run_does_not_write() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(temp.path());
    for entry in REGISTRY {
        (entry.plan)(entry, &context, entry.subagent_default.unwrap_or(false)).unwrap();
    }
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
}
