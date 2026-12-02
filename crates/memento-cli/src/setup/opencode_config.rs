use super::*;

pub(super) fn opencode_merge(
    path: &Path,
    context: &Context,
    memory: bool,
) -> Result<String, CliError> {
    let original = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => "{}".into(),
        Err(error) => {
            return Err(CliError::other(format!(
                "cannot read {}: {error}",
                path.display()
            )));
        }
    };
    let root = CstRootNode::parse(&original, &ParseOptions::default()).map_err(|error| {
        let snippet = plugin_entry(context, memory)
            .and_then(|entry| {
                serde_json::to_string_pretty(&entry).map_err(|error| {
                    CliError::other(format!("cannot serialize plugin entry: {error}"))
                })
            })
            .unwrap_or_else(|error| error.message);
        CliError::other(format!(
            "cannot parse OpenCode config {}: {error}\nAdd this entry to the plugins array after fixing the config:\n{snippet}",
            path.display()
        ))
    })?;
    let object = root.object_value().ok_or_else(|| {
        CliError::other(format!(
            "OpenCode config {} must be an object",
            path.display()
        ))
    })?;
    let plugins = object.array_value_or_create("plugins").ok_or_else(|| {
        CliError::other(format!(
            "OpenCode plugins in {} must be an array",
            path.display()
        ))
    })?;
    let new_entry = plugin_entry(context, memory)?;
    let planned_package = new_entry["package"]
        .as_str()
        .ok_or_else(|| CliError::other("plugin package is missing"))?;
    let executable = if context.daemon_mode == crate::daemon::DaemonMode::Native {
        new_entry["options"]["mementoBin"]
            .as_str()
            .ok_or_else(|| CliError::other("memento executable is missing"))?
    } else {
        ""
    };
    if let Some(existing) = plugins.elements().into_iter().find_map(|entry| {
        let object = entry.as_object()?;
        let value = object.to_serde_value()?;
        let matched = value
            .get("package")
            .and_then(Value::as_str)
            .is_some_and(|package| {
                let package = package.trim_end_matches('/');
                package.ends_with("/adapters/opencode")
                    || package == planned_package.trim_end_matches('/')
                    || package.ends_with("/memento/opencode-plugin")
            })
            || value
                .get("options")
                .and_then(|options| options.get("memento"))
                .and_then(Value::as_bool)
                == Some(true);
        matched.then_some(object)
    }) {
        let options = existing
            .object_value_or_create("options")
            .ok_or_else(|| CliError::other("memento plugin options must be an object"))?;
        for (object, name, value) in [
            (&existing, "package", planned_package),
            (&options, "url", context.url.as_str()),
            (
                &options,
                "subagentMemory",
                if memory { "digest" } else { "off" },
            ),
        ] {
            if let Some(property) = object.get(name) {
                property.set_value(value.into());
            } else {
                object.append(name, value.into());
            }
        }
        if context.daemon_mode == crate::daemon::DaemonMode::Native {
            if let Some(property) = options.get("autostart") {
                property.set_value(true.into());
            } else {
                options.append("autostart", true.into());
            }
            if let Some(property) = options.get("mementoBin") {
                property.set_value(executable.into());
            } else {
                options.append("mementoBin", executable.into());
            }
        } else {
            for name in ["autostart", "mementoBin"] {
                if let Some(property) = options.get(name) {
                    property.remove();
                }
            }
        }
        if let Some(resume) = context.resume {
            match resume {
                Toggle::On => {
                    let is_object = options
                        .to_serde_value()
                        .and_then(|value| value.get("resume").cloned())
                        .is_some_and(|value| value.is_object());
                    if !is_object {
                        if let Some(property) = options.get("resume") {
                            property.set_value(true.into());
                        } else {
                            options.append("resume", true.into());
                        }
                    }
                }
                Toggle::Off => {
                    if let Some(property) = options.get("resume") {
                        property.remove();
                    }
                }
            }
        }
        if let Some(primer) = context.primer {
            match primer {
                Toggle::On => {
                    let is_object = options
                        .to_serde_value()
                        .and_then(|value| value.get("projectPrimer").cloned())
                        .is_some_and(|value| value.is_object());
                    if !is_object {
                        if let Some(property) = options.get("projectPrimer") {
                            property.set_value(true.into());
                        } else {
                            options.append("projectPrimer", true.into());
                        }
                    }
                }
                Toggle::Off => {
                    if let Some(property) = options.get("projectPrimer") {
                        property.remove();
                    }
                }
            }
        }
        if let Some(compaction) = context.compaction {
            match compaction {
                Compaction::Memento => {
                    if let Some(property) = options.get("compaction") {
                        property.set_value("memento".into());
                    } else {
                        options.append("compaction", "memento".into());
                    }
                }
                Compaction::Native => {
                    if let Some(property) = options.get("compaction") {
                        property.remove();
                    }
                }
            }
        }
    } else {
        let subagent_memory = if memory { "digest" } else { "off" };
        let url = context.url.as_str();
        let mut options = vec![
            ("url".into(), url.into()),
            ("subagentMemory".into(), subagent_memory.into()),
        ];
        if context.daemon_mode == crate::daemon::DaemonMode::Native {
            options.push(("autostart".into(), true.into()));
            options.push(("mementoBin".into(), executable.into()));
        }
        if context.resume == Some(Toggle::On) {
            options.push(("resume".into(), true.into()));
        }
        if context.primer == Some(Toggle::On) {
            options.push(("projectPrimer".into(), true.into()));
        }
        if context.compaction == Some(Compaction::Memento) {
            options.push(("compaction".into(), "memento".into()));
        }
        plugins.append(CstInputValue::Object(vec![
            ("package".into(), planned_package.into()),
            ("options".into(), CstInputValue::Object(options)),
        ]));
    }
    Ok(root.to_string())
}

pub(super) fn plan_opencode(
    entry: &HarnessEntry,
    context: &Context,
    memory: bool,
) -> Result<Change, CliError> {
    let path = config_path(entry, context);
    opencode_merge(&path, context, memory)?;
    Ok(Change {
        path,
        description: "merge OpenCode plugin".into(),
    })
}

pub(super) fn apply_opencode(
    entry: &HarnessEntry,
    context: &Context,
    memory: bool,
) -> Result<(), CliError> {
    let path = config_path(entry, context);
    let output = opencode_merge(&path, context, memory)?;
    let parent = path
        .parent()
        .ok_or_else(|| CliError::other("OpenCode config has no parent"))?;
    fs::create_dir_all(parent)
        .map_err(|error| CliError::other(format!("cannot create {}: {error}", parent.display())))?;
    cross_harness::save_atomic(&path, output.as_bytes())?;
    Ok(())
}
