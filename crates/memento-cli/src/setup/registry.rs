use super::*;

pub(super) type SettingsReporter =
    fn(&Path, Option<Harness>, Option<&Path>) -> Result<Vec<String>, String>;

pub(super) struct HarnessEntry {
    pub(super) id: &'static str,
    pub(super) display: &'static str,
    pub(super) executable: &'static str,
    pub(super) scopes: &'static [Scope],
    pub(super) subagent_default: Option<bool>,
    pub(super) hook: Option<Harness>,
    pub(super) skills: SkillHarness,
    pub(super) project_config: &'static str,
    pub(super) user_config: &'static str,
    pub(super) project_skills: &'static str,
    pub(super) user_skills: &'static str,
    pub(super) plan: fn(&HarnessEntry, &Context, bool) -> Result<Change, CliError>,
    pub(super) apply: fn(&HarnessEntry, &Context, bool) -> Result<(), CliError>,
    pub(super) plan_remove: fn(&HarnessEntry, &Context) -> Result<Option<String>, CliError>,
    pub(super) settings: SettingsReporter,
}

pub(super) const SCOPES: &[Scope] = &[Scope::Project, Scope::User];
pub(super) const REGISTRY: &[HarnessEntry] = &[
    HarnessEntry {
        id: "opencode",
        display: "OpenCode",
        executable: "opencode",
        scopes: SCOPES,
        subagent_default: Some(true),
        hook: None,
        skills: SkillHarness::Opencode,
        project_config: "opencode.jsonc",
        user_config: ".config/opencode/opencode.jsonc",
        project_skills: ".opencode/skills",
        user_skills: ".config/opencode/skills",
        plan: plan_opencode,
        apply: apply_opencode,
        plan_remove: remove_opencode,
        settings: crate::doctor::opencode_settings,
    },
    HarnessEntry {
        id: "claude-code",
        display: "Claude Code",
        executable: "claude",
        scopes: SCOPES,
        subagent_default: Some(false),
        hook: Some(Harness::ClaudeCode),
        skills: SkillHarness::ClaudeCode,
        project_config: ".claude/settings.json",
        user_config: ".claude/settings.json",
        project_skills: ".claude/skills",
        user_skills: ".claude/skills",
        plan: plan_hook,
        apply: apply_hook,
        plan_remove: remove_hook,
        settings: crate::doctor::hook_settings,
    },
    HarnessEntry {
        id: "codex",
        display: "Codex",
        executable: "codex",
        scopes: SCOPES,
        subagent_default: Some(true),
        hook: Some(Harness::Codex),
        skills: SkillHarness::Codex,
        project_config: ".codex/hooks.json",
        user_config: ".codex/hooks.json",
        project_skills: ".agents/skills",
        user_skills: ".agents/skills",
        plan: plan_hook,
        apply: apply_hook,
        plan_remove: remove_hook,
        settings: crate::doctor::hook_settings,
    },
    HarnessEntry {
        id: "agy",
        display: "agy",
        executable: "agy",
        scopes: SCOPES,
        subagent_default: None,
        hook: Some(Harness::Agy),
        skills: SkillHarness::Agy,
        project_config: ".agents/hooks.json",
        user_config: ".gemini/config/hooks.json",
        project_skills: ".agents/skills",
        user_skills: ".gemini/config/skills",
        plan: plan_hook,
        apply: apply_hook,
        plan_remove: remove_hook,
        settings: crate::doctor::hook_settings,
    },
];

pub(super) struct Context {
    pub(super) scope: Scope,
    pub(super) project: PathBuf,
    pub(super) home: PathBuf,
    pub(super) xdg: PathBuf,
    pub(super) executable: PathBuf,
    pub(super) plugin: Option<PathBuf>,
    pub(super) skills_source: Option<PathBuf>,
    pub(super) install_skills: bool,
    pub(super) embedded_plugin: bool,
    pub(super) url: String,
    pub(super) daemon_mode: crate::daemon::DaemonMode,
    pub(super) embedding_model: EmbeddingModel,
    pub(super) resume: Option<Toggle>,
    pub(super) primer: Option<Toggle>,
    pub(super) compaction: Option<Compaction>,
}

pub(super) struct Change {
    pub(super) path: PathBuf,
    pub(super) description: String,
}

pub(super) fn prompt_error(error: impl std::fmt::Display) -> CliError {
    CliError::other(format!("setup prompt failed: {error}"))
}

pub(super) fn detected(executable: &str) -> bool {
    env::var_os("PATH").is_some_and(|path| {
        env::split_paths(&path).any(|dir| {
            let path = dir.join(executable);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                path.metadata().is_ok_and(|metadata| {
                    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
                })
            }
            #[cfg(not(unix))]
            {
                path.is_file()
            }
        })
    })
}

