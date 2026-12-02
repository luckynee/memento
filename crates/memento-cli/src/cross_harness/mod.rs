use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use clap::{Args, ValueEnum};
use memento_core::protocol::{ContinuationRecord, ContinuationRequest};
use reqwest::Method;
use reqwest::blocking::Client;
use serde::Serialize;

use crate::{Cli, CliError, endpoint, parse_response, response_error};

mod cursors;
mod import;
mod recall;
mod transcript;

use cursors::*;
use import::*;

pub(super) use cursors::save_atomic;

mod hooks;
mod install;

pub(super) use hooks::{memento_hook_command, memento_hook_words};
pub(super) use install::{install, install_skills};

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Harness {
    ClaudeCode,
    Codex,
    Agy,
}

impl Harness {
    fn name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::Agy => "agy",
        }
    }
}

#[derive(Debug, Args)]
pub struct ImportArgs {
    #[arg(value_enum, help = "Transcript harness")]
    harness: Harness,
    #[arg(long, help = "Transcript JSONL file")]
    transcript: PathBuf,
    #[arg(long, help = "Override the transcript session")]
    session: Option<String>,
    #[arg(long, help = "Override the project directory")]
    project: Option<PathBuf>,
    #[arg(long, help = "Re-import from the start")]
    full: bool,
    #[arg(long, hide = true, help = "Override the ingest harness identifier")]
    identity_harness: Option<String>,
    #[arg(skip)]
    expected_answer: Option<String>,
}

#[derive(Debug, Args)]
pub struct ContinueArgs {
    #[arg(long, help = "Parent harness and session, separated by /")]
    from: String,
    #[arg(long, help = "Project directory")]
    project: Option<PathBuf>,
    #[arg(long, help = "Target harness identifier")]
    to: Option<String>,
}

#[derive(Debug, Args)]
pub struct GcArgs {
    #[arg(long, help = "Project directory")]
    project: Option<PathBuf>,
    #[arg(long, help = "Report without changing sessions or cursors")]
    dry_run: bool,
    #[arg(long, help = "Suppress the garbage collection summary")]
    quiet: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum HookHarness {
    ClaudeCode,
    Codex,
    Agy,
    Generic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SubagentMemory {
    Off,
    Digest,
    Filtered,
}

impl SubagentMemory {
    fn resolve(configured: Self, override_value: Option<&str>) -> Result<Self, CliError> {
        match override_value {
            None => Ok(configured),
            Some("off") => Ok(Self::Off),
            Some("digest") => Ok(Self::Digest),
            Some("filtered") => Ok(Self::Filtered),
            Some(_) => Err(CliError::other("invalid MEMENTO_SUBAGENT_MEMORY")),
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum InstallSubagentMemory {
    Off,
    Digest,
    Filtered,
}

impl InstallSubagentMemory {
    fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Digest => "digest",
            Self::Filtered => "filtered",
        }
    }
}

#[derive(Debug, Args)]
pub struct HookArgs {
    #[arg(value_enum, help = "Hook harness")]
    kind: HookHarness,
    #[arg(
        long,
        required_if_eq("kind", "generic"),
        help = "Generic harness identifier"
    )]
    harness: Option<String>,
    #[arg(
        long,
        value_enum,
        default_value = "off",
        help = "Parent memory for subagents"
    )]
    subagent_memory: SubagentMemory,
}

