use super::*;

pub(super) fn validate_selection(
    args: &SetupArgs,
    selected: &[&HarnessEntry],
    overrides: &HashMap<String, bool>,
) -> Result<(), CliError> {
    let has_opencode = selected.iter().any(|entry| entry.id == "opencode");
    if !has_opencode
        && (args.resume.is_some() || args.primer.is_some() || args.compaction.is_some())
    {
        return Err(CliError::other(
            "--resume, --primer and --compaction require the opencode harness",
        ));
    }
    for id in overrides.keys() {
        if !selected.iter().any(|entry| entry.id == id) {
            return Err(CliError::other(format!(
                "subagent memory specified for unselected harness: {id}"
            )));
        }
    }
    Ok(())
}

pub(super) fn select_daemon_mode(
    args: &SetupArgs,
    interactive: bool,
    previous_setup_is_empty: bool,
    previous_mode: crate::daemon::DaemonMode,
) -> Result<crate::daemon::DaemonMode, CliError> {
    match args.daemon {
        Some(mode) => Ok(mode),
        None if interactive => {
            let index = Select::new()
                .with_prompt("Daemon mode")
                .items(["Native (default)", "External"])
                .default(
                    match default_daemon_mode(previous_setup_is_empty, previous_mode) {
                        crate::daemon::DaemonMode::Native | crate::daemon::DaemonMode::Docker => 0,
                        crate::daemon::DaemonMode::External => 1,
                    },
                )
                .interact()
                .map_err(prompt_error)?;
            Ok(match index {
                0 => crate::daemon::DaemonMode::Native,
                _ => crate::daemon::DaemonMode::External,
            })
        }
        None => Ok(default_daemon_mode(previous_setup_is_empty, previous_mode)),
    }
}

pub(super) fn select_embedding_model(
    previous_setup: &serde_json::Map<String, Value>,
) -> Result<EmbeddingModel, CliError> {
    let saved = embedding_model_from_setup(previous_setup)?;
    let choices = [
        "Arctic - general-purpose default",
        "memento-embed-s - fine-tuned on coding-agent sessions, opt-in",
    ];
    let selected = Select::new()
        .with_prompt("Embedding model")
        .items(choices)
        .default(match saved {
            EmbeddingModel::Arctic => 0,
            EmbeddingModel::MementoEmbedS => 1,
        })
        .interact()
        .map_err(prompt_error)?;
    Ok(match selected {
        0 => EmbeddingModel::Arctic,
        _ => EmbeddingModel::MementoEmbedS,
    })
}

pub(super) fn external_embedding_model_error() -> CliError {
    CliError::other(
        "--embedding-model requires native mode; the daemon operator must set MEMENTO_EMBEDDING_MODEL in external mode",
    )
}

pub(super) fn select_scope(args: &SetupArgs, interactive: bool) -> Result<Scope, CliError> {
    match args.scope {
        Some(scope) => Ok(scope),
        None if interactive => {
            if Select::new()
                .with_prompt("Installation scope")
                .items(["This project", "User-wide"])
                .default(0)
                .interact()
                .map_err(prompt_error)?
                == 0
            {
                Ok(Scope::Project)
            } else {
                Ok(Scope::User)
            }
        }
        None => Err(CliError::other("--scope is required with --yes")),
    }
}

pub(super) fn select_harnesses(
    args: &SetupArgs,
    interactive: bool,
) -> Result<Vec<&'static HarnessEntry>, CliError> {
    if !args.harness.is_empty() {
        let mut selected: Vec<&'static HarnessEntry> = Vec::new();
        for id in &args.harness {
            let entry = REGISTRY
                .iter()
                .find(|entry| entry.id == id)
                .ok_or_else(|| CliError::other(format!("unknown harness: {id}")))?;
            if selected
                .iter()
                .any(|selected: &&HarnessEntry| selected.id == entry.id)
            {
                return Err(CliError::other(format!("duplicate harness: {id}")));
            }
            selected.push(entry);
        }
        return Ok(selected);
    }
    if !interactive {
        return Err(CliError::other("--harness is required with --yes"));
    }
    let labels: Vec<String> = REGISTRY
        .iter()
        .map(|entry| {
            format!(
                "{}{}",
                entry.display,
                if detected(entry.executable) {
                    " (detected)"
                } else {
                    ""
                }
            )
        })
        .collect();
    let defaults: Vec<bool> = REGISTRY
        .iter()
        .map(|entry| detected(entry.executable))
        .collect();
    Ok(MultiSelect::new()
        .with_prompt("Harnesses")
        .items(&labels)
        .defaults(&defaults)
        .interact()
        .map_err(prompt_error)?
        .into_iter()
        .map(|index| &REGISTRY[index])
        .collect())
}

