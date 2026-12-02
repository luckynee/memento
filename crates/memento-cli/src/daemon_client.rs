use std::time::Duration;

use memento_core::protocol::ErrorBody;
use reqwest::blocking::{Client, Request, RequestBuilder, Response};

use crate::cli::*;

pub(crate) fn send_daemon(
    client: &Client,
    cli: &Cli,
    request: Request,
) -> Result<Response, CliError> {
    let retry = request.try_clone();
    match client.execute(request) {
        Ok(response) => Ok(response),
        Err(error) if error.is_connect() => {
            let Some(retry) = retry else {
                return Err(CliError::request(error, &cli.url));
            };
            let timeout = if matches!(&cli.command, Command::Hook(_)) {
                Duration::from_secs(6)
            } else {
                Duration::from_secs(120)
            };
            crate::daemon::ensure(cli, timeout)?;
            client
                .execute(retry)
                .map_err(|error| CliError::request(error, &cli.url))
        }
        Err(error) => Err(CliError::request(error, &cli.url)),
    }
}

pub(crate) fn send_daemon_builder(
    client: &Client,
    cli: &Cli,
    request: RequestBuilder,
) -> Result<Response, CliError> {
    let request = request
        .build()
        .map_err(|error| CliError::request(error, &cli.url))?;
    send_daemon(client, cli, request)
}
#[derive(Debug)]
pub(crate) struct CliError {
    pub(crate) message: String,
    pub(crate) exit_code: u8,
}

impl CliError {
    pub(crate) fn other(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: 1,
        }
    }

    pub(crate) fn request(error: reqwest::Error, url: &str) -> Self {
        if error.is_connect() {
            Self {
                message: format!(
                    "cannot connect to {url}: {error}; start the daemon with memento daemon up"
                ),
                exit_code: 2,
            }
        } else {
            Self::other(format!("request to {url} failed: {error}"))
        }
    }
}

pub(crate) fn response_error(status: reqwest::StatusCode, body: &str) -> CliError {
    match serde_json::from_str::<ErrorBody>(body) {
        Ok(error) => CliError::other(format!("{}: {}", error.error.code, error.error.message)),
        Err(_) => CliError::other(format!("HTTP {status}: {}", body.trim())),
    }
}

pub(crate) fn parse_response<T: serde::de::DeserializeOwned>(body: &str) -> Result<T, CliError> {
    serde_json::from_str(body)
        .map_err(|error| CliError::other(format!("invalid daemon response: {error}")))
}
