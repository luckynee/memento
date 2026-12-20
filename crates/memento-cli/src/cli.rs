use std::path::PathBuf;

use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};
use memento_core::key::KEY_USAGE;
use memento_core::protocol::{DEFAULT_SEARCH_LIMIT, Kind, Retention, Scope};

#[derive(Debug, Parser)]
#[command(
    name = "memento",
    version,
    about = "Client for the mementod memory daemon"
)]
pub(crate) struct Cli {
    #[arg(
        long,
        env = "MEMENTO_URL",
        default_value = "http://127.0.0.1:7377",
        global = true,
        help = "Daemon base URL"
    )]
    pub(crate) url: String,
    #[arg(
        long,
        env = "MEMENTO_TOKEN",
        global = true,
        hide_env_values = true,
        help = "Daemon bearer token"
    )]
    pub(crate) token: Option<String>,
    #[arg(long, global = true, help = "Print raw JSON response")]
    pub(crate) json: bool,
    #[arg(
        long,
        default_value_t = 30,
        global = true,
        help = "Request timeout in seconds"
    )]
    pub(crate) timeout_secs: u64,
    #[command(subcommand)]
    pub(crate) command: Command,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    #[command(about = "Set up harnesses interactively")]
    Setup(crate::setup::SetupArgs),
    #[command(about = "Remove harness integrations")]
    Remove(crate::setup::RemoveArgs),
    #[command(about = "Check daemon health")]
    Health,
    #[command(about = "Show memory counts by kind")]
    Stats(StatsArgs),
    #[command(about = "Manage sessions and lineage")]
    Sessions {
        #[command(subcommand)]
        command: SessionsCommand,
    },
    #[command(about = "Search stored memories")]
    Search(SearchArgs),
    #[command(about = "Show a session digest")]
    Digest(DigestArgs),
    #[command(about = "Store an explicit memory note")]
    Note(NoteArgs),
    #[command(about = "Delete matching memories")]
    Forget(ForgetArgs),
    #[command(about = "Release memories for deleted harness sessions")]
    Gc(crate::cross_harness::GcArgs),
    #[command(about = "Ingest transcript items")]
    Ingest(IngestArgs),
    #[command(about = "Print the canonical project key")]
    ProjectKey {
        #[arg(help = "Project directory")]
        dir: Option<PathBuf>,
    },
    #[command(about = "Import a harness transcript")]
    Import(crate::cross_harness::ImportArgs),
    #[command(hide = true, about = "Import a pending hook transcript")]
    HookImport(crate::cross_harness::ImportArgs),
    #[command(about = "Prepare a cross-harness continuation")]
    Continue(crate::cross_harness::ContinueArgs),
    #[command(about = "Handle a harness lifecycle event")]
    Hook(crate::cross_harness::HookArgs),
    #[command(about = "Install harness lifecycle hooks")]
    InstallHooks(crate::cross_harness::InstallArgs),
    #[command(about = "Install memento skills for harnesses")]
    InstallSkills(crate::cross_harness::InstallSkillsArgs),
    #[command(about = "Manage the bundled daemon")]
    Daemon(crate::daemon::DaemonArgs),
    #[command(hide = true, about = "Reapply saved setup choices")]
    ReapplySetup,
    #[command(about = "Update memento and refresh saved components")]
    Update(crate::update::UpdateArgs),
    #[command(about = "Check installation and daemon status")]
    Doctor(crate::doctor::DoctorArgs),
    #[command(hide = true, about = "Write installation receipt fields")]
    WriteReceipt(crate::doctor::WriteReceiptArgs),
}

#[derive(Debug, Args)]
pub(crate) struct StatsArgs {
    #[arg(long, help = "Harness identifier")]
    pub(crate) harness: Option<String>,
    #[arg(
        long,
        help = "Project directory or identifier (default: current project)"
    )]
    pub(crate) project: Option<String>,
    #[arg(long, help = "Filter by session")]
    pub(crate) session: Option<String>,
}