pub(super) fn select_subagent_modes(
    selected: &[&HarnessEntry],
    overrides: &HashMap<String, bool>,
    scope: Scope,
    interactive: bool,
) -> Result<HashMap<&'static str, bool>, CliError> {
    let mut modes = HashMap::new();
    for entry in selected {
        if !entry.scopes.contains(&scope) {
            return Err(CliError::other(format!(
                "{} does not support this scope",
                entry.id
            )));
        }
        if let Some(default) = entry.subagent_default {
            let enabled = if let Some(enabled) = overrides.get(entry.id) {
                *enabled
            } else if interactive {
                Confirm::new()
                    .with_prompt(format!(
                        "Give {} subagents parent session memory?",
                        entry.display
                    ))
                    .default(default)
                    .interact()
                    .map_err(prompt_error)?
            } else {
                default
            };
            modes.insert(entry.id, enabled);
        }
    }
    Ok(modes)
}

pub(super) fn select_install_skills(args: &SetupArgs, interactive: bool) -> Result<bool, CliError> {
    if args.skills {
        Ok(true)
    } else if args.no_skills {
        Ok(false)
    } else if interactive {
        Confirm::new()
            .with_prompt("Install memento skills?")
            .default(true)
            .interact()
            .map_err(prompt_error)
    } else {
        Ok(true)
    }
}

pub(super) fn resolve_skills_source(args: &SetupArgs) -> Result<Option<PathBuf>, CliError> {
    let skill_override = args
        .skills_source
        .clone()
        .or_else(|| env::var_os("MEMENTO_SKILLS_DIR").map(PathBuf::from));
    skill_override
        .map(|path| {
            if !path.is_dir() {
                return Err(CliError::other(format!(
                    "skills source directory does not exist: {}",
                    path.display()
                )));
            }
            path.canonicalize().map_err(|error| {
                CliError::other(format!(
                    "cannot resolve skills source {}: {error}",
                    path.display()
                ))
            })
        })
        .transpose()
}

pub(super) fn resolve_opencode_plugin(
    args: &SetupArgs,
    executable: &Path,
    has_opencode: bool,
    interactive: bool,
) -> Result<(Option<PathBuf>, bool), CliError> {
    if !has_opencode {
        return Ok((None, false));
    }
    let override_plugin = args
        .opencode_plugin
        .clone()
        .or_else(|| env::var_os("MEMENTO_OPENCODE_PLUGIN").map(PathBuf::from));
    let mut embedded_plugin = false;
    let plugin = if let Some(plugin) = override_plugin {
        resolve_path(
            &Some(plugin),
            "MEMENTO_OPENCODE_PLUGIN",
            executable,
            "adapters/opencode",
            false,
            "OpenCode plugin directory",
        )?
    } else if crate::assets::OPENCODE_BUNDLE_AVAILABLE {
        embedded_plugin = true;
        Some(crate::assets::data_dir()?.join("opencode-plugin"))
    } else {
        resolve_path(
            &None,
            "MEMENTO_OPENCODE_PLUGIN",
            executable,
            "adapters/opencode",
            interactive,
            "OpenCode plugin directory",
        )?
    }
    .ok_or_else(|| {
        CliError::other("OpenCode plugin directory required: use --opencode-plugin DIR")
    })?;
    let embedded_default = crate::assets::OPENCODE_BUNDLE_AVAILABLE
        && args.opencode_plugin.is_none()
        && env::var_os("MEMENTO_OPENCODE_PLUGIN").is_none();
    if !embedded_default
        && plugin.join("src/index.ts").is_file()
        && !plugin.join("node_modules").is_dir()
    {
        eprintln!(
            "warning: {} has no node_modules; run bun install there",
            plugin.display()
        );
    }
    Ok((Some(plugin), embedded_plugin))
}
