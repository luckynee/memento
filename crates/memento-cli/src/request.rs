use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;

use memento_core::protocol::{
    ForgetRequest, ForgetScope, IngestRequest, Retention, Scope, SearchRequest,
};
use reqwest::blocking::{Client, Request, RequestBuilder};
use reqwest::{Method, Url};
use serde_json::json;

use crate::cli::*;
use crate::daemon_client::*;

pub(crate) fn endpoint(base: &str, segments: &[&str]) -> Result<Url, CliError> {
    let mut url =
        Url::parse(base).map_err(|error| CliError::other(format!("invalid URL: {error}")))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(CliError::other(
            "URL must be an HTTP(S) base URL without a query or fragment",
        ));
    }
    url.path_segments_mut()
        .map_err(|_| CliError::other("URL cannot be used as a base URL"))?
        .pop_if_empty()
        .extend(segments);
    Ok(url)
}

pub(crate) fn project_or_current(project: &Option<String>) -> Result<String, CliError> {
    match project {
        Some(project) => crate::cross_harness::project_argument_key(std::path::Path::new(project)),
        None => crate::cross_harness::project_key(None),
    }
}

pub(crate) fn search_scope(args: &SearchArgs) -> Scope {
    args.scope
        .map(Into::into)
        .unwrap_or(if args.session.is_some() {
            Scope::Lineage
        } else {
            Scope::Project
        })
}

pub(crate) fn validate_search(args: &SearchArgs) -> Result<(), CliError> {
    if matches!(search_scope(args), Scope::Session | Scope::Lineage) {
        if args.harness.as_deref().is_none_or(str::is_empty) {
            return Err(CliError::other(
                "--harness is required for session or lineage search",
            ));
        }
        if args.session.as_deref().is_none_or(str::is_empty) {
            return Err(CliError::other(
                "--session is required for session or lineage search",
            ));
        }
    }
    Ok(())
}

pub(crate) fn build_request(
    client: &Client,
    cli: &Cli,
    ingest: Option<&serde_json::Value>,
) -> Result<Request, CliError> {
    let (method, segments) = method_and_segments(&cli.command)?;
    let mut request = client.request(method, endpoint(&cli.url, &segments)?);
    if let Some(token) = &cli.token {
        request = request.bearer_auth(token);
    }
    request = apply_command_payload(request, &cli.command, ingest)?;
    request
        .build()
        .map_err(|error| CliError::other(format!("cannot build request: {error}")))
}

fn method_and_segments(command: &Command) -> Result<(Method, Vec<&str>), CliError> {
    let (method, segments): (Method, Vec<&str>) = match command {
        Command::Health => (Method::GET, vec!["health"]),
        Command::Stats(_) => (Method::GET, vec!["v1", "stats"]),
        Command::Sessions { command } => match command {
            SessionsCommand::List { .. } => (Method::GET, vec!["v1", "sessions"]),
            SessionsCommand::Link { .. } => (Method::PUT, vec!["v1", "sessions"]),
            SessionsCommand::Keep { .. } => (Method::PUT, vec!["v1", "sessions"]),
            SessionsCommand::Lineage { harness, session } => (
                Method::GET,
                vec!["v1", "sessions", harness, session, "lineage"],
            ),
        },
        Command::Search(_) => (Method::POST, vec!["v1", "search"]),
        Command::Digest(_) => (Method::GET, vec!["v1", "digest"]),
        Command::Forget(_) => (Method::POST, vec!["v1", "forget"]),
        Command::Ingest(_) => (Method::POST, vec!["v1", "ingest"]),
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
        | Command::WriteReceipt(_) => return Err(CliError::other("not a legacy request")),
    };
    Ok((method, segments))
}

fn apply_command_payload(
    request: RequestBuilder,
    command: &Command,
    ingest: Option<&serde_json::Value>,
) -> Result<RequestBuilder, CliError> {
    match command {
        Command::Health => Ok(request),
        Command::Stats(args) => apply_stats_query(request, args),
        Command::Sessions { command } => apply_sessions_request(request, command),
        Command::Search(args) => apply_search_request(request, args),
        Command::Digest(args) => apply_digest_query(request, args),
        Command::Forget(args) => apply_forget_request(request, args),
        Command::Ingest(_) => apply_ingest_body(request, ingest),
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
        | Command::WriteReceipt(_) => Err(CliError::other("not a legacy request")),
    }
}

fn apply_stats_query(
    request: RequestBuilder,
    args: &StatsArgs,
) -> Result<RequestBuilder, CliError> {
    let project = project_or_current(&args.project)?;
    let mut query = Vec::new();
    if let Some(harness) = &args.harness {
        query.push(("harness", harness.as_str()));
    }
    query.push(("project", project.as_str()));
    if let Some(session) = &args.session {
        query.push(("session", session));
    }
    Ok(request.query(&query))
}

