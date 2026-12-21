use super::*;

pub fn run(cli: &Cli, args: &SetupArgs) -> Result<(), CliError> {
    let terminal = io::stdin().is_terminal() && io::stderr().is_terminal();
    if !terminal && !args.yes {
        return Err(CliError::other(
            "non-interactive setup requires --yes; specify --harness, --scope, [--project], [--subagent-memory], [--skills|--no-skills], [--skills-source], [--opencode-plugin], and [--dry-run]",
        ));
    }
    let interactive = terminal && !args.yes;
    let overrides = parse_memory(&args.subagent_memory)?;
    let daemon_healthy = daemon_is_healthy(cli)?;
    let previous_setup = crate::daemon::current_setup()?;
    let previous_mode = crate::daemon::saved_mode(Some(&previous_setup))?;
    match legacy_docker_gate(args.daemon, previous_mode) {
        LegacyDockerGate::NotLegacy => {}
        LegacyDockerGate::Rejected => return Err(docker_mode_removed_error()),
        LegacyDockerGate::OfferMigration => {
            if crate::daemon::offer_migration(cli)? {
                return run(cli, args);
            }
            if crate::daemon::docker_memory_exists()? {
                return Err(docker_mode_removed_error());
            }
            if !interactive {
                return Err(CliError::other(crate::daemon::legacy_docker_hint(false)));
            }
        }
    }
    if matches!(
        &cli.command,
        crate::Command::ReapplySetup | crate::Command::Update(_)
    ) && previous_mode == crate::daemon::DaemonMode::Native
    {
        crate::daemon::require_configured_native_url(cli, &previous_setup)?;
    }
    let daemon_mode =
        select_daemon_mode(args, interactive, previous_setup.is_empty(), previous_mode)?;
    let embedding_model = if daemon_mode == crate::daemon::DaemonMode::Native {
        match args.embedding_model {
            Some(model) => model,
            None if interactive => select_embedding_model(&previous_setup)?,
            None => embedding_model_from_setup(&previous_setup)?,
        }
    } else {
        if args.embedding_model.is_some() {
            return Err(external_embedding_model_error());
        }
        embedding_model_from_setup(&previous_setup)?
    };
    let scope = select_scope(args, interactive)?;
    if scope == Scope::User && args.project.is_some() {
        return Err(CliError::other("--project cannot be used with user scope"));
    }
    let project = args.project.clone().unwrap_or(
        env::current_dir()
            .map_err(|error| CliError::other(format!("cannot get current directory: {error}")))?,
    );
    let home = if scope == Scope::User {
        env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| CliError::other("HOME is required for user scope"))?
    } else {
        PathBuf::new()
    };
    let xdg = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let executable = env::current_exe()
        .map_err(|error| CliError::other(format!("cannot determine executable: {error}")))?;
    let selected = select_harnesses(args, interactive)?;
    if selected.is_empty() {
        return Err(CliError::other("select at least one harness"));
    }
    validate_selection(args, &selected, &overrides)?;
    let has_opencode = selected.iter().any(|entry| entry.id == "opencode");
    let modes = select_subagent_modes(&selected, &overrides, scope, interactive)?;
    let install_skills = select_install_skills(args, interactive)?;
    let skills_source = resolve_skills_source(args)?;
    let (plugin, embedded_plugin) =
        resolve_opencode_plugin(args, &executable, has_opencode, interactive)?;
    let mut context = Context {
        scope,
        project,
        home,
        xdg,
        executable,
        plugin,
        skills_source,
        install_skills,
        embedded_plugin,
        url: cli.url.clone(),
        daemon_mode,
        embedding_model,
        resume: args.resume,
        primer: args.primer,
        compaction: args.compaction,
    };
    if has_opencode
        && interactive
        && (context.resume.is_none() || context.primer.is_none() || context.compaction.is_none())
    {
        prompt_opencode_options(&mut context)?;
    }
    print_plan(&selected, &modes, &context)?;
    if !confirm_changes(args, interactive)? {
        return Ok(());
    }
    let switching_embedding_model = previous_mode == crate::daemon::DaemonMode::Native
        && daemon_mode == crate::daemon::DaemonMode::Native
        && previous_setup
            .get("embedding_model")
            .and_then(Value::as_str)
            .unwrap_or("arctic")
            != embedding_model.alias();
    if daemon_mode == crate::daemon::DaemonMode::Native {
        if previous_mode != crate::daemon::DaemonMode::Native
            && crate::daemon::docker_memory_exists()?
        {
            if crate::daemon::offer_migration(cli)? {
                return run(cli, args);
            }
            return Err(CliError::other(
                "Docker memory exists; migrate it with memento daemon migrate before selecting native mode",
            ));
        }
        crate::daemon::warmup(embedding_model)?;
        if switching_embedding_model {
            if daemon_healthy {
                crate::daemon::native_down(cli)?;
            }
            crate::daemon::start_native(
                cli,
                crate::daemon::idle_seconds(&previous_setup),
                embedding_model,
            )?;
        }
        if !switching_embedding_model
            && (!daemon_healthy || previous_mode != crate::daemon::DaemonMode::Native)
        {
            crate::daemon::start_native(
                cli,
                crate::daemon::idle_seconds(&previous_setup),
                embedding_model,
            )?;
        }
    } else if previous_mode == crate::daemon::DaemonMode::Docker
        && crate::daemon::docker_memory_exists()?
    {
        return Err(CliError::other(
            "legacy Docker Qdrant memory exists; migrate it with memento daemon migrate before selecting external mode",
        ));
    }
    if context.embedded_plugin {
        crate::assets::write_opencode_plugin(&crate::assets::data_dir()?)?;
    }
    apply_selected_harnesses(&selected, &modes, &context)?;
    save_setup_receipt(&context, &selected, &modes, has_opencode, &previous_setup)?;
    if switching_embedding_model {
        println!(
            "Old memory is being re-embedded in the background; run memento doctor to see progress."
        );
    }
    println!("Next: restart your harness; Codex may ask you to trust project hooks.");
    Ok(())
}

