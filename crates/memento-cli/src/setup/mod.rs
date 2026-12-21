mod opencode_config;
mod options;
mod purge;
mod reapply;
mod registry;
mod remove;
mod remove_integrations;
mod remove_plan;
mod run;
mod run_plan;
mod run_select;
#[cfg(test)]
mod tests;

use opencode_config::*;
use options::*;
use purge::*;
use registry::*;
use remove_integrations::*;
use remove_plan::*;
use run_plan::*;
use run_select::*;

pub(crate) use reapply::{reapply_native_opencode, reapply_saved_setup};
pub(crate) use registry::{opencode_config_path, settings_for_harness};
pub use remove::remove;
pub use run::run;

use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Args, ValueEnum};
use dialoguer::{Confirm, Input, MultiSelect, Select};
use jsonc_parser::ParseOptions;
use jsonc_parser::cst::{CstInputValue, CstRootNode};
use serde_json::{Value, json};

use crate::cross_harness::{
    self, Harness, InstallArgs, InstallSkillsArgs, InstallSubagentMemory, SkillHarness,
};
use crate::{Cli, CliError, endpoint};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
#[value(rename_all = "kebab_case")]
pub(super) enum EmbeddingModel {
    Arctic,
    MementoEmbedS,
}

impl EmbeddingModel {
    pub(super) fn alias(self) -> &'static str {
        match self {
            Self::Arctic => "arctic",
            Self::MementoEmbedS => "memento-embed-s",
        }
    }

    pub(super) fn model_id(self) -> &'static str {
        match self {
            Self::Arctic => "Snowflake/snowflake-arctic-embed-s",
            Self::MementoEmbedS => "luckynee/memento-embed-s",
        }
    }
}

pub(super) fn embedding_model_from_setup(
    setup: &serde_json::Map<String, Value>,
) -> Result<EmbeddingModel, CliError> {
    match setup.get("embedding_model").and_then(Value::as_str) {
        None => Ok(EmbeddingModel::Arctic),
        Some("arctic") => Ok(EmbeddingModel::Arctic),
        Some("memento-embed-s") => Ok(EmbeddingModel::MementoEmbedS),
        Some(value) => Err(CliError::other(format!(
            "invalid saved embedding model: {value}"
        ))),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Scope {
    Project,
    User,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Toggle {
    On,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Compaction {
    Memento,
    Native,
}

#[derive(Debug, Args)]
pub struct SetupArgs {
    #[arg(
        long,
        value_delimiter = ',',
        help = "Comma-separated harness identifiers"
    )]
    harness: Vec<String>,
    #[arg(long, value_enum, help = "Installation scope")]
    scope: Option<Scope>,
    #[arg(long, help = "Project directory")]
    project: Option<PathBuf>,
    #[arg(
        long,
        value_delimiter = ',',
        help = "Comma-separated harness=on|off settings"
    )]
    subagent_memory: Vec<String>,
    #[arg(long, value_enum, help = "OpenCode resume compaction")]
    resume: Option<Toggle>,
    #[arg(long, value_enum, help = "OpenCode project memory primer")]
    primer: Option<Toggle>,
    #[arg(long, value_enum, help = "OpenCode compaction mode")]
    compaction: Option<Compaction>,
    #[arg(long, conflicts_with = "no_skills", help = "Install bundled skills")]
    skills: bool,
    #[arg(long, conflicts_with = "skills", help = "Skip skills installation")]
    no_skills: bool,
    #[arg(long, help = "Bundled skills source directory")]
    skills_source: Option<PathBuf>,
    #[arg(long, help = "OpenCode plugin directory")]
    opencode_plugin: Option<PathBuf>,
    #[arg(long, help = "Apply without prompting")]
    yes: bool,
    #[arg(long, help = "Start the managed daemon if it is unavailable")]
    start_daemon: bool,
    #[arg(long, value_enum, help = "Daemon mode")]
    daemon: Option<crate::daemon::DaemonMode>,
    #[arg(long, value_enum, help = "Native embedding model")]
    embedding_model: Option<EmbeddingModel>,
    #[arg(long, help = "Preview without writing")]
    dry_run: bool,
}

#[derive(Debug, Args)]
pub struct RemoveArgs {
    #[arg(
        long,
        value_delimiter = ',',
        help = "Comma-separated harness identifiers"
    )]
    harness: Vec<String>,
    #[arg(long, value_enum, help = "Installation scope")]
    scope: Option<Scope>,
    #[arg(long, help = "Project directory")]
    project: Option<PathBuf>,
    #[arg(long, help = "Apply without prompting")]
    yes: bool,
    #[arg(long, help = "Preview without writing")]
    dry_run: bool,
    #[arg(long, help = "Also destroy managed daemon data and embedded plugin")]
    purge: bool,
}
