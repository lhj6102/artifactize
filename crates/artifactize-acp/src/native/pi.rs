//! Native Pi ACP bridge, adapted from `svkozak/pi-acp` at
//! 41fb17a54f4599a0ca4723887cce0f40aaea325a (https://github.com/svkozak/pi-acp).
//!
//! MIT License
//!
//! Copyright (c) 2025 Sergii Kozak
//!
//! Permission is hereby granted, free of charge, to any person obtaining a copy
//! of this software and associated documentation files (the "Software"), to deal
//! in the Software without restriction, including without limitation the rights
//! to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
//! copies of the Software, and to permit persons to whom the Software is
//! furnished to do so, subject to the following conditions:
//!
//! The above copyright notice and this permission notice shall be included in all
//! copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
//! AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
//! LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
//! OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
//! SOFTWARE.

mod commands;
mod conversation;
mod permission;
mod plugins;
mod rpc;
mod session;
mod store;

use std::{
    collections::VecDeque,
    future::{Future, pending},
    path::PathBuf,
    pin::Pin,
};

use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Value, json};

use super::{Context, Driver, Notifier, Result, SessionInfo, Turn};
use conversation::{Conversation, Event, Message, Stop};
use permission::PermissionRequest;
pub(super) use plugins::stage as stage_plugins;
use rpc::{Command, Frame, Rpc};
use session::{Settings, State};
pub(super) use store::{list, replay};

pub(super) struct Pi {
    rpc: Rpc,
    cwd: PathBuf,
    session_id: String,
    title: Option<String>,
    settings: Settings,
}

#[derive(Deserialize)]
struct SessionSwitch {
    cancelled: bool,
}

impl Driver for Pi {
    async fn open(context: &Context, resume: Option<&str>) -> Result<(Self, SessionInfo)> {
        let io = context.take_io()?;
        let mut rpc = Rpc::new(io.stdin, io.stdout);
        let cwd = context.cwd().to_owned();
        let mut registered = false;
        let mut state: State = rpc
            .request_observing(Command::GetState, json!({}), |request| {
                registered |= request.notice().as_deref() == Some(plugins::REGISTERED);
            })
            .await?;
        if !context.mcp_servers().is_empty() && !registered {
            return Err(plugins::UNAVAILABLE.into());
        }
        if let Some(id) = resume {
            let file = state.session_file.take();
            let (wanted, workspace) = (id.to_owned(), cwd.clone());
            let path = crate::task::blocking(move || {
                store::resume_session(file.as_deref(), &workspace, &wanted)
            })
            .await
            .map_err(|_| "Pi session discovery stopped unexpectedly.")??;
            let path = crate::platform::os_unicode(path.as_os_str())
                .ok_or("Pi RPC session paths must be Unicode.")?;
            let switched: SessionSwitch = rpc
                .request(Command::SwitchSession, json!({"sessionPath":path}))
                .await?;
            if switched.cancelled {
                return Err("Pi declined to resume this session.".into());
            }
            state = rpc.request(Command::GetState, json!({})).await?;
            if state.session_id != id {
                return Err("Pi resumed a different session.".into());
            }
        }
        let session_id = state.session_id.clone();
        if session_id.is_empty() {
            return Err("Pi did not return a session ID.".into());
        }
        let title = state.session_name.take();
        let settings = Settings::read(&mut rpc, state).await?;
        let config = settings.as_config();
        Ok((
            Self {
                rpc,
                cwd,
                session_id,
                title,
                settings,
            },
            SessionInfo { config },
        ))
    }

    fn session_id(&self) -> &str {
        &self.session_id
    }

    async fn opened(&mut self, notifier: &Notifier) -> Result<()> {
        notifier
            .update(commands::available(&mut self.rpc).await)
            .await?;
        if let Some(update) = session::read_usage(&mut self.rpc, drop).await {
            notifier.update(update).await?;
        }
        if let Some(title) = self.title.clone() {
            notifier.update(conversation::title_update(title)).await?;
        }
        Ok(())
    }

