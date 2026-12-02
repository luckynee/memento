use super::*;

pub(super) fn parse_memory(values: &[String]) -> Result<HashMap<String, bool>, CliError> {
    let mut result = HashMap::new();
    for value in values {
        let (id, mode) = value
            .split_once('=')
            .ok_or_else(|| CliError::other("subagent memory must use HARNESS=on|off"))?;
        let entry = REGISTRY
            .iter()
            .find(|entry| entry.id == id)
            .ok_or_else(|| CliError::other(format!("unknown harness: {id}")))?;
        if entry.subagent_default.is_none() {
            return Err(CliError::other(format!(
                "subagent memory is not supported for {id}"
            )));
        }
        let enabled = match mode {
            "on" => true,
            "off" => false,
            _ => {
                return Err(CliError::other(format!(
                    "invalid subagent memory for {id}: {mode}"
                )));
            }
        };
        if result.insert(id.to_string(), enabled).is_some() {
            return Err(CliError::other(format!(
                "duplicate subagent memory for {id}"
            )));
        }
    }
    Ok(result)
}

pub(super) fn checkout_resource(executable: &Path, relative: &str) -> Option<PathBuf> {
    executable
        .ancestors()
        .map(|ancestor| ancestor.join(relative))
        .find(|path| path.is_dir())
}

pub(super) fn input_path(prompt: &str) -> Result<Option<PathBuf>, CliError> {
    let value: String = Input::new()
        .with_prompt(prompt)
        .allow_empty(true)
        .interact_text()
        .map_err(prompt_error)?;
    Ok((!value.trim().is_empty()).then(|| PathBuf::from(value.trim())))
}

pub(super) fn resolve_path(
    explicit: &Option<PathBuf>,
    variable: &str,
    executable: &Path,
    relative: &str,
    interactive: bool,
    prompt: &str,
) -> Result<Option<PathBuf>, CliError> {
    let path = explicit
        .clone()
        .or_else(|| env::var_os(variable).map(PathBuf::from))
        .or_else(|| checkout_resource(executable, relative));
    let path = if path.is_none() && interactive {
        input_path(prompt)?
    } else {
        path
    };
    match path {
        Some(path) if !path.is_dir() => Err(CliError::other(format!(
            "directory does not exist: {}",
            path.display()
        ))),
        Some(path) => path.canonicalize().map(Some).map_err(|error| {
            CliError::other(format!("cannot resolve {}: {error}", path.display()))
        }),
        None => Ok(None),
    }
}

pub(super) fn default_daemon_mode(
    no_previous_setup: bool,
    previous_mode: crate::daemon::DaemonMode,
) -> crate::daemon::DaemonMode {
    if no_previous_setup {
        crate::daemon::DaemonMode::Native
    } else {
        previous_mode
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum LegacyDockerGate {
    NotLegacy,
    Rejected,
    OfferMigration,
}

pub(super) fn legacy_docker_gate(
    explicit: Option<crate::daemon::DaemonMode>,
    previous_mode: crate::daemon::DaemonMode,
) -> LegacyDockerGate {
    match (explicit, previous_mode) {
        (Some(crate::daemon::DaemonMode::Docker), _) => LegacyDockerGate::Rejected,
        (None, crate::daemon::DaemonMode::Docker) => LegacyDockerGate::OfferMigration,
        _ => LegacyDockerGate::NotLegacy,
    }
}

pub(super) fn docker_mode_removed_error() -> CliError {
    CliError::other(
        "Docker daemon mode was removed; choose --daemon native or --daemon external. Legacy Qdrant memories move with: memento daemon migrate",
    )
}
