//! ACP v1 mapping adapted from agentclientprotocol/claude-agent-acp (Apache-2.0),
//! revision 75376d11d67c08c1b711868cad5dfb0596517ce4.
//! Copyright 2025 Zed Industries, Inc. and contributors.
//!
//! The native CLI owns the session, the tools and its sign-in. The bridge uses
//! stream-json, including its embedded MCP transport when the host must launch a server.

mod commands;
mod config;
mod live;
mod mcp;
mod prompt;
mod question;
mod sessions;
mod updates;
mod usage;

use std::{path::PathBuf, time::Duration};

use artifactize_provider::claude_stream::{
    self as wire, AssistantError, Channel, ChannelError, ClaudeRequestId, CompactTrigger,
    ControlRequest, ControlResponse, LimitStatus, Line, Problem, RateLimit, System, TurnResult,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    process::ChildStdout,
    time::{Instant, sleep, timeout, timeout_at},
};

use self::{
    commands::Commands,
    config::Config,
    updates::{Plans, Updates},
    usage::ContextUsage,
};
pub(super) use self::{
    live::fork_live,
    sessions::{list, replay},
};
use super::{Context, Driver, Error, Notifier, Result, SessionInfo, Turn};
use crate::wire::ErrorData;

pub(super) const ARGS: &[&str] = &[
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--include-partial-messages",
    "--thinking-display",
    "summarized",
    "--permission-prompt-tool",
    "stdio",
    // Don't inherit an initial permission mode that would bypass prompting.
    "--permission-mode",
    "default",
];

/// Allow the CLI time for startup, a model change, or an MCP server handshake.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(30);
/// Claude establishes SDK servers asynchronously after accepting mcp_set_servers.
const MCP_STATUS_INTERVAL: Duration = Duration::from_millis(25);
/// The interrupt must reach a turn boundary before the stream can serve another prompt.
const INTERRUPT_DRAIN: Duration = Duration::from_secs(5);

pub(super) struct Claude {
    channel: Channel<ChildStdout, crate::process::AdmittedStdin>,
    id: String,
    cwd: PathBuf,
    config: Config,
    last_request: u64,
    usable: bool,
    plans: Plans,
    mcp: mcp::Servers,
    commands: Commands,
    usage: ContextUsage,
}

impl Driver for Claude {
    async fn open(context: &Context, _resume: Option<&str>) -> Result<(Self, SessionInfo)> {
        let id = context
            .session_id()
            .ok_or("The Claude Code session has no ID.")?
            .to_owned();
        let io = context.take_io()?;
        let mut session = Self {
            channel: Channel::new(io.stdout, io.stdin),
            id,
            cwd: context.cwd().to_owned(),
            config: Config::default(),
            last_request: 0,
            usable: true,
            plans: Plans::default(),
            mcp: mcp::Servers::new(),
            commands: Commands::default(),
            usage: ContextUsage::default(),
        };
        let mut initialization = json!({"subtype": "initialize"});
        if let Some(append) = context.system_append() {
            initialization["appendSystemPrompt"] = json!(append);
        }
        let initialized = session
            .request(initialization)
            .await?
            .accepted("start the session")?;
        let mut initialized: wire::Initialized = serde_json::from_value(initialized)
            .map_err(|_| "Claude Code returned invalid session information.")?;
        session.commands = Commands::new(std::mem::take(&mut initialized.commands));
        let settings = session.request(json!({"subtype": "get_settings"})).await?;
        if !context.mcp_servers().is_empty() {
            session.configure_mcp(context.mcp_servers()).await?;
        }
        session.config = Config::new(initialized, settings.data());
        let info = SessionInfo {
            config: session.config.options(),
        };
        Ok((session, info))
    }

    fn session_id(&self) -> &str {
        &self.id
    }

    async fn opened(&mut self, notifier: &Notifier) -> Result<()> {
        notifier.update(self.commands.update()).await
    }

    async fn prompt(&mut self, blocks: Vec<Value>, turn: &Turn) -> Result<&'static str> {
        if !self.usable {
            return Err("The Claude Code stream must be reopened after the last turn.".into());
        }
        if turn.is_cancelled() {
            return Ok("cancelled");
        }
        let prompt = prompt::convert(blocks)?;
        let result = self.run_turn(prompt, turn).await;
        match result {
            Ok(ended) => ended,
            Err(error) => {
                self.usable = false;
                Err(error)
            }
        }
    }

    async fn set_config(&mut self, id: &str, value: &str) -> Result<Vec<Value>> {
        if !self.usable {
            return Err("The Claude Code stream must be reopened after the last turn.".into());
        }
        let setting = self.config.select(id, value)?;
        let reply = self
            .request(setting.request())
            .await?
            .accepted("apply this session option")?;
        self.config.apply(setting, &reply)?;
        Ok(self.config.options())
    }
}

