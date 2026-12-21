use super::*;

pub fn remove(cli: &Cli, args: &RemoveArgs) -> Result<(), CliError> {
    let terminal = io::stdin().is_terminal() && io::stderr().is_terminal();
    if !terminal && !args.yes && !args.dry_run {
        return Err(CliError::other("non-interactive removal requires --yes"));
    }
    let interactive = terminal && !args.yes;
    let mut receipt = crate::receipt::read()
        .map_err(|error| CliError::other(format!("cannot read install receipt: {error}")))?;
    let setup = receipt.get("setup").and_then(Value::as_object).cloned();
    let managed = setup.as_ref().is_some_and(|setup| {
        matches!(
            crate::daemon::saved_mode(Some(setup)),
            Ok(crate::daemon::DaemonMode::Docker | crate::daemon::DaemonMode::Native)
        )
    });
    if args.purge && !managed {
        return Err(CliError::other(
            "cannot purge a non-managed daemon or without saved setup",
        ));
    }
    let context = build_removal_context(args, setup.as_ref())?;
    let saved_matches = setup
        .as_ref()
        .is_some_and(|setup| saved_scope_matches(setup, &context));
    let saved_ids: Vec<&str> = if saved_matches {
        setup
            .as_ref()
            .and_then(|setup| setup.get("harnesses"))
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let selected = select_removal_harnesses(args, interactive, &saved_ids, &context)?;
    if selected.is_empty() {
        return Err(CliError::other("no harnesses selected; specify --harness"));
    }
    let changes = plan_harness_removals(&selected, &context)?;
    let skills_installed = saved_matches
        && setup
            .as_ref()
            .and_then(|setup| setup.get("skills"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
    let skill_dirs = collect_skill_removals(&selected, &saved_ids, skills_installed, &context);
    let embedded = crate::assets::data_dir()?.join("opencode-plugin");
    let purge_mode = args
        .purge
        .then(|| crate::daemon::saved_mode(setup.as_ref()))
        .transpose()?;
    print_purge_plan(cli, purge_mode, &embedded)?;
    let mut receipt_changed = update_removed_receipt(&mut receipt, &selected, &context);
    if receipt_changed {
        println!(
            "  {} - update saved setup",
            crate::receipt::receipt_path()
                .map_err(CliError::other)?
                .display()
        );
    }
    if !confirm_removal(args, interactive)? {
        return Ok(());
    }
    if args.purge {
        confirm_purge(args, terminal, managed)?;
    }
    for (path, output) in changes {
        cross_harness::save_atomic(&path, output.as_bytes())?;
    }
    for path in skill_dirs {
        remove_directory(&path)?;
    }
    if let Some(mode) = purge_mode {
        crate::daemon::purge(cli, mode)?;
        remove_directory(&embedded)?;
        if let Some(setup) = receipt.get_mut("setup").and_then(Value::as_object_mut) {
            setup.insert("managed_daemon".into(), Value::Bool(false));
            setup.insert("daemon_mode".into(), Value::String("external".into()));
            receipt_changed = true;
        }
    }
    if receipt_changed {
        crate::receipt::write(receipt)
            .map_err(|error| CliError::other(format!("cannot update install receipt: {error}")))?;
    }
    println!("Removal complete. Restart your harness.");
    Ok(())
}

fn build_removal_context(
    args: &RemoveArgs,
    setup: Option<&serde_json::Map<String, Value>>,
) -> Result<Context, CliError> {
    let scope = args
        .scope
        .or_else(|| match setup?.get("scope")?.as_str()? {
            "user" => Some(Scope::User),
            "project" => Some(Scope::Project),
            _ => None,
        })
        .ok_or_else(|| CliError::other("--scope is required without saved setup"))?;
    if scope == Scope::User && args.project.is_some() {
        return Err(CliError::other("--project cannot be used with user scope"));
    }
    let project =
        args.project
            .clone()
            .or_else(|| {
                (scope == Scope::Project && args.scope.is_none())
                    .then(|| setup?.get("project")?.as_str().map(PathBuf::from))
                    .flatten()
            })
            .unwrap_or(env::current_dir().map_err(|error| {
                CliError::other(format!("cannot get current directory: {error}"))
            })?);
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| CliError::other("HOME is required"))?;
    let xdg = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let plugin = setup
        .and_then(|setup| setup.get("opencode_plugin"))
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .or_else(|| {
            crate::assets::data_dir()
                .ok()
                .map(|path| path.join("opencode-plugin"))
        });
    Ok(Context {
        scope,
        project,
        home,
        xdg,
        executable: PathBuf::new(),
        plugin,
        skills_source: None,
        install_skills: false,
        embedded_plugin: false,
        url: String::new(),
        daemon_mode: crate::daemon::DaemonMode::External,
        embedding_model: EmbeddingModel::Arctic,
        resume: None,
        primer: None,
        compaction: None,
    })
}

fn print_purge_plan(
    cli: &Cli,
    purge_mode: Option<crate::daemon::DaemonMode>,
    embedded: &Path,
) -> Result<(), CliError> {
    let Some(mode) = purge_mode else {
        println!(
            "  {} - retained: other projects may use this plugin",
            embedded.display()
        );
        return Ok(());
    };
    println!("{PRUNE_DOCKER_TIP}");
    let database = crate::daemon::native_database_path()?;
    let count = crate::daemon::native_memory_count(cli, mode);
    for line in purge_warning_lines(&database, database.is_file(), count, embedded) {
        println!("{line}");
    }
    for path in crate::daemon::native_purge_paths()? {
        println!("  {}", path.display());
    }
    Ok(())
}

fn confirm_removal(args: &RemoveArgs, interactive: bool) -> Result<bool, CliError> {
    if args.dry_run {
        println!("Dry run: no changes made.");
        return Ok(false);
    }
    if interactive
        && !Confirm::new()
            .with_prompt("Apply these changes?")
            .default(false)
            .interact()
            .map_err(prompt_error)?
    {
        println!("Removal cancelled.");
        return Ok(false);
    }
    Ok(true)
}

fn confirm_purge(args: &RemoveArgs, terminal: bool, managed: bool) -> Result<(), CliError> {
    let confirmation = if terminal {
        Some(
            Input::<String>::new()
                .with_prompt("Type purge to destroy managed daemon data")
                .interact_text()
                .map_err(prompt_error)?,
        )
    } else {
        eprintln!("WARNING: non-interactive purge will permanently destroy managed daemon data");
        None
    };
    purge_allowed(managed, terminal, args.yes, confirmation.as_deref())
}
