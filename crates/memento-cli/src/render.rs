use memento_core::key::key_annotation;
use memento_core::lineage::SessionKey;
use memento_core::protocol::{
    DigestResponse, ForgetResponse, Health, KeyedNote, Retention, SearchHit, SearchResponse,
    SessionRecord,
};
use memento_core::reference::{format_continuation, format_digest, format_search};
use serde::Deserialize;
use serde_json::Value;

use crate::cli::*;
use crate::daemon_client::*;

#[derive(Debug, Deserialize)]
pub(crate) struct StatsResponse {
    pub(crate) total: u64,
    pub(crate) by_kind: std::collections::BTreeMap<String, u64>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct IngestResponse {
    pub(crate) segments: usize,
    pub(crate) skipped: usize,
    pub(crate) duplicates: Option<usize>,
    #[serde(default)]
    pub(crate) keys: Vec<KeyedNote>,
}

impl IngestResponse {
    pub(crate) fn render(&self) -> String {
        let mut output = format!("segments: {}  skipped: {}", self.segments, self.skipped);
        if let Some(duplicates) = self.duplicates {
            output.push_str(&format!("  duplicates: {duplicates}"));
        }
        output
    }
}

pub(crate) fn render(command: &Command, body: &str) -> Result<String, CliError> {
    match command {
        Command::Health => render_health(body),
        Command::Sessions { command } => render_sessions(command, body),
        Command::Search(args) => render_search(args, body),
        Command::Digest(args) => render_digest(args, body),
        Command::Forget(args) => render_forget(args, body),
        Command::Ingest(_) => {
            let response: IngestResponse = parse_response(body)?;
            Ok(response.render())
        }
        Command::Stats(_) => render_stats(body),
        Command::Note(_)
        | Command::Setup(_)
        | Command::Remove(_)
        | Command::ProjectKey { .. }
        | Command::Gc(_)
        | Command::Import(_)
        | Command::HookImport(_)
        | Command::Continue(_)
        | Command::Hook(_)
        | Command::InstallHooks(_)
        | Command::InstallSkills(_)
        | Command::Daemon(_)
        | Command::ReapplySetup
        | Command::Update(_)
        | Command::Doctor(_)
        | Command::WriteReceipt(_) => Err(CliError::other("not a legacy response")),
    }
}

fn render_health(body: &str) -> Result<String, CliError> {
    let response: Health = parse_response(body)?;
    Ok(format!("ok: {}  qdrant: {}", response.ok, response.qdrant))
}

fn render_sessions(command: &SessionsCommand, body: &str) -> Result<String, CliError> {
    match command {
        SessionsCommand::Link { .. } => render_session_link(body),
        SessionsCommand::Keep { .. } => render_session_keep(body),
        SessionsCommand::List { .. } => render_session_list(body),
        SessionsCommand::Lineage { .. } => render_lineage(body),
    }
}

fn render_session_link(body: &str) -> Result<String, CliError> {
    let record: SessionRecord = parse_response(body)?;
    Ok(format!(
        "{}  {}  {}  parent: {}",
        record.harness,
        record.project,
        record.session,
        record.parent.as_deref().unwrap_or("-")
    ))
}

fn render_session_keep(body: &str) -> Result<String, CliError> {
    let record: SessionRecord = parse_response(body)?;
    Ok(format!(
        "{}  {}  {}  retention: {}",
        record.harness,
        record.project,
        record.session,
        if record.retention == Retention::Keep {
            "keep"
        } else {
            "continuation"
        }
    ))
}

fn render_session_list(body: &str) -> Result<String, CliError> {
    let response: Value = parse_response(body)?;
    let sessions: Vec<SessionRecord> = serde_json::from_value(
        response
            .get("sessions")
            .cloned()
            .ok_or_else(|| CliError::other("invalid daemon response: missing sessions"))?,
    )
    .map_err(|error| CliError::other(format!("invalid daemon response: {error}")))?;
    Ok(sessions
        .iter()
        .map(|record| {
            format!(
                "{}  {}  {}  parent: {}",
                record.harness,
                record.project,
                record.session,
                record.parent.as_deref().unwrap_or("-")
            )
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

fn render_lineage(body: &str) -> Result<String, CliError> {
    let response: Value = parse_response(body)?;
    let lineage: Vec<SessionKey> = serde_json::from_value(
        response
            .get("lineage")
            .cloned()
            .ok_or_else(|| CliError::other("invalid daemon response: missing lineage"))?,
    )
    .map_err(|error| CliError::other(format!("invalid daemon response: {error}")))?;
    Ok(lineage
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" -> "))
}

fn render_search(args: &SearchArgs, body: &str) -> Result<String, CliError> {
    let response: SearchResponse = parse_response(body)?;
    if args.framed {
        return Ok(format_search(&response));
    }
    Ok(response
        .hits
        .iter()
        .map(render_search_hit)
        .collect::<Vec<_>>()
        .join("\n"))
}

fn render_search_hit(hit: &SearchHit) -> String {
    let text: String = hit
        .text
        .chars()
        .map(|ch| if ch.is_whitespace() { ' ' } else { ch })
        .collect();
    let kind = serde_json::to_value(hit.kind).unwrap_or(Value::Null);
    let text = match hit.key.as_deref() {
        Some(key) => format!("{} {text}", key_annotation(key, hit.superseded)),
        None => text,
    };
    format!(
        "{:.3}  {}  {}  {}  {}  {}",
        hit.score,
        kind.as_str().unwrap_or("unknown"),
        if hit.harness.is_empty() {
            hit.session.clone()
        } else {
            format!("{}/{}", hit.harness, hit.session)
        },
        hit.ts,
        hit.path.as_deref().unwrap_or("-"),
        text
    )
}

fn render_digest(args: &DigestArgs, body: &str) -> Result<String, CliError> {
    let response: DigestResponse = parse_response(body)?;
    if args.framed {
        Ok(format_digest(&response.text))
    } else if args.continuation {
        let harness = args
            .harness
            .as_deref()
            .ok_or_else(|| CliError::other("missing digest harness"))?;
        let session = args
            .session
            .as_deref()
            .ok_or_else(|| CliError::other("missing digest session"))?;
        Ok(format_continuation(harness, session, &response.text))
    } else {
        Ok(response.text)
    }
}

fn render_forget(args: &ForgetArgs, body: &str) -> Result<String, CliError> {
    let response: ForgetResponse = parse_response(body)?;
    if args.dry_run {
        let mut lines = vec![format!("would delete: {}", response.would_delete)];
        lines.extend(response.sessions.iter().map(ToString::to_string));
        Ok(lines.join("\n"))
    } else {
        Ok(format!("deleted: {}", response.deleted))
    }
}

fn render_stats(body: &str) -> Result<String, CliError> {
    let response: StatsResponse = parse_response(body)?;
    let width = response
        .by_kind
        .keys()
        .map(|kind| kind.chars().count())
        .max()
        .unwrap_or(0);
    let mut lines = vec![format!("total  {}", response.total)];
    lines.extend(
        response
            .by_kind
            .iter()
            .map(|(kind, count)| format!("  {kind:<width$}  {count}")),
    );
    Ok(lines.join("\n"))
}