impl Claude {
    async fn send(&mut self, line: &Value) -> Result<()> {
        self.channel.send(line).await.map_err(channel_error)
    }

    /// The caller writes replies after selecting an event: cancelling a read must never
    /// leave a partially written control frame in Claude's input.
    async fn next(&mut self) -> Result<Event> {
        tokio::select! {
            line = self.channel.next() => line.map_err(channel_error)?
                .map(Event::Line)
                .ok_or_else(|| "Claude Code exited before answering. Check its CLI sign-in and whether the session still exists.".into()),
            response = self.mcp.next() => response.map(Event::McpReply),
        }
    }

    async fn send_request(&mut self, request: Value) -> Result<String> {
        self.last_request += 1;
        let id = format!("artifactize-{}", self.last_request);
        self.send(&wire::control(&id, request)).await?;
        Ok(id)
    }

    async fn request(&mut self, request: Value) -> Result<Reply> {
        let result = timeout(CONTROL_TIMEOUT, async {
            let id = self.send_request(request).await?;
            loop {
                let line = match self.next().await? {
                    Event::Line(line) => line,
                    Event::McpReply(reply) => {
                        self.send(&reply).await?;
                        continue;
                    }
                };
                match line {
                    Line::ControlResponse {
                        response:
                            ControlResponse::Success {
                                request_id,
                                response,
                            },
                    } if request_id.as_str() == id => {
                        return Ok(Reply::Accepted(response.unwrap_or(Value::Null)));
                    }
                    Line::ControlResponse {
                        response: ControlResponse::Error { request_id, error },
                    } if request_id.as_str() == id => return Ok(Reply::Rejected(error)),
                    Line::ControlRequest {
                        request_id,
                        request,
                    } => {
                        self.reply_to_control(request_id, request).await?;
                    }
                    Line::Result(result) if result.is_error && !autonomous(&result) => {
                        return Err(startup_error(&result));
                    }
                    _ => {}
                }
            }
        })
        .await;
        result.unwrap_or_else(|_| Err("Claude Code did not answer its control request.".into()))
    }

    async fn refuse(&mut self, id: &ClaudeRequestId) -> Result<()> {
        self.send(&wire::refusal(
            id,
            "This request is not served by the ACP client.",
        ))
        .await
    }

    async fn configure_mcp(&mut self, servers: &[Value]) -> Result<()> {
        let servers = self.mcp.configure(servers, &self.cwd).await?;
        let response = self
            .request(json!({"subtype": "mcp_set_servers", "servers": servers}))
            .await?
            .accepted("configure MCP servers")?;
        let status: McpStatus = serde_json::from_value(response)
            .map_err(|_| "Claude Code returned invalid MCP server status.")?;
        if !status.errors.is_empty() {
            return Err(mcp::FAILED.into());
        }
        if self.mcp.names().next().is_some() {
            timeout(CONTROL_TIMEOUT, self.await_mcp()).await.map_err(
                |_| "Claude Code did not finish connecting to the packaged MCP servers.",
            )??;
        }
        Ok(())
    }

    async fn await_mcp(&mut self) -> Result<()> {
        loop {
            let status = self
                .request(json!({"subtype": "mcp_status"}))
                .await?
                .accepted("read MCP server status")?;
            if mcp::ready(status, self.mcp.names())? {
                return Ok(());
            }
            sleep(MCP_STATUS_INTERVAL).await;
        }
    }

    async fn reply_to_control(
        &mut self,
        request_id: ClaudeRequestId,
        request: ControlRequest,
    ) -> Result<()> {
        if let ControlRequest::McpMessage {
            server_name,
            message,
        } = request
            && self.mcp.forward(&server_name, request_id.clone(), message)
        {
            return Ok(());
        }
        self.refuse(&request_id).await
    }

