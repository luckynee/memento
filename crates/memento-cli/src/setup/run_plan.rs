use super::*;

pub(super) fn prompt_opencode_options(context: &mut Context) -> Result<(), CliError> {
    let path = opencode_config_path(context.scope == Scope::User, &context.project, &context.xdg);
    let current = if path.exists() {
        let planned = opencode_merge(&path, context, true)?;
        crate::doctor::opencode_options_from_text(&planned, &path, context.plugin.as_deref())
            .map_err(|error| CliError::other(format!("cannot read OpenCode settings: {error}")))?
    } else {
        Value::Null
    };
    let resolved = crate::doctor::resolve_opencode_options(&current);
    if context.resume.is_none() {
        context.resume = Some(
            if Confirm::new()
                .with_prompt("Compact long OpenCode sessions after 60 min idle (resume)?")
                .default(resolved.resume.is_some())
                .interact()
                .map_err(prompt_error)?
            {
                Toggle::On
            } else {
                Toggle::Off
            },
        );
    }
    if context.primer.is_none() {
        context.primer = Some(
            if Confirm::new()
                .with_prompt("Include recent project memory in every new OpenCode session (primer)? /memento-new does this for a single chat either way")
                .default(resolved.primer)
                .interact()
                .map_err(prompt_error)?
            {
                Toggle::On
            } else {
                Toggle::Off
            },
        );
    }
    if context.compaction.is_none() {
        context.compaction = Some(
            if Confirm::new()
                .with_prompt("Use memento digest for OpenCode compaction (no model summary)?")
                .default(resolved.compaction == "memento")
                .interact()
                .map_err(prompt_error)?
            {
                Compaction::Memento
            } else {
                Compaction::Native
            },
        );
    }
    Ok(())
}

pub(super) fn print_plan(
    selected: &[&HarnessEntry],
    modes: &HashMap<&'static str, bool>,
    context: &Context,
) -> Result<(), CliError> {
    println!("Planned changes:");
    for entry in selected {
        let memory = modes.get(entry.id).copied().unwrap_or(false);
        println!("  {}: {}", entry.display, memory_summary(entry, memory));
        if entry.id == "opencode" {
            print_opencode_preview(entry, context, memory)?;
        }
        let change = (entry.plan)(entry, context, memory)?;
        println!(
            "  {}: {} - {}",
            entry.display,
            change.path.display(),
            change.description
        );
        if context.install_skills {
            let skills = InstallSkillsArgs {
                harness: entry.skills,
                project: (context.scope == Scope::Project).then(|| context.project.clone()),
                user: context.scope == Scope::User,
                source: context.skills_source.clone(),
                dry_run: true,
            };
            cross_harness::install_skills(&skills, &context.home)?;
            println!(
                "  {}: {} - install {} skills",
                entry.display,
                skill_path(entry, context).display(),
                if context.skills_source.is_some() {
                    "override"
                } else {
                    "embedded"
                }
            );
        }
    }
    Ok(())
}

pub(super) fn print_opencode_preview(
    entry: &HarnessEntry,
    context: &Context,
    memory: bool,
) -> Result<(), CliError> {
    let path = config_path(entry, context);
    let output = opencode_merge(&path, context, memory)?;
    let options =
        crate::doctor::opencode_options_from_text(&output, &path, context.plugin.as_deref())
            .map_err(|error| {
                CliError::other(format!("cannot preview OpenCode options: {error}"))
            })?;
    let settings = crate::doctor::resolve_opencode_options(&options);
    println!(
        "  OpenCode: resume={} compaction={} primer={}",
        settings.resume_summary(),
        settings.compaction,
        if settings.primer { "on" } else { "off" }
    );
    Ok(())
}

pub(super) fn confirm_changes(args: &SetupArgs, interactive: bool) -> Result<bool, CliError> {
    if args.dry_run {
        println!("Dry run: no changes made.");
        return Ok(false);
    }
    if interactive
        && !Confirm::new()
            .with_prompt("Apply these changes?")
            .default(true)
            .interact()
            .map_err(prompt_error)?
    {
        println!("Setup cancelled.");
        return Ok(false);
    }
    Ok(true)
}

pub(super) fn apply_selected_harnesses(
    selected: &[&HarnessEntry],
    modes: &HashMap<&'static str, bool>,
    context: &Context,
) -> Result<(), CliError> {
    for entry in selected {
        (entry.apply)(
            entry,
            context,
            modes.get(entry.id).copied().unwrap_or(false),
        )
        .map_err(|error| {
            CliError::other(format!("{} setup failed: {}", entry.display, error.message))
        })?;
        if context.install_skills {
            let skills = InstallSkillsArgs {
                harness: entry.skills,
                project: (context.scope == Scope::Project).then(|| context.project.clone()),
                user: context.scope == Scope::User,
                source: context.skills_source.clone(),
                dry_run: false,
            };
            cross_harness::install_skills(&skills, &context.home).map_err(|error| {
                CliError::other(format!(
                    "{} skills failed: {}",
                    entry.display, error.message
                ))
            })?;
        }
        println!("{}: setup complete", entry.display);
    }
    Ok(())
}
