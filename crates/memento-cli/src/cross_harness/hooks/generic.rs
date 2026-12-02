use crate::cross_harness::cursors::{
    auto_gc, new_pending_marker, pending_marker, spawn_import, state_dir, write_pending_marker,
};
use crate::cross_harness::hooks::continuation_output;
use crate::cross_harness::import::import;
use crate::cross_harness::{Harness, ImportArgs, client, http, project_key};
use crate::{Cli, CliError, parse_response};
use memento_core::protocol::{
    ClaimRequest, ClaimResponse, IngestItem, IngestRequest, ReleaseRequest,
};
use reqwest::Method;
use reqwest::blocking::Client;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::path::PathBuf;
use std::{env, fs};
#[derive(Deserialize)]
struct GenericParent {
    harness: String,
    session: String,
    cutoff: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Deserialize)]
pub(super) struct GenericInput {
    pub(super) event: String,
    session_id: String,
    cwd: PathBuf,
    transcript_path: Option<PathBuf>,
    transcript_format: Option<String>,
    items: Option<Vec<IngestItem>>,
    parent: Option<GenericParent>,
    agent_id: Option<String>,
    #[serde(default)]
    is_subagent: bool,
}

#[cfg(test)]
mod tests;

pub(super) fn generic_hook(
    cli: &Cli,
    harness: &str,
    input: &GenericInput,
    spawn_gc: bool,
) -> Result<Value, CliError> {
    if input.is_subagent || input.agent_id.as_deref().is_some_and(|id| !id.is_empty()) {
        return Ok(json!({}));
    }
    if input.event == "session_end" {
        return Ok(json!({}));
    }
    if !matches!(
        input.event.as_str(),
        "session_start" | "turn_end" | "session_deleted"
    ) {
        eprintln!("warning: unknown generic hook event: {}", input.event);
        return Ok(json!({}));
    }
    let project = project_key(Some(&input.cwd))?;
    let client = client(cli, true)?;
    match input.event.as_str() {
        "session_start" => generic_session_start(cli, harness, input, &client, &project, spawn_gc),
        "turn_end" => generic_turn_end(cli, harness, input, &client, project),
        "session_deleted" => generic_session_deleted(cli, harness, input, &client, project),
        _ => Ok(json!({})),
    }
}

fn generic_session_start(
    cli: &Cli,
    harness: &str,
    input: &GenericInput,
    client: &Client,
    project: &str,
    spawn_gc: bool,
) -> Result<Value, CliError> {
    if spawn_gc && let Err(error) = auto_gc(cli, project) {
        eprintln!("warning: auto-gc: {}", error.message);
    }
    let mut registration = json!({"harness":harness,"project":project,"session":input.session_id});
    if let Some(parent) = &input.parent {
        registration["parent"] = json!(parent.session);
        registration["parent_harness"] = json!(parent.harness);
        if let Some(cutoff) = parent.cutoff {
            registration["parent_cutoff"] = json!(cutoff);
        }
    }
    http(
        client,
        cli,
        Method::PUT,
        &["v1", "sessions"],
        Some(&registration),
        &[],
    )?;
    let claim = ClaimRequest {
        project: project.to_string(),
        harness: harness.into(),
        session: input.session_id.clone(),
    };
    let response: ClaimResponse = parse_response(&http(
        client,
        cli,
        Method::POST,
        &["v1", "continuations", "claim"],
        Some(&claim),
        &[],
    )?)?;
    let context = if response.claimed {
        let parent_harness = response
            .parent_harness
            .as_deref()
            .ok_or_else(|| CliError::other("claimed continuation has no parent harness"))?;
        let parent = response
            .parent
            .as_deref()
            .ok_or_else(|| CliError::other("claimed continuation has no parent session"))?;
        let digest = response
            .digest
            .as_deref()
            .ok_or_else(|| CliError::other("claimed continuation has no digest"))?;
        continuation_output(parent_harness, project, parent, digest)["hookSpecificOutput"]
            ["additionalContext"]
            .clone()
    } else {
        Value::Null
    };
    Ok(json!({"context":context}))
}

fn generic_turn_end(
    cli: &Cli,
    harness: &str,
    input: &GenericInput,
    client: &Client,
    project: String,
) -> Result<Value, CliError> {
    if let Some(transcript) = &input.transcript_path {
        import_generic_transcript(cli, harness, input, client, transcript)?;
    } else if let Some(items) = &input.items {
        let request = IngestRequest {
            harness: harness.into(),
            project,
            session: input.session_id.clone(),
            items: items.clone(),
        };
        http(
            client,
            cli,
            Method::POST,
            &["v1", "ingest"],
            Some(&request),
            &[],
        )?;
    }
    Ok(json!({}))
}

fn import_generic_transcript(
    cli: &Cli,
    harness: &str,
    input: &GenericInput,
    client: &Client,
    transcript: &Path,
) -> Result<(), CliError> {
    let format = match input.transcript_format.as_deref() {
        Some("claude-code") => Harness::ClaudeCode,
        Some("codex") => Harness::Codex,
        Some("agy") => Harness::Agy,
        _ => {
            return Err(CliError::other(
                "turn_end transcript requires transcript_format: claude-code, codex, or agy",
            ));
        }
    };
    let args = ImportArgs {
        harness: format,
        transcript: transcript.to_path_buf(),
        session: Some(input.session_id.clone()),
        project: Some(input.cwd.clone()),
        full: false,
        identity_harness: Some(harness.into()),
        expected_answer: None,
    };
    let state = state_dir()?;
    if env::var_os("MEMENTO_HOOK_SYNC").is_some_and(|value| value == "1") {
        import(cli, &args, client, &state)?;
        return Ok(());
    }
    #[cfg(unix)]
    {
        let marker = new_pending_marker(&pending_marker(&state, harness, &input.session_id))?;
        write_pending_marker(&marker)?;
        if let Err(error) = spawn_import(cli, &args, &state, &marker) {
            let _ = fs::remove_file(&marker);
            eprintln!("warning: {}; importing synchronously", error.message);
            import(cli, &args, client, &state)?;
        }
    }
    #[cfg(not(unix))]
    import(cli, &args, client, &state)?;
    Ok(())
}

fn generic_session_deleted(
    cli: &Cli,
    harness: &str,
    input: &GenericInput,
    client: &Client,
    project: String,
) -> Result<Value, CliError> {
    let request = ReleaseRequest {
        harness: harness.into(),
        project,
        session: input.session_id.clone(),
        reason: Some("deleted".into()),
    };
    http(
        client,
        cli,
        Method::POST,
        &["v1", "sessions", "release"],
        Some(&request),
        &[],
    )?;
    Ok(json!({}))
}
