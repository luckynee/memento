use super::*;

pub(super) fn select_removal_harnesses(
    args: &RemoveArgs,
    interactive: bool,
    saved_ids: &[&str],
    context: &Context,
) -> Result<Vec<&'static HarnessEntry>, CliError> {
    let selected = if !args.harness.is_empty() {
        let mut selected = Vec::new();
        for id in &args.harness {
            let entry = REGISTRY
                .iter()
                .find(|entry| entry.id == id)
                .ok_or_else(|| CliError::other(format!("unknown harness: {id}")))?;
            if selected
                .iter()
                .any(|other: &&HarnessEntry| other.id == entry.id)
            {
                return Err(CliError::other(format!("duplicate harness: {id}")));
            }
            selected.push(entry);
        }
        selected
    } else if interactive {
        let candidates: Vec<&HarnessEntry> = REGISTRY
            .iter()
            .filter(|entry| {
                saved_ids.contains(&entry.id)
                    || (entry.plan_remove)(entry, context).ok().flatten().is_some()
            })
            .collect();
        let labels: Vec<&str> = candidates.iter().map(|entry| entry.display).collect();
        let defaults: Vec<bool> = candidates
            .iter()
            .map(|entry| saved_ids.contains(&entry.id))
            .collect();
        MultiSelect::new()
            .with_prompt("Harnesses to remove")
            .items(&labels)
            .defaults(&defaults)
            .interact()
            .map_err(prompt_error)?
            .into_iter()
            .map(|index| candidates[index])
            .collect()
    } else {
        REGISTRY
            .iter()
            .filter(|entry| saved_ids.contains(&entry.id))
            .collect()
    };
    Ok(selected)
}

pub(super) fn plan_harness_removals(
    selected: &[&HarnessEntry],
    context: &Context,
) -> Result<Vec<(PathBuf, String)>, CliError> {
    let mut changes = Vec::new();
    println!("Planned changes:");
    for entry in selected {
        let path = config_path(entry, context);
        match (entry.plan_remove)(entry, context)? {
            Some(output) => {
                println!(
                    "  {}: {} - remove memento integration",
                    entry.display,
                    path.display()
                );
                changes.push((path, output));
            }
            None => println!(
                "  {}: {} - nothing to remove",
                entry.display,
                path.display()
            ),
        }
        if entry.hook.is_some() {
            println!(
                "  {}: marketplace plugins are not removed; use the harness plugin manager if installed",
                entry.display
            );
        }
    }
    Ok(changes)
}

pub(super) fn collect_skill_removals(
    selected: &[&HarnessEntry],
    saved_ids: &[&str],
    skills_installed: bool,
    context: &Context,
) -> Vec<PathBuf> {
    let mut skill_dirs = Vec::new();
    if !skills_installed {
        return skill_dirs;
    }
    let mut processed = Vec::new();
    for entry in selected {
        if !saved_ids.contains(&entry.id) {
            continue;
        }
        let directory = skill_path(entry, context);
        if processed.contains(&directory) {
            continue;
        }
        processed.push(directory.clone());
        if let Some(reason) = skill_removal_blocker(&directory, selected, context) {
            println!("  {} - retain skills: {reason}", directory.display());
        } else {
            for (name, _) in crate::assets::SKILLS {
                let path = directory.join(name);
                if path.exists() {
                    println!("  {} - remove bundled skill", path.display());
                    skill_dirs.push(path);
                }
            }
        }
    }
    skill_dirs
}
