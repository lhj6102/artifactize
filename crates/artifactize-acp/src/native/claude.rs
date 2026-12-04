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
mod sessions;
mod updates;
mod usage;

use std::{path::PathBuf, time::Duration};

use artifactize_provider::claude_stream::{
    self as wire, AssistantError, Channel, ChannelError, ClaudeRequestId, CompactTrigger,
    ControlRequest, ControlResponse, Line, System, TurnResult,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    process::{ChildStdin, ChildStdout},
    time::{Instant, sleep, timeout, timeout_at},
};

use self::{
    commands::Commands,
    config::Config,
    updates::{Plans, Updates},
    usage::ContextUsage,
};
pub(super) use self::{live::fork_live, sessions::list};
use super::{Context, Driver, Notifier, Result, SessionInfo, Turn};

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
    channel: Channel<ChildStdout, ChildStdin>,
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
    async fn open(context: &Context, resume: Option<&str>) -> Result<(Self, SessionInfo)> {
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
        let history = if let Some(id) = resume.filter(|_| context.replay()) {
            let (cwd, id) = (session.cwd.clone(), id.to_owned());
            crate::task::blocking(move || sessions::replay(&cwd, &id))
                .await
                .map_err(|_| "Claude Code replay stopped unexpectedly.")??
        } else {
            Vec::new()
        };
        let info = SessionInfo {
            config: session.config.options(),
            history,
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
                        response: ControlResponse::Error { request_id, .. },
                    } if request_id.as_str() == id => return Ok(Reply::Rejected),
                    Line::ControlRequest {
                        request_id,
                        request,
                    } => {
                        self.reply_to_control(request_id, request).await?;
                    }
                    Line::Result(result) if result.is_error && !autonomous(&result) => {
                        return Err(startup_error(result));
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
                    let ending = if turn.is_cancelled() {
                        Ok("cancelled")
                    } else {
                        stop(&result).map_err(|error| failure.map_or(error, str::to_owned))
                    };
                    updates.finish(ending.as_ref().copied().unwrap_or("failed"), |update| {
                        turn.update(update)
                    })?;
                    // A CLI-local command can finish at its result without an echo
                    // or any assistant message. Chat still needs an answer chunk.
                    if prompt.is_command && ending == Ok("end_turn") {
                        let text = result
                            .result
                            .as_deref()
                            .filter(|text| !text.trim().is_empty());
                        let fallback = if manually_compacted {
                            "Context compacted."
                        } else {
                            "Command completed."
                        };
                        updates.fallback_answer(text.unwrap_or(fallback), |update| {
                            turn.update(update)
                        })?;
                    }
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
                _ if turn.is_cancelled() => {}
                Line::Assistant(assistant)
                    if assistant.error.is_some() && assistant.parent_tool_use_id.is_none() =>
                {
                    failure = assistant.error.and_then(assistant_failure);
                }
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
        let selection =
            if turn.is_cancelled() {
                None
            } else {
                let call =
                    updates.permission(&self.cwd, &tool_use_id, &tool_name, &input, |update| {
                        turn.update(update)
                    })?;
                turn.permission(call, vec![
                json!({"optionId": "allow_once", "kind": "allow_once", "name": "Allow once"}),
                json!({"optionId": "reject_once", "kind": "reject_once", "name": "Deny"}),
            ]).await?
            };
        // The selected ACP option is the only grant. CLI descriptions, paths,
        // and suggestions have no effect on the grant or its scope.
        let response = if selection.as_deref() == Some("allow_once") && !turn.is_cancelled() {
            json!({"behavior": "allow", "toolUseID": tool_use_id, "updatedInput": input, "decisionClassification": "user_temporary"})
        } else {
            json!({"behavior": "deny", "toolUseID": tool_use_id, "message": "Permission denied by the ACP client.", "decisionClassification": "user_reject"})
        };
        self.send(&wire::reply(&request_id, response)).await
    }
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
    Rejected,
}

impl Reply {
    fn accepted(self, operation: &str) -> Result<Value> {
        match self {
            Self::Accepted(data) => Ok(data),
            Self::Rejected => Err(format!("Claude Code refused to {operation}.")),
        }
    }

    fn data(self) -> Option<Value> {
        match self {
            Self::Accepted(data) => Some(data),
            Self::Rejected => None,
        }
    }
}

fn channel_error(error: ChannelError) -> String {
    // A deserialization error can quote a malformed value supplied by the CLI.
    match error {
        ChannelError::Parse(_) => "Claude Code wrote malformed stream JSON.".into(),
        other => other.to_string(),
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

fn login_required(result: &TurnResult) -> bool {
    result
        .result
        .iter()
        .chain(&result.errors)
        .any(|text| text.to_ascii_lowercase().contains("run /login"))
}

fn startup_error(result: TurnResult) -> String {
    if login_required(&result) { "Sign in with `claude auth login` and open the session again." }
    else { "Claude Code could not start the session. Check its CLI sign-in and whether the session still exists." }.into()
}

fn assistant_failure(error: AssistantError) -> Option<&'static str> {
    match error {
        AssistantError::AuthenticationFailed => {
            Some("Sign in with `claude auth login` and try again.")
        }
        AssistantError::BillingError => Some(
            "Claude Code reports a billing problem. Check the plan shown by `claude auth status`.",
        ),
        AssistantError::RateLimit => Some("Claude Code reached its subscription limit."),
        AssistantError::ServerError => Some("Claude Code's service did not finish this turn."),
        AssistantError::InvalidRequest | AssistantError::Unknown => None,
    }
}

fn stop(result: &TurnResult) -> Result<&'static str> {
    if matches!(
        result.terminal_reason.as_deref(),
        Some("aborted_streaming" | "aborted_tools")
    ) {
        return Ok("cancelled");
    }
    if result.stop_reason.as_deref() == Some("refusal") {
        return Ok("refusal");
    }
    if login_required(result) && result.is_error {
        return Err("Sign in with `claude auth login` and try again.".into());
    }
    if matches!(
        result.subtype.as_str(),
        "success" | "error_during_execution"
    ) && result.stop_reason.as_deref() == Some("max_tokens")
    {
        return Ok("max_tokens");
    }
    if result.is_error {
        return Err("Claude Code could not finish the turn.".into());
    }
    Ok(match result.subtype.as_str() {
        "success" | "error_during_execution" => "end_turn",
        "error_max_turns" | "error_max_budget_usd" | "error_max_structured_output_retries" => {
            "max_turn_requests"
        }
        _ => return Err("Claude Code reported an unknown turn ending.".into()),
    })
}

#[cfg(test)]
mod tests;