    async fn run_turn(
        &mut self,
        prompt: prompt::Prompt,
        turn: &Turn,
    ) -> Result<Result<&'static str>> {
        self.send(&wire::human_message(&self.id, prompt.content))
            .await?;
        let mut updates = Updates::with_plans(std::mem::take(&mut self.plans));
        let mut interrupted = None;
        let mut failure = None;
        let mut rate_limit = None;
        let mut manually_compacted = false;
        loop {
            let event = if let Some(deadline) = interrupted {
                timeout_at(deadline, self.next())
                    .await
                    .map_err(|_| "Claude Code did not finish interrupting the turn.")??
            } else {
                tokio::select! {
                    biased;
                    () = turn.cancelled() => {
                        let deadline = Instant::now() + INTERRUPT_DRAIN;
                        timeout_at(deadline, self.send_request(json!({"subtype": "interrupt"}))).await
                            .map_err(|_| "Claude Code stopped reading before it could be interrupted.")??;
                        interrupted = Some(deadline);
                        continue;
                    }
                    line = self.next() => line?,
                }
            };
            let line = match event {
                Event::Line(line) => line,
                Event::McpReply(reply) => {
                    let deadline = interrupted.unwrap_or_else(|| Instant::now() + CONTROL_TIMEOUT);
                    timeout_at(deadline, self.send(&reply))
                        .await
                        .map_err(|_| "Claude Code stopped reading an MCP response.")??;
                    continue;
                }
            };
            if let Line::Assistant(assistant) = &line {
                self.usage.assistant(assistant);
            }
            match line {
                Line::ControlRequest {
                    request_id,
                    request,
                } => {
                    self.permission(turn, &mut updates, request_id, request)
                        .await?;
                }
                Line::Result(result) if !autonomous(&result) => {
                    let ending = stop(&result, failure, rate_limit.take());
                    if matches!(ending, Ok("end_turn")) {
                        let result_text = result.result.as_deref();
                        let text = if prompt.is_command && !turn.is_cancelled() {
                            // A CLI-local command can finish without an echo or assistant text.
                            Some(
                                result_text
                                    .filter(|text| !text.trim().is_empty())
                                    .unwrap_or(if manually_compacted {
                                        "Context compacted."
                                    } else {
                                        "Command completed."
                                    }),
                            )
                        } else {
                            result_text
                        };
                        if let Some(text) = text {
                            updates.result_text(text, |update| turn.update(update))?;
                        }
                    }
                    let ending = if turn.is_cancelled() {
                        Ok("cancelled")
                    } else {
                        ending
                    };
                    updates.finish(ending.as_ref().copied().unwrap_or("failed"), |update| {
                        turn.update(update)
                    })?;
                    if let Some(update) = self.usage.result(&result) {
                        turn.update(update)?;
                    }
                    self.plans = updates.into_plans();
                    return Ok(ending);
                }
                Line::System(System::CompactBoundary {
                    compact_metadata: Some(metadata),
                }) => {
                    manually_compacted |= metadata.trigger == Some(CompactTrigger::Manual);
                    if let Some(update) = metadata
                        .post_tokens
                        .and_then(|tokens| self.usage.compacted(tokens))
                    {
                        turn.update(update)?;
                    }
                }
                Line::Assistant(assistant)
                    if assistant.error.is_some() && assistant.parent_tool_use_id.is_none() =>
                {
                    failure = assistant.error;
                }
                Line::RateLimitEvent { rate_limit_info } => rate_limit = Some(rate_limit_info),
                Line::System(System::Status {
                    status,
                    permission_mode,
                }) => {
                    self.update_mode(permission_mode.as_deref(), turn)?;
                    if status.as_deref() == Some("compacting") {
                        turn.update(updates::thought("Compacting the conversation context…"))?;
                    }
                }
                Line::System(System::Init {
                    model,
                    permission_mode,
                    terminal_slash_commands,
                }) => {
                    self.update_mode(permission_mode.as_deref(), turn)?;
                    self.usage.observe_model(model.as_ref());
                    if let Some(update) = terminal_slash_commands
                        .and_then(|names| self.commands.observe_terminal(names))
                    {
                        turn.update(update)?;
                    }
                }
                other => updates.line(other, &self.cwd, |update| turn.update(update))?,
            }
        }
    }

    fn update_mode(&mut self, mode: Option<&str>, turn: &Turn) -> Result<()> {
        if let Some(mode) = mode
            && self.config.observe_mode(mode)
        {
            turn.update(json!({"sessionUpdate": "config_option_update", "configOptions": self.config.options()}))?;
        }
        Ok(())
    }

    async fn permission(
        &mut self,
        turn: &Turn,
        updates: &mut Updates,
        request_id: ClaudeRequestId,
        request: ControlRequest,
    ) -> Result<()> {
        let ControlRequest::CanUseTool {
            tool_name,
            tool_use_id,
            input,
        } = request
        else {
            return self.reply_to_control(request_id, request).await;
        };
        if tool_name == question::TOOL {
            // The pinned CLI streams the native tool-use block separately from its
            // `can_use_tool` callback. A callback must not identify its own question.
            if !updates.questions.take(&tool_use_id) {
                return self
                    .send(&wire::reply(
                        &request_id,
                        json!({
                            "behavior": "deny", "toolUseID": tool_use_id,
                            "message": "This callback does not match a native questionnaire.",
                            "decisionClassification": "user_reject",
                        }),
                    ))
                    .await;
            }
            let answered = if let Some(fields) = question::fields(&input) {
                turn.question(turn.interaction_id(), &fields, true)
                    .await?
                    .filter(|_| !turn.is_cancelled())
                    .map(|answers| question::answered(input, fields, answers))
            } else {
                None
            };
            let response = if let Some(updated_input) = answered {
                // The CLI's description is not itself authority to allow a native tool.
                // Collect the answers separately, then ask for explicit one-time consent.
                let call = updates.permission(
                    &self.cwd,
                    &tool_use_id,
                    question::TOOL,
                    &Value::Null,
                    |update| turn.update(update),
                )?;
                if !tool_permission(turn, call, ("Send answers", "Do not send")).await? {
                    return self.send(&wire::reply(&request_id, json!({
                        "behavior":"deny", "toolUseID":tool_use_id,
                        "message":"The question was cancelled.", "decisionClassification":"user_reject",
                    }))).await;
                }
                json!({"behavior": "allow", "toolUseID": tool_use_id, "updatedInput": updated_input, "decisionClassification": "user_temporary"})
            } else {
                json!({"behavior": "deny", "toolUseID": tool_use_id, "message": "The question was cancelled.", "decisionClassification": "user_reject"})
            };
            return self.send(&wire::reply(&request_id, response)).await;
        }
        let allowed = if turn.is_cancelled() {
            false
        } else {
            let call =
                updates.permission(&self.cwd, &tool_use_id, &tool_name, &input, |update| {
                    turn.update(update)
                })?;
            let labels = if tool_name == updates::EXIT_PLAN_MODE {
                ("Approve plan", "Reject plan")
            } else {
                ("Allow once", "Deny")
            };
            tool_permission(turn, call, labels).await?
        };
        // The selected ACP option is the only grant. CLI descriptions, paths,
        // and suggestions have no effect on the grant or its scope.
        let response = if allowed {
            json!({"behavior": "allow", "toolUseID": tool_use_id, "updatedInput": input, "decisionClassification": "user_temporary"})
        } else {
            json!({"behavior": "deny", "toolUseID": tool_use_id, "message": "Permission denied by the ACP client.", "decisionClassification": "user_reject"})
        };
        self.send(&wire::reply(&request_id, response)).await
    }
}