#[derive(Debug, Args)]
pub struct InstallArgs {
    #[arg(value_enum, help = "Hook harness")]
    pub(super) harness: Harness,
    #[arg(long, conflicts_with = "user", help = "Project directory")]
    pub(super) project: Option<PathBuf>,
    #[arg(long, help = "Install in the user's home directory")]
    pub(super) user: bool,
    #[arg(long, help = "Print merged JSON without writing")]
    pub(super) dry_run: bool,
    #[arg(long, value_enum, help = "Install optional subagent parent memory")]
    pub(super) subagent_memory: Option<InstallSubagentMemory>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum SkillHarness {
    Opencode,
    ClaudeCode,
    Codex,
    Agy,
    All,
}

#[derive(Debug, Args)]
pub struct InstallSkillsArgs {
    #[arg(long, value_enum, default_value = "all", help = "Target harness")]
    pub(super) harness: SkillHarness,
    #[arg(long, conflicts_with = "user", help = "Project directory")]
    pub(super) project: Option<PathBuf>,
    #[arg(long, help = "Install in the user's home directory")]
    pub(super) user: bool,
    #[arg(long, help = "Source skills directory")]
    pub(super) source: Option<PathBuf>,
    #[arg(long, help = "Report without writing")]
    pub(super) dry_run: bool,
}

pub(super) fn project_key(dir: Option<&Path>) -> Result<String, CliError> {
    let dir = match dir {
        Some(dir) => dir.to_path_buf(),
        None => env::current_dir()
            .map_err(|error| CliError::other(format!("cannot get current directory: {error}")))?,
    };
    let canonical = dir.canonicalize().map_err(|error| {
        CliError::other(format!("cannot canonicalize {}: {error}", dir.display()))
    })?;
    let git = Command::new("git")
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .current_dir(&canonical)
        .output()
        .map_err(|error| {
            CliError::other(format!(
                "cannot run git in {}: {error}",
                canonical.display()
            ))
        })?;
    let key = if git.status.success() {
        let common = String::from_utf8(git.stdout)
            .map_err(|error| CliError::other(format!("git returned invalid UTF-8: {error}")))?;
        let common = Path::new(common.trim());
        common
            .parent()
            .ok_or_else(|| CliError::other("git common directory has no parent"))?
            .canonicalize()
            .map_err(|error| CliError::other(format!("cannot canonicalize git project: {error}")))?
    } else {
        canonical
    };
    key.into_os_string()
        .into_string()
        .map_err(|_| CliError::other("project path is not UTF-8"))
}

pub(super) fn project_argument_key(project: &Path) -> Result<String, CliError> {
    if project.is_dir() {
        project_key(Some(project))
    } else {
        project
            .to_str()
            .map(str::to_owned)
            .ok_or_else(|| CliError::other("project identifier is not UTF-8"))
    }
}

fn http<T: Serialize>(
    client: &Client,
    cli: &Cli,
    method: Method,
    path: &[&str],
    body: Option<&T>,
    query: &[(&str, &str)],
) -> Result<String, CliError> {
    let mut request = client
        .request(method, endpoint(&cli.url, path)?)
        .query(query);
    if let Some(token) = &cli.token {
        request = request.bearer_auth(token);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = crate::send_daemon_builder(client, cli, request)?;
    let status = response.status();
    let body = response
        .text()
        .map_err(|error| CliError::other(format!("cannot read daemon response: {error}")))?;
    if !status.is_success() {
        return Err(response_error(status, &body));
    }
    Ok(body)
}

fn client(cli: &Cli, hook: bool) -> Result<Client, CliError> {
    Client::builder()
        .timeout(Duration::from_secs(if hook {
            10
        } else {
            cli.timeout_secs
        }))
        .build()
        .map_err(|error| CliError::other(format!("cannot create HTTP client: {error}")))
}

pub fn run(cli: &Cli) -> Result<(), CliError> {
    match &cli.command {
        crate::Command::Gc(args) => gc(cli, args)?,
        crate::Command::ProjectKey { dir } => println!("{}", project_key(dir.as_deref())?),
        crate::Command::Import(args) => {
            let response = import(cli, args, &client(cli, false)?, &state_dir()?)?;
            println!("{}", response.render());
        }
        crate::Command::HookImport(args) => run_hook_import(cli, args)?,
        crate::Command::Continue(args) => run_continue(cli, args)?,
        crate::Command::Hook(args) => hooks::run_hook(cli, args),
        crate::Command::InstallHooks(args) => run_install_hooks(args)?,
        crate::Command::InstallSkills(args) => {
            let home = if args.user {
                home_dir()?
            } else {
                PathBuf::new()
            };
            install_skills(args, &home)?;
        }
        _ => return Err(CliError::other("not a cross-harness command")),
    }
    Ok(())
}

fn run_hook_import(cli: &Cli, args: &ImportArgs) -> Result<(), CliError> {
    let state = state_dir()?;
    let result = (|| {
        let expected = env::var("MEMENTO_EXPECTED_ASSISTANT_MESSAGE").ok();
        import_hook_transcript(
            cli,
            args,
            &client(cli, false)?,
            &state,
            expected.as_deref(),
            Duration::from_secs(20),
        )
    })();
    if let Some(marker) = env::var_os("MEMENTO_PENDING_MARKER") {
        let _ = fs::remove_file(marker);
    }
    result?;
    Ok(())
}

fn run_continue(cli: &Cli, args: &ContinueArgs) -> Result<(), CliError> {
    let (harness, session) = args
        .from
        .split_once('/')
        .filter(|(harness, session)| !harness.is_empty() && !session.is_empty())
        .ok_or_else(|| CliError::other("--from must be HARNESS/SESSION"))?;
    let request = ContinuationRequest {
        project: project_key(args.project.as_deref())?,
        parent_harness: harness.to_string(),
        parent_session: session.to_string(),
        target_harness: args.to.clone(),
    };
    match state_dir().and_then(|state| {
        wait_for_pending_marker(
            &pending_marker(&state, harness, session),
            Duration::from_secs(30),
        )
    }) {
        Ok(true) => {}
        Ok(false) => eprintln!("warning: timed out waiting for transcript import"),
        Err(error) => eprintln!(
            "warning: cannot wait for transcript import: {}",
            error.message
        ),
    }
    let record: ContinuationRecord = parse_response(&http(
        &client(cli, false)?,
        cli,
        Method::PUT,
        &["v1", "continuations"],
        Some(&request),
        &[],
    )?)?;
    println!(
        "continuation prepared: {harness}/{session}  expires: {}",
        record.created + chrono::Duration::hours(24)
    );
    Ok(())
}

fn run_install_hooks(args: &InstallArgs) -> Result<(), CliError> {
    let executable = env::current_exe()
        .map_err(|error| CliError::other(format!("cannot determine executable path: {error}")))?;
    let home = if args.user {
        home_dir()?
    } else {
        PathBuf::new()
    };
    if let Some(output) = install(args, &home, &executable)? {
        println!("{output}");
    }
    Ok(())
}
