use super::*;

pub(super) fn remove_directory(path: &Path) -> Result<(), CliError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => fs::remove_file(path),
        Ok(_) => fs::remove_dir_all(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => Err(error),
    }
    .map_err(|error| CliError::other(format!("cannot remove {}: {error}", path.display())))
}

pub(super) fn purge_allowed(
    managed: bool,
    terminal: bool,
    yes: bool,
    confirmation: Option<&str>,
) -> Result<(), CliError> {
    if !managed {
        return Err(CliError::other(
            "cannot purge a non-managed daemon or without saved setup",
        ));
    }
    if terminal {
        if confirmation != Some("purge") {
            return Err(CliError::other("purge not confirmed"));
        }
    } else if !yes {
        return Err(CliError::other(
            "non-interactive purge requires --yes --purge",
        ));
    }
    Ok(())
}

pub(super) fn skill_removal_blocker(
    directory: &Path,
    selected: &[&HarnessEntry],
    context: &Context,
) -> Option<String> {
    let resolved = directory.canonicalize().ok();
    for other in REGISTRY.iter().filter(|other| {
        if selected.iter().any(|selected| selected.id == other.id) {
            return false;
        }
        let other_directory = skill_path(other, context);
        other_directory == directory
            || resolved
                .as_ref()
                .is_some_and(|path| other_directory.canonicalize().ok().as_ref() == Some(path))
    }) {
        match (other.plan_remove)(other, context) {
            Ok(Some(_)) => return Some(format!("{} integration remains", other.display)),
            Err(error) => {
                return Some(format!(
                    "{} detection ambiguous: {}",
                    other.display, error.message
                ));
            }
            Ok(None) => {}
        }
    }
    None
}

pub(super) const PRUNE_DOCKER_TIP: &str =
    "To delete only the legacy Qdrant Docker backup, use memento daemon prune-docker.";

pub(super) fn purge_warning_lines(
    database: &Path,
    database_exists: bool,
    memory_count: Option<u64>,
    embedded_plugin: &Path,
) -> Vec<String> {
    let mut lines = Vec::new();
    if database_exists {
        lines.push(match memory_count {
            Some(count) => format!(
                "This permanently deletes {count} memories in the native database ({}).",
                database.display()
            ),
            None => format!(
                "This permanently deletes the native database ({}); its memory count could not be read.",
                database.display()
            ),
        });
    }
    lines.push(format!(
        "WARNING: purge will destroy {}, native database, state, and model cache:",
        embedded_plugin.display()
    ));
    lines
}