    async fn prompt(&mut self, blocks: Vec<Value>, turn: &Turn) -> Result<&'static str> {
        if turn.is_cancelled() {
            return Ok("cancelled");
        }
        if let Some((command, args)) = commands::Builtin::invocation(&blocks) {
            super::check_command_content(&blocks)?;
            return self.run_builtin(command, args, turn).await;
        }
        let fields = conversation::prompt(blocks)?;
        let id = self.rpc.start(Command::Prompt, fields).await?;
        let mut exchange = Exchange::default();
        let mut conversation = Conversation::default();
        let mut waiting: Option<PendingPermission<'_>> = None;
        let mut queued = VecDeque::new();
        loop {
            if let Some(result) = exchange.result() {
                if let Some(dialog) = waiting.take() {
                    self.cancel_dialog(dialog.request).await?;
                }
                while let Some(dialog) = queued.pop_front() {
                    self.cancel_dialog(dialog).await?;
                }
                let cancelled = matches!(result, Ok("cancelled"));
                for update in conversation.close_calls(cancelled) {
                    turn.update(update)?;
                }
                self.publish_usage(turn).await;
                return result;
            }
            tokio::select! {
                biased;
                () = turn.cancelled(), if exchange.abort.is_none() => {
                    if let Some(dialog) = waiting.take() { self.cancel_dialog(dialog.request).await?; }
                    while let Some(dialog) = queued.pop_front() { self.cancel_dialog(dialog).await?; }
                    exchange.abort = Some(self.abort(exchange.acknowledged()).await?);
                }
                decision = next_decision(&mut waiting) => {
                    let dialog = waiting.take().expect("only a pending Pi dialog can complete");
                    if let Some(reply) = dialog.request.response(decision?.as_deref()) {
                        self.rpc.send(reply).await?;
                    }
                    waiting = queued.pop_front().map(|dialog| PendingPermission::new(dialog, turn));
                }
                frame = self.rpc.read() => match frame? {
                    Frame::Response(reply) if reply.matches(&id, Command::Prompt) => {
                        exchange.ack = Some(reply.data::<Option<PromptReply>>());
                        if exchange.abort.as_ref().is_some_and(|abort| !abort.after_ack && abort.finished) {
                            exchange.abort = Some(self.abort(true).await?);
                        }
                    }
                    Frame::Response(reply) if exchange.abort.as_ref().is_some_and(|abort| reply.matches(&abort.id, Command::Abort)) => {
                        reply.data::<IgnoredAny>()?;
                        let acknowledged = exchange.acknowledged();
                        let abort = exchange.abort.as_mut().expect("a matching Pi abort exists");
                        if !abort.after_ack && acknowledged {
                            exchange.abort = Some(self.abort(true).await?);
                        } else {
                            abort.finished = true;
                        }
                    }
                    Frame::ExtensionUiRequest(dialog) => {
                        if exchange.abort.is_some() {
                            self.cancel_dialog(dialog).await?;
                        } else if dialog.is_decision() {
                            if waiting.is_some() { queued.push_back(dialog); } else { waiting = Some(PendingPermission::new(dialog, turn)); }
                        } else {
                            if let Some(text) = dialog.notice() { turn.update(conversation::text_chunk("agent_message_chunk", text))?; }
                            self.cancel_dialog(dialog).await?;
                        }
                    }
                    Frame::Event(Event::AgentSettled { aborted }) => exchange.settled = Some(aborted),
                    Frame::Event(Event::AgentEnd { messages }) => exchange.stop = native_stop(messages),
                    Frame::Event(event) => {
                        if let Event::SessionInfoChanged { name: Some(ref name) } = event {
                            self.title = Some(name.clone());
                        }
                        if let Some(update) = conversation.event(event, &self.cwd) { turn.update(update)?; }
                    }
                    _ => {},
                }
            }
        }
    }

    async fn set_config(&mut self, id: &str, value: &str) -> Result<Vec<Value>> {
        match id {
            session::MODEL => {
                let model = self
                    .settings
                    .model(value)
                    .ok_or("Pi does not offer this model.")?;
                self.rpc
                    .request::<IgnoredAny>(
                        Command::SetModel,
                        json!({"provider":model.provider, "modelId":model.id}),
                    )
                    .await?;
            }
            session::THINKING => {
                if !self.settings.supports_level(value) {
                    return Err(
                        "Pi does not offer this reasoning level for the current model.".into(),
                    );
                }
                self.rpc
                    .request::<IgnoredAny>(Command::SetThinkingLevel, json!({"level":value}))
                    .await?;
            }
            _ => return Err("Unknown Pi configuration option.".into()),
        }
        let state = self.rpc.request(Command::GetState, json!({})).await?;
        self.settings = Settings::read(&mut self.rpc, state).await?;
        Ok(self.settings.as_config())
    }
}

