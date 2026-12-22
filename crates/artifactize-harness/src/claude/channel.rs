//! A running Claude Code and the JSON lines between it and artifactize.

use artifactize_foundation::platform::private::PrivateTempDir;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};

use super::{
    command::{self, Launch},
    mcp::{self, Server},
    wire::{self, ControlResponse, Initialized, Line},
};
use crate::{
    cli::Running,
    error::{Code, Failure},
    platform::Environment,
};

/// Claude Code's stream, with failures and initialization for a Review run.
pub struct Channel<R, W>(wire::Channel<R, W>);

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin> Channel<R, W> {
    pub fn new(reader: R, writer: W) -> Self {
        Self(wire::Channel::new(reader, writer))
    }

    pub async fn send(&mut self, line: &Value) -> Result<(), Failure> {
        self.0
            .send(line)
            .await
            .map_err(|error| failure(error.to_string()))
    }

    pub async fn next(&mut self) -> Result<Option<Line>, Failure> {
        self.0
            .next()
            .await
            .map_err(|error| failure(error.to_string()))
    }

    /// Start the session: answer the MCP server's setup, then return what `initialize`
    /// reported. `server` is the MCP server of a review, `None` for a probe. Its version is
    /// checked by the caller, which can ask `claude --version` when it is missing.
    pub async fn initialize(&mut self, server: Option<&Server>) -> Result<Initialized, Failure> {
        let sdk_servers: Vec<_> = server.map(|_| command::SERVER).into_iter().collect();
        self.send(&wire::control(
            "initialize",
            json!({"subtype": "initialize", "sdkMcpServers": sdk_servers}),
        ))
        .await?;
        loop {
            match self.next().await? {
                None => return Err(failure("Claude Code exited while starting.".into())),
                Some(Line::ControlRequest {
                    request_id,
                    request,
                }) => {
                    let reply = match (server, request) {
                        (Some(server), wire::ControlRequest::McpMessage { message, .. }) => {
                            match server.answer(mcp_request(message)?) {
                                mcp::Answer::Reply(reply) => mcp_reply(&request_id, reply),
                                mcp::Answer::Call { id, .. } => mcp_reply(
                                    &request_id,
                                    mcp::call_error(&id, "The review has not started."),
                                ),
                            }
                        }
                        _ => wire::refusal(&request_id, "Not served by artifactize."),
                    };
                    self.send(&reply).await?;
                }
                Some(Line::ControlResponse {
                    response: ControlResponse::Success { response, .. },
                }) => {
                    return response
                        .map(serde_json::from_value)
                        .transpose()
                        .map(Option::unwrap_or_default)
                        .map_err(|error| {
                            failure(format!("Cannot read Claude Code initialization: {error}."))
                        });
                }
                Some(Line::ControlResponse {
                    response: ControlResponse::Error { error, .. },
                }) => {
                    return Err(failure(format!(
                        "Claude Code refused to start the session: {}",
                        crate::cli::shown(&error)
                    )));
                }
                Some(_) => {}
            }
        }
    }
}

pub(super) fn mcp_reply(request_id: &wire::ClaudeRequestId, reply: Value) -> Value {
    wire::reply(request_id, json!({"mcp_response": reply}))
}

pub(super) fn mcp_request(message: Value) -> Result<crate::mcp::Rpc, Failure> {
    serde_json::from_value(message)
        .map_err(|error| failure(format!("Cannot read Claude Code MCP request: {error}.")))
}

/// Older Claude Code ignores verbatim prompts and would add its own context to the review's.
pub const MINIMUM_VERSION: semver::Version = semver::Version::new(2, 1, 248);

/// Claude Code's version as `initialize` reported it, else as `cli` (`claude --version`)
/// tells, which runs only then: some releases, 2.1.283 among them, leave it out of
/// `initialize`. A Claude Code older than [`MINIMUM_VERSION`] is refused.
pub(super) async fn checked_version(
    reported: Option<&str>,
    cli: impl Future<Output = Result<Option<semver::Version>, String>>,
) -> Result<semver::Version, Failure> {
    let version = match reported.and_then(|text| semver::Version::parse(text).ok()) {
        Some(version) => Some(version),
        None => cli
            .await
            .map_err(|error| Failure::new(Code::AgentError, error))?,
    };
    match version {
        Some(version) if version >= MINIMUM_VERSION => Ok(version),
        _ => Err(Failure::new(
            Code::AgentError,
            format!(
                "Claude Code {} is older than {MINIMUM_VERSION}, which the claude backend needs; run `claude update`.",
                version.map_or_else(
                    || "of an unknown version".into(),
                    |version| version.to_string()
                )
            ),
        )),
    }
}

fn failure(message: String) -> Failure {
    Failure::new(Code::ProviderError, message)
}

pub type ProcessChannel = Channel<tokio::process::ChildStdout, tokio::process::ChildStdin>;

/// Start Claude Code in `directory`, which holds nothing of the review: Claude Code reads
/// files only through the offered tools.
pub(crate) async fn start(
    launch: &Launch<'_>,
    directory: PrivateTempDir,
    environment: Environment,
) -> Result<(ProcessChannel, Running), Failure> {
    let (stdout, stdin, running) = Running::start(
        &command::CLI,
        launch.args(),
        directory,
        environment,
        "Claude Code (`claude`) is not on PATH; install it and sign in with `claude auth login`.",
    )
    .await?;
    Ok((Channel::new(stdout, stdin), running))
}

#[cfg(test)]
mod tests;