#[derive(Debug, Subcommand)]
pub(crate) enum SessionsCommand {
    #[command(about = "List registered sessions")]
    List {
        #[arg(long, help = "Harness identifier")]
        harness: String,
        #[arg(long, help = "Filter by project directory or identifier")]
        project: Option<String>,
    },
    #[command(about = "Link a child session to a parent")]
    Link {
        #[arg(long, help = "Harness identifier")]
        harness: String,
        #[arg(long, help = "Project directory or identifier")]
        project: String,
        #[arg(long, help = "Child session identifier")]
        child: String,
        #[arg(long, help = "Parent session identifier")]
        parent: String,
        #[arg(long, help = "Parent harness identifier")]
        parent_harness: Option<String>,
        #[arg(long, help = "Fork cutoff timestamp (RFC 3339)")]
        parent_cutoff: Option<chrono::DateTime<chrono::Utc>>,
        #[arg(long, help = "Child session title")]
        title: Option<String>,
        #[arg(long, value_enum, help = "Child session retention mode")]
        retention: Option<RetentionArg>,
    },
    #[command(about = "Set session retention")]
    Keep {
        #[arg(long, help = "Harness identifier")]
        harness: String,
        #[arg(long, help = "Session identifier")]
        session: String,
        #[arg(
            long,
            help = "Project directory or identifier (default: current project)"
        )]
        project: Option<String>,
        #[arg(long, help = "Restore continuation retention")]
        off: bool,
    },
    #[command(about = "Show session ancestors")]
    Lineage {
        #[arg(long, help = "Harness identifier")]
        harness: String,
        #[arg(long, help = "Session identifier")]
        session: String,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum RetentionArg {
    Continuation,
    Keep,
}

impl From<RetentionArg> for Retention {
    fn from(value: RetentionArg) -> Self {
        match value {
            RetentionArg::Continuation => Self::Continuation,
            RetentionArg::Keep => Self::Keep,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum ScopeArg {
    Session,
    Lineage,
    Project,
    Global,
}

impl From<ScopeArg> for Scope {
    fn from(value: ScopeArg) -> Self {
        match value {
            ScopeArg::Session => Self::Session,
            ScopeArg::Lineage => Self::Lineage,
            ScopeArg::Project => Self::Project,
            ScopeArg::Global => Self::Global,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
#[value(rename_all = "snake_case")]
pub(crate) enum KindArg {
    UserRequest,
    AssistantNote,
    Reasoning,
    Decision,
    Constraint,
    Task,
    FileChange,
    Command,
    FileRef,
}

impl From<KindArg> for Kind {
    fn from(value: KindArg) -> Self {
        match value {
            KindArg::UserRequest => Self::UserRequest,
            KindArg::AssistantNote => Self::AssistantNote,
            KindArg::Reasoning => Self::Reasoning,
            KindArg::Decision => Self::Decision,
            KindArg::Constraint => Self::Constraint,
            KindArg::Task => Self::Task,
            KindArg::FileChange => Self::FileChange,
            KindArg::Command => Self::Command,
            KindArg::FileRef => Self::FileRef,
        }
    }
}

#[derive(Debug, Args)]
pub(crate) struct SearchArgs {
    #[arg(help = "Search query")]
    pub(crate) query: String,
    #[arg(long, help = "Harness identifier")]
    pub(crate) harness: Option<String>,
    #[arg(
        long,
        help = "Project directory or identifier (default: current project)"
    )]
    pub(crate) project: Option<String>,
    #[arg(long, help = "Session identifier")]
    pub(crate) session: Option<String>,
    #[arg(
        long,
        value_enum,
        help = "Search scope (default: project, or lineage with --session)"
    )]
    pub(crate) scope: Option<ScopeArg>,
    #[arg(long, default_value_t = DEFAULT_SEARCH_LIMIT, help = "Maximum number of results")]
    pub(crate) k: usize,
    #[arg(long, value_enum, help = "Filter by memory kind")]
    pub(crate) kind: Vec<KindArg>,
    #[arg(long, conflicts_with = "json", help = "Print framed reference data")]
    pub(crate) framed: bool,
}

#[derive(Debug, Args)]
pub(crate) struct DigestArgs {
    #[arg(long, requires = "session", help = "Harness identifier")]
    pub(crate) harness: Option<String>,
    #[arg(
        long,
        help = "Project directory or identifier (default: current project)"
    )]
    pub(crate) project: Option<String>,
    #[arg(long, requires = "harness", help = "Session identifier")]
    pub(crate) session: Option<String>,
    #[arg(long, help = "Digest character budget")]
    pub(crate) budget: Option<usize>,
    #[arg(long, value_parser = ["default", "subagent"], help = "Digest profile")]
    pub(crate) profile: Option<String>,
    #[arg(long, conflicts_with_all = ["json", "continuation"], help = "Print framed reference data")]
    pub(crate) framed: bool,
    #[arg(long, requires_all = ["harness", "session"], conflicts_with_all = ["json", "framed"], help = "Print framed parent continuation")]
    pub(crate) continuation: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum NoteKind {
    Decision,
    Constraint,
    Task,
    Note,
}

#[derive(Debug, Args)]
pub(crate) struct NoteArgs {
    #[arg(long, value_enum, help = "Memory kind")]
    pub(crate) kind: NoteKind,
    #[arg(long, help = "Harness identifier")]
    pub(crate) harness: String,
    #[arg(long, help = "Session identifier (default: <harness>-notes)")]
    pub(crate) session: Option<String>,
    #[arg(
        long,
        help = "Project directory or identifier (default: current project)"
    )]
    pub(crate) project: Option<String>,
    #[arg(long, help = KEY_USAGE)]
    pub(crate) key: Option<String>,
    #[arg(help = "Note text")]
    pub(crate) text: String,
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("target").required(true).args(["session", "lineage", "whole_project"])))]
pub(crate) struct ForgetArgs {
    #[arg(long, help = "Harness identifier")]
    pub(crate) harness: String,
    #[arg(long, help = "Project directory or identifier")]
    pub(crate) project: Option<String>,
    #[arg(long, help = "Forget one session")]
    pub(crate) session: Option<String>,
    #[arg(long, help = "Forget a session and its descendants")]
    pub(crate) lineage: Option<String>,
    #[arg(
        long,
        requires = "project",
        help = "Forget all memories in the project"
    )]
    pub(crate) whole_project: bool,
    #[arg(long, help = "Skip confirmation")]
    pub(crate) yes: bool,
    #[arg(long, help = "Report what would be forgotten without deleting")]
    pub(crate) dry_run: bool,
}

#[derive(Debug, Args)]
pub(crate) struct IngestArgs {
    #[arg(long, help = "Ingest JSON file, or - for stdin")]
    pub(crate) file: PathBuf,
}
