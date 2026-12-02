use crate::cross_harness::cursors::{
    new_pending_marker, pending_marker, spawn_import, write_pending_marker,
};
use crate::cross_harness::hooks::{HookInput, continuation_output, is_subagent_hook};
use crate::cross_harness::import::{import, link_codex_fork};
use crate::cross_harness::recall::record_injection;
use crate::cross_harness::transcript::parse_transcript;
use crate::cross_harness::{Harness, ImportArgs, http, project_key};
use crate::{Cli, CliError, parse_response};
use memento_core::lineage::SessionKey;
use memento_core::protocol::{ClaimRequest, ClaimResponse, DigestResponse};
use reqwest::Method;
use reqwest::blocking::Client;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
#[cfg(test)]
mod tests;

pub(super) fn handle_hook(
    cli: &Cli,
    harness: Harness,
    input: &HookInput,
    client: &Client,
    state: &Path,
    sync_import: bool,
) -> Result<Option<Value>, CliError> {
    if is_subagent_hook(harness, input)? {
        return Ok(Some(json!({})));
    }
    match input.hook_event_name.as_str() {
        "SessionStart" => session_start_hook(cli, harness, input, client, state),
        "Stop" => stop_hook(cli, harness, input, client, state, sync_import),
        _ => Ok(default_hook_output(harness)),
    }
}

fn default_hook_output(harness: Harness) -> Option<Value> {
    if matches!(harness, Harness::Agy) {
        Some(json!({}))
    } else {
        None
    }
}

fn session_start_hook(
    cli: &Cli,
    harness: Harness,
    input: &HookInput,
    client: &Client,
    state: &Path,
) -> Result<Option<Value>, CliError> {
    let project = project_key(input.cwd.as_deref())?;
    let claim = ClaimRequest {
        project: project.clone(),
        harness: harness.name().to_string(),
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
    link_codex_fork_from_rollout(cli, harness, input, client, &project);
    if response.claimed {
        return claimed_continuation_output(harness, input, state, &project, &response).map(Some);
    }
    if input.source.as_deref() == Some("compact")
        && let Some(output) =
            compact_continuation_output(cli, harness, input, client, state, &project)?
    {
        return Ok(Some(output));
    }
    Ok(default_hook_output(harness))
}

fn link_codex_fork_from_rollout(
    cli: &Cli,
    harness: Harness,
    input: &HookInput,
    client: &Client,
    project: &str,
) {
    if !matches!(harness, Harness::Codex) {
        return;
    }
    let Some(path) = input.transcript_path.as_deref() else {
        return;
    };
    match parse_transcript(path, Harness::Codex, 0) {
        Ok(parsed) => {
            if let Some(fork) = parsed.codex_forks.get(&input.session_id) {
                link_codex_fork(cli, client, project, &input.session_id, fork);
            }
        }
        Err(error) => eprintln!(
            "warning: cannot inspect Codex fork rollout: {}",
            error.message
        ),
    }
}

fn claimed_continuation_output(
    harness: Harness,
    input: &HookInput,
    state: &Path,
    project: &str,
    response: &ClaimResponse,
) -> Result<Value, CliError> {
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
    let output = continuation_output(parent_harness, project, parent, digest);
    record_injection(
        state,
        harness.name(),
        &input.session_id,
        output["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap_or_default(),
    );
    if matches!(harness, Harness::Agy) {
        return Ok(
            json!({"injectSteps":[{"systemMessage":{"systemMessage":output["hookSpecificOutput"]["additionalContext"]}}]}),
        );
    }
    Ok(output)
}

fn compact_continuation_output(
    cli: &Cli,
    harness: Harness,
    input: &HookInput,
    client: &Client,
    state: &Path,
    project: &str,
) -> Result<Option<Value>, CliError> {
    let body = http::<Value>(
        client,
        cli,
        Method::GET,
        &[
            "v1",
            "sessions",
            harness.name(),
            &input.session_id,
            "lineage",
        ],
        None,
        &[],
    )?;
    let value: Value = parse_response(&body)?;
    let lineage: Vec<SessionKey> = serde_json::from_value(
        value
            .get("lineage")
            .cloned()
            .ok_or_else(|| CliError::other("lineage response has no lineage"))?,
    )
    .map_err(|error| CliError::other(format!("invalid lineage response: {error}")))?;
    let Some(parent) = lineage.get(1) else {
        return Ok(None);
    };
    let body = http::<Value>(
        client,
        cli,
        Method::GET,
        &["v1", "digest"],
        None,
        &[
            ("harness", harness.name()),
            ("project", project),
            ("session", &input.session_id),
        ],
    )?;
    let digest: DigestResponse = parse_response(&body)?;
    let output = continuation_output(&parent.harness, project, &parent.session, &digest.text);
    record_injection(
        state,
        harness.name(),
        &input.session_id,
        output["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap_or_default(),
    );
    Ok(Some(output))
}

fn stop_hook(
    cli: &Cli,
    harness: Harness,
    input: &HookInput,
    client: &Client,
    state: &Path,
    sync_import: bool,
) -> Result<Option<Value>, CliError> {
    let transcript = input
        .transcript_path
        .clone()
        .ok_or_else(|| CliError::other("hook input has no transcript_path"))?;
    let args = ImportArgs {
        harness,
        transcript,
        session: Some(input.session_id.clone()),
        project: input.cwd.clone(),
        full: false,
        identity_harness: None,
        expected_answer: if matches!(harness, Harness::ClaudeCode) {
            input.last_assistant_message.clone()
        } else {
            None
        },
    };
    import_stopped_transcript(
        cli,
        &args,
        client,
        state,
        sync_import,
        harness,
        &input.session_id,
    )?;
    Ok(Some(json!({})))
}

fn import_stopped_transcript(
    cli: &Cli,
    args: &ImportArgs,
    client: &Client,
    state: &Path,
    sync_import: bool,
    harness: Harness,
    session_id: &str,
) -> Result<(), CliError> {
    #[cfg(unix)]
    {
        if sync_import {
            import(cli, args, client, state)?;
        } else {
            let marker = new_pending_marker(&pending_marker(state, harness.name(), session_id))?;
            write_pending_marker(&marker)?;
            if let Err(error) = spawn_import(cli, args, state, &marker) {
                let _ = fs::remove_file(&marker);
                eprintln!("warning: {}; importing synchronously", error.message);
                import(cli, args, client, state)?;
            }
        }
    }
    #[cfg(not(unix))]
    let _ = (sync_import, harness, session_id);
    #[cfg(not(unix))]
    import(cli, args, client, state)?;
    Ok(())
}