fn apply_sessions_request(
    request: RequestBuilder,
    command: &SessionsCommand,
) -> Result<RequestBuilder, CliError> {
    match command {
        SessionsCommand::Lineage { .. } => Ok(request),
        SessionsCommand::List { harness, project } => {
            apply_session_list_query(request, harness, project.as_deref())
        }
        SessionsCommand::Link {
            harness,
            project,
            child,
            parent,
            parent_harness,
            parent_cutoff,
            title,
            retention,
        } => {
            let project =
                crate::cross_harness::project_argument_key(std::path::Path::new(project))?;
            let mut body =
                json!({"harness": harness, "project": project, "session": child, "parent": parent});
            if let Some(parent_harness) = parent_harness {
                body["parent_harness"] = json!(parent_harness);
            }
            if let Some(parent_cutoff) = parent_cutoff {
                body["parent_cutoff"] = json!(parent_cutoff);
            }
            if let Some(title) = title {
                body["title"] = json!(title);
            }
            if let Some(retention) = retention {
                body["retention"] = json!(Retention::from(*retention));
            }
            Ok(request.json(&body))
        }
        SessionsCommand::Keep {
            harness,
            session,
            project,
            off,
        } => Ok(request.json(&json!({
            "harness": harness,
            "project": project_or_current(project)?,
            "session": session,
            "retention": if *off { Retention::Continuation } else { Retention::Keep }
        }))),
    }
}

fn apply_session_list_query(
    request: RequestBuilder,
    harness: &str,
    project: Option<&str>,
) -> Result<RequestBuilder, CliError> {
    let mut query = vec![("harness", harness)];
    let project = project
        .map(|project| crate::cross_harness::project_argument_key(std::path::Path::new(project)))
        .transpose()?;
    if let Some(project) = &project {
        query.push(("project", project.as_str()));
    }
    Ok(request.query(&query))
}

fn apply_search_request(
    request: RequestBuilder,
    args: &SearchArgs,
) -> Result<RequestBuilder, CliError> {
    validate_search(args)?;
    Ok(request.json(&SearchRequest {
        harness: args.harness.clone().unwrap_or_default(),
        project: project_or_current(&args.project)?,
        session: args.session.clone().unwrap_or_default(),
        query: args.query.clone(),
        scope: search_scope(args),
        k: args.k,
        kinds: (!args.kind.is_empty()).then(|| args.kind.iter().copied().map(Into::into).collect()),
        exclude_sources: Vec::new(),
        explain: false,
    }))
}

fn apply_digest_query(
    request: RequestBuilder,
    args: &DigestArgs,
) -> Result<RequestBuilder, CliError> {
    let mut query = vec![
        (
            "harness",
            args.harness
                .clone()
                .ok_or_else(|| CliError::other("missing digest harness"))?,
        ),
        ("project", project_or_current(&args.project)?),
        (
            "session",
            args.session
                .clone()
                .ok_or_else(|| CliError::other("missing digest session"))?,
        ),
    ];
    if let Some(budget) = args.budget {
        query.push(("budget", budget.to_string()));
    }
    if let Some(profile) = &args.profile {
        query.push(("profile", profile.clone()));
    }
    Ok(request.query(&query))
}

fn apply_forget_request(
    request: RequestBuilder,
    args: &ForgetArgs,
) -> Result<RequestBuilder, CliError> {
    let (session, scope) = if let Some(session) = &args.session {
        (Some(session.clone()), ForgetScope::Session)
    } else if let Some(session) = &args.lineage {
        (Some(session.clone()), ForgetScope::Lineage)
    } else {
        (None, ForgetScope::Project)
    };
    Ok(request.json(&ForgetRequest {
        harness: args.harness.clone(),
        project: args
            .project
            .as_deref()
            .map(|project| {
                crate::cross_harness::project_argument_key(std::path::Path::new(project))
            })
            .transpose()?,
        session,
        scope,
        dry_run: args.dry_run,
    }))
}

fn apply_ingest_body(
    request: RequestBuilder,
    ingest: Option<&serde_json::Value>,
) -> Result<RequestBuilder, CliError> {
    let body = ingest.ok_or_else(|| CliError::other("missing ingest input"))?;
    Ok(request.json(body))
}

pub(crate) fn read_ingest(path: &PathBuf) -> Result<serde_json::Value, CliError> {
    let mut input = String::new();
    if path.as_os_str() == "-" {
        io::stdin()
            .read_to_string(&mut input)
            .map_err(|error| CliError::other(format!("cannot read ingest from stdin: {error}")))?;
    } else {
        input = fs::read_to_string(path).map_err(|error| {
            CliError::other(format!(
                "cannot read ingest file {}: {error}",
                path.display()
            ))
        })?;
    }
    let raw: serde_json::Value = serde_json::from_str(&input)
        .map_err(|error| CliError::other(format!("invalid ingest JSON: {error}")))?;
    serde_json::from_value::<IngestRequest>(raw.clone())
        .map_err(|error| CliError::other(format!("invalid ingest JSON: {error}")))?;
    Ok(raw)
}
