use super::*;

pub(super) fn remove_opencode(
    entry: &HarnessEntry,
    context: &Context,
) -> Result<Option<String>, CliError> {
    let path = config_path(entry, context);
    let original = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(CliError::other(format!(
                "cannot read {}: {error}",
                path.display()
            )));
        }
    };
    let root = CstRootNode::parse(&original, &ParseOptions::default())
        .map_err(|error| CliError::other(format!("cannot parse {}: {error}", path.display())))?;
    let object = root
        .object_value()
        .ok_or_else(|| CliError::other(format!("{} must be an object", path.display())))?;
    let Some(property) = object.get("plugins") else {
        return Ok(None);
    };
    let plugins = property
        .value()
        .and_then(|value| value.as_array())
        .ok_or_else(|| {
            CliError::other(format!("plugins in {} must be an array", path.display()))
        })?;
    let mut changed = false;
    for value in plugins.elements() {
        let matched = value
            .to_serde_value()
            .and_then(|value| {
                value
                    .get("package")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .is_some_and(|package| {
                let package = package.trim_end_matches('/');
                package.ends_with("/memento/opencode-plugin")
                    || package.ends_with("/adapters/opencode")
                    || context.plugin.as_ref().is_some_and(|plugin| {
                        plugin
                            .to_str()
                            .is_some_and(|expected| package == expected.trim_end_matches('/'))
                    })
            });
        if matched {
            value.remove();
            changed = true;
        }
    }
    Ok(changed.then(|| root.to_string()))
}

pub(super) fn remove_hook(
    entry: &HarnessEntry,
    context: &Context,
) -> Result<Option<String>, CliError> {
    let path = config_path(entry, context);
    let original = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(CliError::other(format!(
                "cannot read {}: {error}",
                path.display()
            )));
        }
    };
    let mut value: Value = serde_json::from_slice(&original)
        .map_err(|error| CliError::other(format!("cannot parse {}: {error}", path.display())))?;
    let root = value
        .as_object_mut()
        .ok_or_else(|| CliError::other(format!("{} must be an object", path.display())))?;
    let harness = entry
        .hook
        .ok_or_else(|| CliError::other("hook registry entry has no harness"))?;
    let is_agy = matches!(harness, Harness::Agy);
    let key = if is_agy { "memento" } else { "hooks" };
    let Some(hooks_value) = root.get_mut(key) else {
        return Ok(None);
    };
    let hooks = hooks_value
        .as_object_mut()
        .ok_or_else(|| CliError::other(format!("{key} in {} must be an object", path.display())))?;
    let mut changed = false;
    hooks.retain(|_, groups| {
        let Some(groups) = groups.as_array_mut() else {
            return true;
        };
        let before = groups.len();
        if is_agy {
            groups.retain(|handler| {
                !handler
                    .get("command")
                    .and_then(Value::as_str)
                    .is_some_and(|command| cross_harness::memento_hook_command(command, harness))
            });
        } else {
            groups.retain_mut(|group| {
                let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                    return true;
                };
                let before = handlers.len();
                handlers.retain(|handler| {
                    !handler
                        .get("command")
                        .and_then(Value::as_str)
                        .is_some_and(|command| {
                            cross_harness::memento_hook_command(command, harness)
                        })
                });
                changed |= before != handlers.len();
                before == handlers.len() || !handlers.is_empty()
            });
        }
        changed |= before != groups.len();
        before == groups.len() || !groups.is_empty()
    });
    if changed && hooks.is_empty() {
        root.remove(key);
    }
    if !changed {
        return Ok(None);
    }
    serde_json::to_string_pretty(&value)
        .map(Some)
        .map_err(|error| CliError::other(format!("cannot serialize {}: {error}", path.display())))
}

pub(super) fn saved_scope_matches(
    setup: &serde_json::Map<String, Value>,
    context: &Context,
) -> bool {
    match (setup.get("scope").and_then(Value::as_str), context.scope) {
        (Some("user"), Scope::User) => true,
        (Some("project"), Scope::Project) => setup
            .get("project")
            .and_then(Value::as_str)
            .is_some_and(|project| {
                let saved = Path::new(project);
                match (saved.canonicalize(), context.project.canonicalize()) {
                    (Ok(saved), Ok(current)) => saved == current,
                    _ => saved == context.project,
                }
            }),
        _ => false,
    }
}

pub(super) fn update_removed_receipt(
    receipt: &mut serde_json::Map<String, Value>,
    selected: &[&HarnessEntry],
    context: &Context,
) -> bool {
    let Some(setup) = receipt.get_mut("setup").and_then(Value::as_object_mut) else {
        return false;
    };
    if !saved_scope_matches(setup, context) {
        return false;
    }
    let Some(harnesses) = setup.get_mut("harnesses").and_then(Value::as_array_mut) else {
        return false;
    };
    let before = harnesses.len();
    harnesses.retain(|value| {
        !selected
            .iter()
            .any(|entry| value.as_str() == Some(entry.id))
    });
    if before == harnesses.len() {
        return false;
    }
    let empty = harnesses.is_empty();
    if let Some(modes) = setup
        .get_mut("subagent_memory")
        .and_then(Value::as_object_mut)
    {
        for entry in selected {
            modes.remove(entry.id);
        }
    }
    if selected.iter().any(|entry| entry.id == "opencode") {
        for key in [
            "opencode_plugin",
            "opencode_resume",
            "opencode_primer",
            "opencode_compaction",
        ] {
            setup.remove(key);
        }
    }
    if empty {
        receipt.remove("setup");
    }
    true
}