fn daemon_is_healthy(cli: &Cli) -> Result<bool, CliError> {
    let health = endpoint(&cli.url, &["health"])?;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(cli.timeout_secs.min(3)))
        .build()
        .map_err(|error| CliError::other(format!("cannot create health client: {error}")))?;
    let mut request = client.get(health);
    if let Some(token) = &cli.token {
        request = request.bearer_auth(token);
    }
    Ok(request
        .send()
        .is_ok_and(|response| response.status().is_success()))
}

fn save_setup_receipt(
    context: &Context,
    selected: &[&HarnessEntry],
    modes: &HashMap<&'static str, bool>,
    has_opencode: bool,
    previous_setup: &serde_json::Map<String, Value>,
) -> Result<(), CliError> {
    let opencode_options = if has_opencode {
        let path =
            opencode_config_path(context.scope == Scope::User, &context.project, &context.xdg);
        let options = crate::doctor::read_opencode_options(&path, context.plugin.as_deref())
            .map_err(|error| {
                CliError::other(format!("cannot read resulting OpenCode options: {error}"))
            })?;
        Some(crate::doctor::resolve_opencode_options(&options))
    } else {
        None
    };
    let setup_receipt = json!({
        "harnesses": selected.iter().map(|entry| entry.id).collect::<Vec<_>>(),
        "scope": if context.scope == Scope::Project { "project" } else { "user" },
        "project": if context.scope == Scope::Project {
            Some(context.project.canonicalize().map_err(|error| CliError::other(format!("cannot canonicalize project {}: {error}", context.project.display())))?.display().to_string())
        } else {
            None
        },
        "subagent_memory": modes,
        "opencode_resume": opencode_options.as_ref().map(|options| options.resume.is_some()),
        "opencode_primer": opencode_options.as_ref().map(|options| options.primer),
        "opencode_compaction": opencode_options.as_ref().map(|options| options.compaction),
        "skills": context.install_skills,
        "managed_daemon": false,
        "daemon_mode": context.daemon_mode.name(),
        "embedding_model": context.embedding_model.alias(),
        "daemon_url": context.url,
        "native_idle_exit_secs": crate::daemon::idle_seconds(previous_setup),
        "opencode_plugin": if context.embedded_plugin {
            None
        } else {
            context.plugin.as_ref().map(|path| path.display().to_string())
        }
    });
    crate::receipt::merge_setup(setup_receipt)
        .map_err(|error| CliError::other(format!("cannot update install receipt: {error}")))
}