impl Pi {
    async fn publish_usage(&mut self, turn: &Turn) {
        let title = &mut self.title;
        let usage = session::read_usage(&mut self.rpc, |event| {
            if let Event::SessionInfoChanged { name: Some(name) } = event {
                *title = Some(name.clone());
                let _ = turn.update(conversation::title_update(name));
            }
        })
        .await;
        if let Some(update) = usage {
            let _ = turn.update(update);
        }
    }

    async fn abort(&mut self, after_ack: bool) -> Result<Abort> {
        let id = self.rpc.start(Command::Abort, json!({})).await?;
        Ok(Abort {
            id,
            after_ack,
            finished: false,
        })
    }

    async fn cancel_dialog(&mut self, dialog: PermissionRequest) -> Result<()> {
        if let Some(reply) = dialog.cancel() {
            self.rpc.send(reply).await?;
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct PromptReply {
    disposition: Option<Disposition>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Disposition {
    Handled,
    #[serde(other)]
    Other,
}

struct Abort {
    id: String,
    after_ack: bool,
    finished: bool,
}

#[derive(Default)]
struct Exchange {
    ack: Option<Result<Option<PromptReply>>>,
    abort: Option<Abort>,
    settled: Option<bool>,
    stop: Option<Result<&'static str>>,
}

impl Exchange {
    fn acknowledged(&self) -> bool {
        self.ack.is_some()
    }

    fn result(&mut self) -> Option<Result<&'static str>> {
        let ack = self.ack.as_ref()?;
        let handled = matches!(
            ack,
            Ok(Some(PromptReply {
                disposition: Some(Disposition::Handled)
            }))
        );
        if let Some(abort) = &self.abort {
            // An abort acknowledgement alone does not end an accepted model turn; final
            // text and tool changes can still precede the native settled barrier.
            return (abort.after_ack
                && abort.finished
                && (handled || ack.is_err() || self.settled.is_some()))
            .then_some(Ok("cancelled"));
        }
        if let Err(error) = ack {
            return Some(Err(error.clone()));
        }
        if handled {
            return Some(Ok("end_turn"));
        }
        // A prompt reply only acknowledges acceptance. `turn_end` and `agent_end` can occur
        // during tool calls, retries or compaction; `agent_settled` is Pi's terminal barrier.
        let aborted = self.settled?;
        Some(if aborted {
            Ok("cancelled")
        } else {
            self.stop.take().unwrap_or(Ok("end_turn"))
        })
    }
}

fn native_stop(messages: Vec<Message>) -> Option<Result<&'static str>> {
    messages.into_iter().rev().find_map(|message| {
        let Message::Assistant {
            stop_reason,
            error_message,
            ..
        } = message
        else {
            return None;
        };
        Some(match stop_reason {
            Some(Stop::Aborted) => Ok("cancelled"),
            Some(Stop::Length) => Ok("max_tokens"),
            Some(Stop::Error) => Err(pi_error(
                error_message.unwrap_or_else(|| "Pi's model request failed.".into()),
            )),
            _ => Ok("end_turn"),
        })
    })
}

fn pi_error(message: String) -> super::Error {
    let kind = match crate::Problem::classify_text("Pi", "", &message) {
        Some(crate::Problem::SignedOut { .. }) => "auth_required",
        Some(crate::Problem::Quota { .. }) => "quota_exhausted",
        Some(crate::Problem::RateLimit { .. }) => "rate_limit",
        _ => return message.into(),
    };
    super::Error::known(message, kind)
}

type Decision<'a> = Pin<Box<dyn Future<Output = Result<Option<String>>> + Send + 'a>>;

struct PendingPermission<'a> {
    request: PermissionRequest,
    reply: Decision<'a>,
}

impl<'a> PendingPermission<'a> {
    fn new(request: PermissionRequest, turn: &'a Turn) -> Self {
        let (call, options) = request
            .card()
            .expect("only confirm and nonempty select make permission cards");
        Self {
            request,
            reply: Box::pin(turn.permission(call, options)),
        }
    }
}

async fn next_decision(
    pending_permission: &mut Option<PendingPermission<'_>>,
) -> Result<Option<String>> {
    match pending_permission {
        Some(permit) => permit.reply.as_mut().await,
        None => pending().await,
    }
}

#[cfg(test)]
mod tests;