async fn tool_permission(turn: &Turn, call: Value, (allow, reject): (&str, &str)) -> Result<bool> {
    if turn.is_cancelled() {
        return Ok(false);
    }
    let chosen = turn
        .permission(
            call,
            vec![
                json!({"optionId":"allow_once", "kind":"allow_once", "name":allow}),
                json!({"optionId":"reject_once", "kind":"reject_once", "name":reject}),
            ],
        )
        .await?;
    Ok(chosen.as_deref() == Some("allow_once") && !turn.is_cancelled())
}

enum Event {
    Line(Line),
    McpReply(Value),
}

#[derive(Deserialize)]
struct McpStatus {
    #[serde(default)]
    errors: std::collections::BTreeMap<String, serde::de::IgnoredAny>,
}

enum Reply {
    Accepted(Value),
    Rejected(String),
}

impl Reply {
    fn accepted(self, operation: &str) -> Result<Value> {
        match self {
            Self::Accepted(data) => Ok(data),
            Self::Rejected(detail) => {
                let fallback = || format!("Claude Code refused to {operation}.");
                if needs_login(&detail) {
                    Err(login_error())
                } else {
                    Err(if detail.trim().is_empty() {
                        fallback()
                    } else {
                        detail
                    }
                    .into())
                }
            }
        }
    }

    fn data(self) -> Option<Value> {
        match self {
            Self::Accepted(data) => Some(data),
            Self::Rejected(_) => None,
        }
    }
}

fn channel_error(error: ChannelError) -> Error {
    // A deserialization error can quote a malformed value supplied by the CLI.
    match error.problem {
        Problem::Parse(_) => "Claude Code wrote malformed stream JSON.".into(),
        _ => error.to_string().into(),
    }
}

fn autonomous(result: &TurnResult) -> bool {
    result.origin.as_ref().is_some_and(|origin| {
        matches!(
            origin.kind.as_str(),
            "task-notification" | "peer" | "coordinator" | "observer" | "observer-activity"
        )
    })
}

fn needs_login(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    text.contains("run /login")
        || text.contains("not logged in")
        || text.contains("authentication required")
}

