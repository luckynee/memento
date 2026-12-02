use std::io::{self, IsTerminal};
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;
use reqwest::blocking::Client;

mod assets;
mod cli;
mod commands;
mod cross_harness;
mod daemon;
mod daemon_client;
mod doctor;
mod receipt;
mod render;
mod request;
mod setup;
mod update;

use cli::*;
use commands::*;
use daemon_client::*;
use render::*;
use request::*;

fn run(mut cli: Cli) -> Result<(), CliError> {
    if cli.json
        && match &cli.command {
            Command::Search(args) => args.framed,
            Command::Digest(args) => args.framed || args.continuation,
            _ => false,
        }
    {
        return Err(CliError::other(
            "--json cannot be used with --framed or --continuation",
        ));
    }
    if let Command::Daemon(args) = &cli.command {
        return daemon::run(&cli, args);
    }
    if let Command::Update(args) = &cli.command {
        return update::run(&cli, args);
    }
    if let Command::Doctor(args) = &cli.command {
        return doctor::run(&cli, args);
    }
    if let Command::WriteReceipt(args) = &cli.command {
        return doctor::write_receipt(args);
    }
    if let Command::Setup(args) = &cli.command {
        return setup::run(&cli, args);
    }
    if let Command::Remove(args) = &cli.command {
        return setup::remove(&cli, args);
    }
    if matches!(&cli.command, Command::ReapplySetup) {
        return setup::reapply_saved_setup(&cli);
    }
    if matches!(
        &cli.command,
        Command::ProjectKey { .. }
            | Command::Gc(_)
            | Command::Import(_)
            | Command::HookImport(_)
            | Command::Continue(_)
            | Command::Hook(_)
            | Command::InstallHooks(_)
            | Command::InstallSkills(_)
            | Command::ReapplySetup
    ) {
        return cross_harness::run(&cli);
    }
    if let Command::Forget(args) = &cli.command
        && !args.dry_run
    {
        let stdin = io::stdin();
        if !confirm_forget(&mut stdin.lock(), stdin.is_terminal(), args.yes)? {
            return Err(CliError::other("forget aborted"));
        }
    }
    let ingest = match &cli.command {
        Command::Ingest(args) => Some(read_ingest(&args.file)?),
        _ => None,
    };
    let client = Client::builder()
        .timeout(Duration::from_secs(cli.timeout_secs))
        .build()
        .map_err(|error| CliError::other(format!("cannot create HTTP client: {error}")))?;
    if let Command::Note(args) = &cli.command {
        return run_note(&client, &cli, args);
    }
    select_digest_session(&client, &mut cli)?;
    confirm_keep_session(&client, &cli)?;
    let request = build_request(&client, &cli, ingest.as_ref())?;
    let response = send_daemon(&client, &cli, request)?;
    let status = response.status();
    let body = response
        .text()
        .map_err(|error| CliError::other(format!("cannot read daemon response: {error}")))?;
    if !status.is_success() {
        return Err(response_error(status, &body));
    }
    if cli.json {
        println!("{body}");
    } else {
        let output = render(&cli.command, &body)?;
        if !output.is_empty() {
            println!("{output}");
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {}", error.message);
            ExitCode::from(error.exit_code)
        }
    }
}

#[cfg(test)]
mod tests;