pub(super) fn base(context: &Context) -> &Path {
    if context.scope == Scope::User {
        &context.home
    } else {
        &context.project
    }
}

pub(super) fn config_path(entry: &HarnessEntry, context: &Context) -> PathBuf {
    if entry.id == "opencode" {
        return opencode_config_path(context.scope == Scope::User, &context.project, &context.xdg);
    }
    base(context).join(if context.scope == Scope::User {
        entry.user_config
    } else {
        entry.project_config
    })
}

pub(crate) fn settings_for_harness(
    id: &str,
    user: bool,
    project: &Path,
    home: &Path,
    xdg: &Path,
    plugin: Option<&Path>,
) -> Result<Vec<String>, String> {
    let entry = REGISTRY
        .iter()
        .find(|entry| entry.id == id)
        .ok_or_else(|| format!("unknown harness: {id}"))?;
    let path = if id == "opencode" {
        opencode_config_path(user, project, xdg)
    } else {
        let base = if user { home } else { project };
        base.join(if user {
            entry.user_config
        } else {
            entry.project_config
        })
    };
    (entry.settings)(&path, entry.hook, plugin)
}

pub(crate) fn opencode_config_path(user: bool, project: &Path, xdg: &Path) -> PathBuf {
    if user {
        let directory = xdg.join("opencode");
        let jsonc = directory.join("opencode.jsonc");
        let json = directory.join("opencode.json");
        if !jsonc.is_file() && json.is_file() {
            json
        } else {
            jsonc
        }
    } else {
        for name in [
            "opencode.json",
            "opencode.jsonc",
            ".opencode/opencode.json",
            ".opencode/opencode.jsonc",
        ] {
            let path = project.join(name);
            if path.is_file() {
                return path;
            }
        }
        project.join("opencode.jsonc")
    }
}

pub(super) fn skill_path(entry: &HarnessEntry, context: &Context) -> PathBuf {
    base(context).join(if context.scope == Scope::User {
        entry.user_skills
    } else {
        entry.project_skills
    })
}

pub(super) fn memory_summary(entry: &HarnessEntry, enabled: bool) -> &'static str {
    if entry.subagent_default.is_none() {
        "subagent memory not supported"
    } else if entry.hook.is_none() {
        if enabled {
            "subagentMemory digest"
        } else {
            "subagentMemory off"
        }
    } else if enabled {
        "subagent memory on (SubagentStart --subagent-memory digest)"
    } else {
        "subagent memory off"
    }
}

pub(super) fn hook_args(
    entry: &HarnessEntry,
    context: &Context,
    memory: bool,
    dry_run: bool,
) -> Result<InstallArgs, CliError> {
    let harness = entry
        .hook
        .ok_or_else(|| CliError::other("hook registry entry has no harness"))?;
    Ok(InstallArgs {
        harness,
        project: (context.scope == Scope::Project).then(|| context.project.clone()),
        user: context.scope == Scope::User,
        dry_run,
        subagent_memory: entry.subagent_default.map(|_| {
            if memory {
                InstallSubagentMemory::Digest
            } else {
                InstallSubagentMemory::Off
            }
        }),
    })
}

pub(super) fn plan_hook(
    entry: &HarnessEntry,
    context: &Context,
    memory: bool,
) -> Result<Change, CliError> {
    cross_harness::install(
        &hook_args(entry, context, memory, true)?,
        &context.home,
        &context.executable,
    )?;
    Ok(Change {
        path: config_path(entry, context),
        description: "merge lifecycle hooks".into(),
    })
}

pub(super) fn apply_hook(
    entry: &HarnessEntry,
    context: &Context,
    memory: bool,
) -> Result<(), CliError> {
    cross_harness::install(
        &hook_args(entry, context, memory, false)?,
        &context.home,
        &context.executable,
    )?;
    Ok(())
}

pub(super) fn plugin_entry(context: &Context, memory: bool) -> Result<Value, CliError> {
    let plugin = context
        .plugin
        .as_ref()
        .ok_or_else(|| CliError::other("OpenCode plugin directory is required"))?;
    let package = plugin
        .to_str()
        .ok_or_else(|| CliError::other("OpenCode plugin directory is not UTF-8"))?;
    let mut entry = json!({"package":package,"options":{"url":context.url,"subagentMemory":if memory {"digest"} else {"off"}}});
    if context.daemon_mode == crate::daemon::DaemonMode::Native {
        let executable = context
            .executable
            .to_str()
            .filter(|_| context.executable.is_absolute())
            .ok_or_else(|| CliError::other("memento executable must be an absolute UTF-8 path"))?;
        entry["options"]["autostart"] = true.into();
        entry["options"]["mementoBin"] = executable.into();
    }
    Ok(entry)
}