fn login_required(result: &TurnResult) -> bool {
    result
        .result
        .iter()
        .chain(&result.errors)
        .any(|text| needs_login(text))
}

fn login_error() -> Error {
    Error::known(
        "Sign in with `claude auth login` and try again.",
        "auth_required",
    )
}

fn result_error_text(result: &TurnResult) -> Option<&str> {
    result
        .errors
        .iter()
        .map(String::as_str)
        .chain(result.result.as_deref())
        .find(|text| !text.trim().is_empty())
}

fn startup_error(result: &TurnResult) -> Error {
    if let Some(reason) = &result.startup_failure_reason {
        let message =
            result_error_text(result).unwrap_or("Claude Code could not start the session.");
        return Error::agent(
            message,
            ErrorData {
                startup_failure_reason: Some(reason.clone()),
                ..ErrorData::default()
            },
        );
    }
    if login_required(result) {
        login_error()
    } else {
        result_error_text(result)
            .unwrap_or("Claude Code could not start the session. Check its CLI sign-in and whether the session still exists.")
            .into()
    }
}

fn assistant_failure(
    error: AssistantError,
    rate: Option<RateLimit>,
    detail: Option<&str>,
) -> Error {
    let (kind, fallback) = match error {
        AssistantError::AuthenticationFailed => (
            "authentication_failed",
            "Sign in with `claude auth login` and try again.",
        ),
        AssistantError::BillingError => (
            "billing_error",
            "Claude Code reports a billing problem. Check the plan shown by `claude auth status`.",
        ),
        AssistantError::RateLimit => ("rate_limit", "Claude Code reached its rate limit."),
        AssistantError::ServerError => (
            "server_error",
            "Claude Code's service did not finish this turn.",
        ),
        AssistantError::InvalidRequest => ("invalid_request", "Claude Code rejected the request."),
        AssistantError::Unknown => ("provider_error", "Claude Code could not finish the turn."),
    };
    let rate_limit = if error == AssistantError::RateLimit {
        rate.map(|rate| crate::wire::RateLimit {
            status: match rate.status {
                LimitStatus::Allowed => "allowed",
                LimitStatus::AllowedWarning => "allowed_warning",
                LimitStatus::Rejected => "rejected",
                LimitStatus::Other => "unknown",
            }
            .into(),
            resets_at: rate.resets_at.map(|time| time.unix_timestamp()),
            rate_limit_type: rate.rate_limit_type,
        })
    } else {
        None
    };
    Error::agent(
        fallback,
        ErrorData {
            error_kind: Some(kind.to_owned()),
            rate_limit,
            message: detail.map(str::to_owned),
            ..ErrorData::default()
        },
    )
}

fn stop(
    result: &TurnResult,
    failure: Option<AssistantError>,
    rate: Option<RateLimit>,
) -> Result<&'static str> {
    if matches!(
        result.terminal_reason.as_deref(),
        Some("aborted_streaming" | "aborted_tools")
    ) {
        return Ok("cancelled");
    }
    if result.stop_reason.as_deref() == Some("refusal") {
        return Ok("refusal");
    }
    if result.startup_failure_reason.is_some() {
        return Err(startup_error(result));
    }
    if result.is_error && login_required(result) {
        return Err(login_error());
    }
    let limit = match result.subtype.as_str() {
        "error_max_turns" if !result.is_error => return Ok("max_turn_requests"),
        "error_max_turns" => Some((
            "max_turn_requests",
            "Claude Code reached its turn request limit.",
        )),
        "error_max_budget_usd" => Some((
            "budget_exhausted",
            "Claude Code reached its turn spending limit.",
        )),
        "error_max_structured_output_retries" => Some((
            "structured_output_retries",
            "Claude Code reached its structured output retry limit.",
        )),
        "success" | "error_during_execution" => None,
        _ => return Err("Claude Code reported an unknown turn ending.".into()),
    };
    if let Some((kind, message)) = limit {
        return Err(Error::agent(
            message,
            ErrorData {
                error_kind: Some(kind.to_owned()),
                message: result_error_text(result).map(str::to_owned),
                ..ErrorData::default()
            },
        ));
    }
    match result.stop_reason.as_deref() {
        Some("max_tokens") => Ok("max_tokens"),
        Some("max_turn_requests") => Ok("max_turn_requests"),
        _ if result.is_error => Err(assistant_failure(
            failure.unwrap_or(AssistantError::Unknown),
            rate,
            result_error_text(result),
        )),
        _ => Ok("end_turn"),
    }
}

#[cfg(test)]
mod tests;
