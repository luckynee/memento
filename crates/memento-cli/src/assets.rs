use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::CliError;

pub(super) const OPENCODE_BUNDLE_AVAILABLE: bool = cfg!(memento_opencode_bundle);
pub(super) static OPENCODE_BUNDLE: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/opencode-index.js"));
pub(super) static OPENCODE_TUI: &[u8] = include_bytes!("../../../adapters/opencode/src/tui.ts");

pub(super) const SKILLS: &[(&str, &[u8])] = &[
    (
        "memento-cleanup",
        include_bytes!("../../../skills/memento-cleanup/SKILL.md"),
    ),
    (
        "memento-connect-harness",
        include_bytes!("../../../skills/memento-connect-harness/SKILL.md"),
    ),
    (
        "memento-handoff",
        include_bytes!("../../../skills/memento-handoff/SKILL.md"),
    ),
    (
        "memento-recall",
        include_bytes!("../../../skills/memento-recall/SKILL.md"),
    ),
];

pub(super) fn data_dir() -> Result<PathBuf, CliError> {
    if let Some(root) = env::var_os("XDG_DATA_HOME") {
        return Ok(PathBuf::from(root).join("memento"));
    }
    let home = env::var_os("HOME").ok_or_else(|| CliError::other("HOME is not set"))?;
    Ok(PathBuf::from(home).join(".local/share/memento"))
}

pub(super) fn write_opencode_plugin(data_dir: &Path) -> Result<PathBuf, CliError> {
    let directory = data_dir.join("opencode-plugin");
    fs::create_dir_all(&directory).map_err(|error| {
        CliError::other(format!("cannot create {}: {error}", directory.display()))
    })?;
    let package = serde_json::json!({
        "name": "@memento-pool/opencode",
        "version": env!("CARGO_PKG_VERSION"),
        "private": true,
        "type": "module",
        "exports": { ".": "./index.js", "./tui": "./tui.ts" }
    });
    let package_bytes = serde_json::to_vec_pretty(&package)
        .map_err(|error| CliError::other(format!("cannot serialize plugin package: {error}")))?;
    for (name, content) in [
        ("package.json", package_bytes.as_slice()),
        ("index.js", OPENCODE_BUNDLE),
        ("tui.ts", OPENCODE_TUI),
    ] {
        let path = directory.join(name);
        fs::write(&path, content).map_err(|error| {
            CliError::other(format!("cannot write {}: {error}", path.display()))
        })?;
    }
    Ok(directory)
}

pub(super) fn migration_image(image_override: Option<&str>) -> &str {
    image_override
        .filter(|image| !image.trim().is_empty())
        .unwrap_or("ghcr.io/luckynee/mementod:0.5.0")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_skills_include_all_four() {
        assert_eq!(SKILLS.len(), 4);
        assert!(SKILLS.iter().all(|(_, content)| !content.is_empty()));
    }

    #[test]
    fn migration_image_defaults_to_released_legacy_image() {
        assert_eq!(migration_image(None), "ghcr.io/luckynee/mementod:0.5.0");
        assert_eq!(
            migration_image(Some("example/legacy-mementod:test")),
            "example/legacy-mementod:test"
        );
    }

    #[test]
    fn plugin_writer_creates_package_bundle_and_tui() {
        let directory = tempfile::tempdir().unwrap();
        let plugin = write_opencode_plugin(directory.path()).unwrap();
        let package: serde_json::Value =
            serde_json::from_slice(&fs::read(plugin.join("package.json")).unwrap()).unwrap();
        assert_eq!(package["name"], "@memento-pool/opencode");
        assert_eq!(package["exports"]["."], "./index.js");
        assert_eq!(package["exports"]["./tui"], "./tui.ts");
        assert_eq!(fs::read(plugin.join("index.js")).unwrap(), OPENCODE_BUNDLE);
        assert_eq!(fs::read(plugin.join("tui.ts")).unwrap(), OPENCODE_TUI);
    }
}
