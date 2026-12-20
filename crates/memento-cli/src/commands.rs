use std::io::{self, Write};

use memento_core::key::{normalize_key, render_keyed_note};
use memento_core::protocol::{IngestItem, IngestRequest, Kind, Role, SessionRecord};
use reqwest::blocking::Client;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::cli::*;
use crate::daemon_client::*;
use crate::render::*;
use crate::request::*;

pub(crate) fn confirm_forget(
    reader: &mut impl io::BufRead,
    is_tty: bool,
    yes: bool,
) -> Result<bool, CliError> {
    if yes {
        return Ok(true);
    }
    if !is_tty {
        return Err(CliError::other(
            "refusing to forget without --yes when stdin is not a TTY",
        ));
    }
    eprint!("Forget matching memories? [y/N] ");
    io::stderr()
        .flush()
        .map_err(|error| CliError::other(format!("cannot write confirmation prompt: {error}")))?;
    let mut answer = String::new();
    reader
        .read_line(&mut answer)
        .map_err(|error| CliError::other(format!("cannot read confirmation: {error}")))?;
    Ok(answer.trim().eq_ignore_ascii_case("y"))
}

pub(crate) fn confirm_keep_session(client: &Client, cli: &Cli) -> Result<(), CliError> {
    let Command::Sessions {
        command:
            SessionsCommand::Keep {
                harness,
                session,
                project,
                ..
            },
    } = &cli.command
    else {
        return Ok(());
    };
    let project = project_or_current(project)?;
    let mut request = client
        .get(endpoint(&cli.url, &["v1", "sessions"])?)
        .query(&[("harness", harness.as_str()), ("project", project.as_str())]);
    if let Some(token) = &cli.token {
        request = request.bearer_auth(token);
    }
    let response = send_daemon_builder(client, cli, request)?;
    let status = response.status();
    let body = response
        .text()
        .map_err(|error| CliError::other(format!("cannot read session list: {error}")))?;
    if !status.is_success() {
        return Err(response_error(status, &body));
    }
    #[derive(Deserialize)]
    struct SessionsResponse {
        sessions: Vec<SessionRecord>,
    }
    let records: SessionsResponse = parse_response(&body)?;
    if !records.sessions.iter().any(|record| {
        record.harness == *harness
            && record.project == project
            && record.session == *session
            && record.deleted_at.is_none()
    }) {
        return Err(CliError::other(format!(
            "session {harness}/{session} does not exist or is deleted in project {project}"
        )));
    }
    Ok(())
}

pub(crate) fn select_digest_session(client: &Client, cli: &mut Cli) -> Result<(), CliError> {
    let Command::Digest(args) = &cli.command else {
        return Ok(());
    };
    if args.session.is_some() {
        return Ok(());
    }
    let project = project_or_current(&args.project)?;
    let mut request = client
        .get(endpoint(&cli.url, &["v1", "sessions"])?)
        .query(&[("project", &project)]);
    if let Some(token) = &cli.token {
        request = request.bearer_auth(token);
    }
    let response = send_daemon_builder(client, cli, request)?;
    let status = response.status();
    let body = response
        .text()
        .map_err(|error| CliError::other(format!("cannot read session list: {error}")))?;
    if !status.is_success() {
        return Err(response_error(status, &body));
    }
    #[derive(Deserialize)]
    struct SessionsResponse {
        sessions: Vec<SessionRecord>,
    }
    let response: SessionsResponse = parse_response(&body)?;
    let mut sessions: Vec<_> = response
        .sessions
        .into_iter()
        .filter(|record| record.project == project && record.deleted_at.is_none())
        .collect();
    sessions.sort_by(|left, right| {
        right
            .last_active_at
            .cmp(&left.last_active_at)
            .then_with(|| right.harness.cmp(&left.harness))
            .then_with(|| right.session.cmp(&left.session))
    });
    let mut session = sessions
        .first()
        .ok_or_else(|| CliError::other(format!("no active sessions in project {project}")))?;
    for candidate in sessions.iter().take(10) {
        let mut request = client.get(endpoint(&cli.url, &["v1", "stats"])?).query(&[
            ("harness", candidate.harness.as_str()),
            ("project", project.as_str()),
            ("session", candidate.session.as_str()),
        ]);
        if let Some(token) = &cli.token {
            request = request.bearer_auth(token);
        }
        let stats = request
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .and_then(reqwest::blocking::Response::text)
            .ok()
            .and_then(|body| parse_response::<StatsResponse>(&body).ok());
        let Some(stats) = stats else {
            break;
        };
        if stats
            .by_kind
            .iter()
            .any(|(kind, count)| kind != "user_request" && *count > 0)
        {
            session = candidate;
            break;
        }
    }
    eprintln!("digest session: {}/{}", session.harness, session.session);
    let harness = session.harness.clone();
    let session = session.session.clone();
    let Command::Digest(args) = &mut cli.command else {
        unreachable!()
    };
    args.project = Some(project);
    args.harness = Some(harness);
    args.session = Some(session);
    Ok(())
}

pub(crate) fn run_note(client: &Client, cli: &Cli, args: &NoteArgs) -> Result<(), CliError> {
    let key = args
        .key
        .as_deref()
        .map(normalize_key)
        .transpose()
        .map_err(|error| CliError::other(format!("invalid --key: {error}")))?;
    let project = project_or_current(&args.project)?;
    let session = args
        .session
        .clone()
        .unwrap_or_else(|| format!("{}-notes", args.harness));
    let registration = json!({
        "harness": args.harness,
        "project": project,
        "session": session
    });
    let ingest = IngestRequest {
        harness: args.harness.clone(),
        project,
        session,
        items: vec![IngestItem {
            source_id: format!("note:{}", uuid::Uuid::new_v4()),
            ts: chrono::Utc::now(),
            role: Role::Assistant,
            text: args.text.clone(),
            injected: false,
            recalled: false,
            reasoning: false,
            key,
            kind_hint: match args.kind {
                NoteKind::Decision => Some(Kind::Decision),
                NoteKind::Constraint => Some(Kind::Constraint),
                NoteKind::Task => Some(Kind::Task),
                NoteKind::Note => None,
            },
            tool: None,
        }],
    };
    let mut registration_request = client
        .put(endpoint(&cli.url, &["v1", "sessions"])?)
        .json(&registration);
    let mut ingest_request = client
        .post(endpoint(&cli.url, &["v1", "ingest"])?)
        .json(&ingest);
    if let Some(token) = &cli.token {
        registration_request = registration_request.bearer_auth(token);
        ingest_request = ingest_request.bearer_auth(token);
    }
    let registration_response = send_daemon_builder(client, cli, registration_request)?;
    let status = registration_response.status();
    let body = registration_response.text().map_err(|error| {
        CliError::other(format!(
            "cannot read session registration response: {error}"
        ))
    })?;
    if !status.is_success() {
        return Err(response_error(status, &body));
    }
    let _: Value = parse_response(&body)?;
    let response = send_daemon_builder(client, cli, ingest_request)?;
    let status = response.status();
    let body = response
        .text()
        .map_err(|error| CliError::other(format!("cannot read ingest response: {error}")))?;
    if !status.is_success() {
        return Err(response_error(status, &body));
    }
    if cli.json {
        println!("{body}");
    } else {
        let response: IngestResponse = parse_response(&body)?;
        println!("stored: {}", response.segments);
        for note in &response.keys {
            println!("{}", render_keyed_note(note));
        }
    }
    Ok(())
}
