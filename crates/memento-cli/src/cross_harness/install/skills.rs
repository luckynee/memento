use crate::CliError;
use crate::cross_harness::{InstallSkillsArgs, SkillHarness};
use std::path::{Path, PathBuf};
use std::{env, fs, io};
fn skill_owned(path: &Path) -> Result<bool, CliError> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| CliError::other(format!("cannot inspect {}: {error}", path.display())))?;
    if !metadata.file_type().is_dir() {
        return Ok(false);
    }
    if path.join(".memento-skill").is_file() {
        return Ok(true);
    }
    let file = path.join("SKILL.md");
    let text = match fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(CliError::other(format!(
                "cannot read {}: {error}",
                file.display()
            )));
        }
    };
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return Ok(false);
    }
    let mut metadata = false;
    for line in lines {
        if line.trim() == "---" {
            break;
        }
        if !line.starts_with(char::is_whitespace) {
            metadata = line.trim() == "metadata:";
        } else if metadata {
            let trimmed = line.trim();
            if let Some(value) = trimmed.strip_prefix("source:") {
                return Ok(value.trim().trim_matches(['\'', '"']) == "memento");
            }
        }
    }
    Ok(false)
}

fn copy_skill(source: &Path, target: &Path) -> Result<(), CliError> {
    fs::create_dir_all(target)
        .map_err(|error| CliError::other(format!("cannot create {}: {error}", target.display())))?;
    for entry in fs::read_dir(source)
        .map_err(|error| CliError::other(format!("cannot read {}: {error}", source.display())))?
    {
        let entry =
            entry.map_err(|error| CliError::other(format!("cannot read skill entry: {error}")))?;
        let kind = entry
            .file_type()
            .map_err(|error| CliError::other(format!("cannot inspect skill entry: {error}")))?;
        let destination = target.join(entry.file_name());
        if fs::symlink_metadata(&destination)
            .is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            return Err(CliError::other(format!(
                "refusing symlink in skill destination {}",
                destination.display()
            )));
        }
        if kind.is_dir() {
            copy_skill(&entry.path(), &destination)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &destination).map_err(|error| {
                CliError::other(format!("cannot copy {}: {error}", destination.display()))
            })?;
        } else {
            return Err(CliError::other(format!(
                "unsupported skill entry {}",
                entry.path().display()
            )));
        }
    }
    Ok(())
}

struct SkillSource {
    name: String,
    path: Option<PathBuf>,
    content: Option<&'static [u8]>,
}

pub(crate) fn install_skills(args: &InstallSkillsArgs, home: &Path) -> Result<(), CliError> {
    let source = args
        .source
        .clone()
        .or_else(|| env::var_os("MEMENTO_SKILLS_DIR").map(PathBuf::from));
    let base = if args.user {
        home.to_path_buf()
    } else {
        args.project.clone().unwrap_or(
            env::current_dir().map_err(|error| {
                CliError::other(format!("cannot get current directory: {error}"))
            })?,
        )
    };
    let targets: &[&str] = match (args.harness, args.user) {
        (SkillHarness::Opencode, false) => &[".opencode/skills"],
        (SkillHarness::Opencode, true) => &[".config/opencode/skills"],
        (SkillHarness::ClaudeCode, false) => &[".claude/skills"],
        (SkillHarness::ClaudeCode, true) => &[".claude/skills"],
        (SkillHarness::Codex, false) => &[".agents/skills"],
        (SkillHarness::Codex, true) => &[".agents/skills"],
        (SkillHarness::Agy, false) => &[".agents/skills"],
        (SkillHarness::Agy, true) => &[".gemini/config/skills"],
        (SkillHarness::All, false) => &[".opencode/skills", ".claude/skills", ".agents/skills"],
        (SkillHarness::All, true) => &[
            ".config/opencode/skills",
            ".claude/skills",
            ".agents/skills",
            ".gemini/config/skills",
        ],
    };
    let mut entries = Vec::new();
    if let Some(source) = &source {
        let directory = fs::read_dir(source).map_err(|error| {
            CliError::other(format!(
                "cannot read skills source {}: {error}",
                source.display()
            ))
        })?;
        for entry in directory {
            let entry = entry.map_err(|error| {
                CliError::other(format!("cannot read skills source entry: {error}"))
            })?;
            let file_type = entry
                .file_type()
                .map_err(|error| CliError::other(format!("cannot inspect skill: {error}")))?;
            if file_type.is_dir() {
                entries.push(SkillSource {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    path: Some(entry.path()),
                    content: None,
                });
            }
        }
    } else {
        entries.extend(
            crate::assets::SKILLS
                .iter()
                .map(|(name, content)| SkillSource {
                    name: (*name).to_string(),
                    path: None,
                    content: Some(*content),
                }),
        );
    }
    for entry in entries {
        let name = entry.name;
        for target in targets {
            let destination = base.join(target).join(&name);
            match fs::symlink_metadata(&destination) {
                Ok(_) if !skill_owned(&destination)? => {
                    eprintln!("warning: skipping foreign skill {}", destination.display());
                    continue;
                }
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(CliError::other(format!(
                        "cannot inspect {}: {error}",
                        destination.display()
                    )));
                }
            }
            if !args.dry_run {
                if let Some(source) = &entry.path {
                    copy_skill(source, &destination)?;
                } else if let Some(content) = entry.content {
                    fs::create_dir_all(&destination).map_err(|error| {
                        CliError::other(format!("cannot create {}: {error}", destination.display()))
                    })?;
                    fs::write(destination.join("SKILL.md"), content).map_err(|error| {
                        CliError::other(format!("cannot write skill {name}: {error}"))
                    })?;
                }
                let marker = destination.join(".memento-skill");
                if fs::symlink_metadata(&marker)
                    .is_ok_and(|metadata| metadata.file_type().is_symlink())
                {
                    return Err(CliError::other(format!(
                        "refusing symlink {}",
                        marker.display()
                    )));
                }
                fs::write(marker, b"memento\n").map_err(|error| {
                    CliError::other(format!(
                        "cannot mark skill {}: {error}",
                        destination.display()
                    ))
                })?;
            }
            println!(
                "{} {}",
                if args.dry_run { "would write" } else { "wrote" },
                destination.display()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
