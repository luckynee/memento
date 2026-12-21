use super::*;

pub(crate) fn reapply_saved_setup(cli: &Cli) -> Result<(), CliError> {
    let receipt = crate::receipt::read()
        .map_err(|error| CliError::other(format!("cannot read install receipt: {error}")))?;
    let setup = receipt
        .get("setup")
        .and_then(Value::as_object)
        .ok_or_else(|| CliError::other("install receipt has no saved setup"))?;
    let harnesses = setup
        .get("harnesses")
        .and_then(Value::as_array)
        .ok_or_else(|| CliError::other("saved setup has no harness list"))?
        .iter()
        .map(|value| {
            value
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| CliError::other("saved harness id is not a string"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let scope = match setup.get("scope").and_then(Value::as_str) {
        Some("project") => Scope::Project,
        Some("user") => Scope::User,
        _ => return Err(CliError::other("saved setup has invalid scope")),
    };
    let subagent_memory = setup
        .get("subagent_memory")
        .and_then(Value::as_object)
        .map(|modes| {
            modes
                .iter()
                .filter_map(|(id, enabled)| {
                    enabled
                        .as_bool()
                        .map(|enabled| format!("{id}={}", if enabled { "on" } else { "off" }))
                })
                .collect()
        })
        .unwrap_or_default();
    let skills = setup.get("skills").and_then(Value::as_bool).unwrap_or(true);
    let plugin = setup
        .get("opencode_plugin")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    let (resume, primer, compaction) = saved_opencode_options(&Value::Object(setup.clone()));
    let embedding_model = embedding_model_from_setup(setup)?;
    let args = SetupArgs {
        harness: harnesses,
        scope: Some(scope),
        project: setup
            .get("project")
            .and_then(Value::as_str)
            .map(PathBuf::from),
        subagent_memory,
        resume,
        primer,
        compaction,
        skills,
        no_skills: !skills,
        skills_source: None,
        opencode_plugin: plugin,
        yes: true,
        start_daemon: false,
        daemon: Some(crate::daemon::saved_mode(Some(setup))?),
        embedding_model: Some(embedding_model),
        dry_run: false,
    };
    run(cli, &args)
}

pub(crate) fn reapply_native_opencode(
    cli: &Cli,
    setup: &serde_json::Map<String, Value>,
) -> Result<(), CliError> {
    if !setup
        .get("harnesses")
        .and_then(Value::as_array)
        .is_some_and(|harnesses| {
            harnesses
                .iter()
                .any(|item| item.as_str() == Some("opencode"))
        })
    {
        return Ok(());
    }
    let scope = match setup.get("scope").and_then(Value::as_str) {
        Some("project") => Scope::Project,
        Some("user") => Scope::User,
        _ => return Err(CliError::other("saved setup has invalid scope")),
    };
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| CliError::other("HOME is required"))?;
    let xdg = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let project = setup
        .get("project")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_default();
    let plugin = setup
        .get("opencode_plugin")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or(crate::assets::data_dir()?.join("opencode-plugin"));
    let embedding_model = embedding_model_from_setup(setup)?;
    let context = Context {
        scope,
        project,
        home,
        xdg,
        executable: env::current_exe()
            .map_err(|error| CliError::other(format!("cannot determine executable: {error}")))?,
        plugin: Some(plugin),
        skills_source: None,
        install_skills: false,
        embedded_plugin: false,
        url: cli.url.clone(),
        daemon_mode: crate::daemon::DaemonMode::Native,
        embedding_model,
        resume: None,
        primer: None,
        compaction: None,
    };
    let memory = setup
        .get("subagent_memory")
        .and_then(Value::as_object)
        .and_then(|modes| modes.get("opencode"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let path = opencode_config_path(scope == Scope::User, &context.project, &context.xdg);
    let output = opencode_merge(&path, &context, memory)?;
    cross_harness::save_atomic(&path, output.as_bytes())
}

pub(super) fn saved_opencode_options(
    setup: &Value,
) -> (Option<Toggle>, Option<Toggle>, Option<Compaction>) {
    let resume = setup
        .get("opencode_resume")
        .and_then(Value::as_bool)
        .map(|enabled| if enabled { Toggle::On } else { Toggle::Off });
    let compaction = match setup.get("opencode_compaction").and_then(Value::as_str) {
        Some("memento") => Some(Compaction::Memento),
        Some("native") => Some(Compaction::Native),
        _ => None,
    };
    let primer = setup
        .get("opencode_primer")
        .and_then(Value::as_bool)
        .map(|enabled| if enabled { Toggle::On } else { Toggle::Off });
    (resume, primer, compaction)
}
