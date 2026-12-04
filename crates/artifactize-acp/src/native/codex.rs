//! Codex app-server to ACP v1. Adapted from agentclientprotocol/codex-acp at
//! dc65c0e2fb02d43ab98cb34dbb15c6cbff255c56 (Apache-2.0; Copyright 2025 JetBrains s.r.o.).
//! Artifactize owns process admission and the workspace, not this protocol translation.

use std::{
    collections::{HashSet, VecDeque},
    future::{Future, pending},
    path::Path,
    pin::Pin,
};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    process::{ChildStdin, ChildStdout},
    time::{Instant, sleep_until, timeout, timeout_at},
};

use super::{CliIo, Context, Driver, Result, SavedSession, SessionInfo, Turn};
use crate::wire::{
    CONFIG_TIMEOUT, LINE_BYTES, MAX_PENDING_PERMISSIONS, PROMPT_CANCEL_GRACE, TURN_DISPLAY_EVENTS,
};

mod approval;
mod events;
pub(super) mod mode;
mod question;
mod rpc;
mod session;

use approval::Request;
use events::{Completed, Events, NativeTurn, TurnStatus};
use rpc::{Frame, Id, Rpc};
use session::Session;

pub(super) type AppServer = Rpc<ChildStdout, ChildStdin>;

pub(super) async fn connect(io: CliIo) -> Result<AppServer> {
    let mut rpc = Rpc::new(io.stdout, io.stdin);
    rpc.initialize().await?;
    Ok(rpc)
}

pub(super) async fn connect_shared(
    io: crate::platform::codex_daemon::SharedIo,
) -> Result<AppServer> {
    let mut rpc = Rpc::shared_socket(io).await?;
    rpc.initialize().await?;
    Ok(rpc)
}

pub(super) async fn list(
    cwd: &Path,
    rpc: &mut AppServer,
    cursor: Option<&str>,
) -> Result<(Vec<SavedSession>, Option<String>)> {
    session::list(cwd, rpc, cursor).await
}

pub(super) async fn replay(
    cwd: &Path,
    rpc: &mut AppServer,
    id: &str,
) -> Result<super::replay::Replay> {
    session::replay(rpc, id, cwd).await
}

pub(super) struct Codex {
    rpc: Option<AppServer>,
    session: Session,
}

impl Driver for Codex {
    async fn open(context: &Context, resume: Option<&str>) -> Result<(Self, SessionInfo)> {
        let mut rpc = context.take_codex()?;
        let session = Session::open(&mut rpc, context, resume).await?;
        let info = SessionInfo {
            config: session.config(),
        };
        Ok((
            Self {
                rpc: Some(rpc),
                session,
            },
            info,
        ))
    }

    fn session_id(&self) -> &str {
        &self.session.id
    }

    async fn set_config(&mut self, id: &str, value: &str) -> Result<Vec<Value>> {
        self.session.set(id, value)
    }

    async fn prompt(&mut self, blocks: Vec<Value>, turn: &Turn) -> Result<&'static str> {
        if turn.is_cancelled() {
            return Ok("cancelled");
        }
        let params = self.session.turn_params(session::inputs(blocks)?)?;
        let rpc = self
            .rpc
            .as_mut()
            .ok_or("Codex app-server is no longer connected.")?;
        if rpc.shared() {
            self.session.ensure_idle(rpc).await?;
            if turn.is_cancelled() {
                return Ok("cancelled");
            }
        }
        let result = run(rpc, &self.session.id, params, turn).await;
        if result.is_err() {
            // Never reuse a stream on which an interrupted or failed request may still be live.
            self.rpc = None;
        }
        result
    }
}

#[derive(Deserialize)]
struct Started {
    turn: TurnId,
}

#[derive(Deserialize)]
struct TurnId {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Resolved {
    thread_id: String,
    request_id: Id,
}

struct Beginning {
    id: String,
    queued: VecDeque<Frame>,
    cancel_by: Option<Instant>,
}

async fn begin<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    rpc: &mut Rpc<R, W>,
    params: Value,
    turn: &Turn,
) -> Result<Beginning> {
    let id = timeout(CONFIG_TIMEOUT, rpc.send("turn/start", params))
        .await
        .map_err(|_| "Codex app-server did not accept the turn in time.")??;
    let start_by = Instant::now() + CONFIG_TIMEOUT;
    let mut cancel_by = None;
    let mut queued = VecDeque::new();
    let mut bytes = 0;
    loop {
        let (frame, size) = tokio::select! {
            biased;
            _ = turn.cancelled(), if cancel_by.is_none() => {
                cancel_by = Some(Instant::now() + PROMPT_CANCEL_GRACE);
                continue;
            }
            _ = sleep_until(cancel_by.map_or(start_by, |cancel_by: Instant| cancel_by.min(start_by))) => {
                return Err("Codex app-server did not start the turn in time.".into());
            }
            frame = rpc.receive() => frame?,
        };
        match frame {
            Frame::Reply(reply, result) if reply == id => {
                let started: Started = rpc::decode("turn/start", result)?;
                return Ok(Beginning {
                    id: started.turn.id,
                    queued,
                    cancel_by,
                });
            }
            Frame::Request(..) | Frame::Event(..) => {
                // Some server versions emit events before the turn/start response. Keep the
                // order, but do not publish an event or grant permission until we have its turn ID.
                bytes += size as u64;
                if bytes > LINE_BYTES || queued.len() >= TURN_DISPLAY_EVENTS {
                    return Err(
                        "Codex app-server sent too many events before starting the turn.".into(),
                    );
                }
                queued.push_back(frame);
            }
            _ => {}
        }
    }
}

type Response<'a> = Pin<Box<dyn Future<Output = Value> + Send + 'a>>;

struct Pending<'a> {
    id: Id,
    cancelled: Value,
    response: Response<'a>,
    question: Option<u64>,
    expires: Option<Instant>,
}

impl<'a> Pending<'a> {
    fn permission(id: Id, request: Request, turn: &'a Turn) -> Self {
        let cancelled = request.answer(None);
        let response = Box::pin(async move {
            let (call, options) = request.offer();
            let selection = turn.permission(call, options).await.ok().flatten();
            request.answer(selection.as_deref().filter(|_| !turn.is_cancelled()))
        });
        Self {
            id,
            cancelled,
            response,
            question: None,
            expires: None,
        }
    }

    fn question(id: Id, request: question::Input, turn: &'a Turn) -> Self {
        let question_id = turn.interaction_id();
        let expires = request.expires_at();
        let cancelled = request.answer(None);
        let response = Box::pin(async move {
            let fields = request.fields();
            let answers = turn
                .question(question_id, &fields, request.is_blocking.unwrap_or(true))
                .await
                .ok()
                .flatten()
                .filter(|_| !turn.is_cancelled());
            request.answer(answers)
        });
        Self {
            id,
            cancelled,
            response,
            question: Some(question_id),
            expires,
        }
    }

    fn withdraw(&self, turn: &Turn) -> Result<()> {
        if let Some(id) = self.question {
            turn.withdraw_question(id)?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Active<'a> {
    events: Events,
    seen: HashSet<Id>,
    pending: Vec<Pending<'a>>,
    error: Option<events::TurnError>,
}

impl Active<'_> {
    async fn response(&mut self) -> (Id, Value) {
        // Expose one question or permission at a time without blocking native
        // notifications, cancellations, or other native requests.
        let response = self.pending[0].response.as_mut().await;
        (self.pending.remove(0).id, response)
    }
}

async fn run<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    rpc: &mut Rpc<R, W>,
    thread: &str,
    params: Value,
    turn: &Turn,
) -> Result<&'static str> {
    let policy = McpReview::for_turn(&params);
    let beginning = begin(rpc, params, turn).await?;
    let mut active = Active::default();
    let result = drive(rpc, thread, turn, beginning, &mut active, policy).await;
    if result.is_err() {
        let status = if turn.is_cancelled() {
            "cancelled"
        } else {
            "failed"
        };
        for update in active.events.open_tools(status) {
            turn.update(update)?;
        }
    }
    result
}

async fn drive<'a, R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    rpc: &mut Rpc<R, W>,
    thread: &str,
    turn: &'a Turn,
    Beginning {
        id,
        mut queued,
        mut cancel_by,
    }: Beginning,
    active: &mut Active<'a>,
    mcp_review: McpReview,
) -> Result<&'static str> {
    let mut interrupted = None;
    loop {
        if turn.is_cancelled() && interrupted.is_none() {
            let deadline = *cancel_by.get_or_insert_with(|| Instant::now() + PROMPT_CANCEL_GRACE);
            // Ignore pending client replies after stop, including one already queued locally.
            interrupted = Some(
                timeout_at(
                    deadline,
                    rpc.send(
                        "turn/interrupt",
                        json!({
                            "threadId": thread, "turnId": id,
                        }),
                    ),
                )
                .await
                .map_err(|_| "Could not interrupt Codex app-server in time.")??,
            );
            for entry in active.pending.drain(..) {
                bounded_reply(rpc, entry.id, entry.cancelled, cancel_by).await?;
            }
        }
        let expiry = active
            .pending
            .iter()
            .filter_map(|entry| entry.expires)
            .min();
        if expiry.is_some_and(|expiry| expiry <= Instant::now()) {
            let mut index = 0;
            while index < active.pending.len() {
                if active.pending[index]
                    .expires
                    .is_some_and(|expiry| expiry <= Instant::now())
                {
                    let entry = active.pending.remove(index);
                    entry.withdraw(turn)?;
                    bounded_reply(rpc, entry.id, entry.cancelled, cancel_by).await?;
                } else {
                    index += 1;
                }
            }
        }
        let expiry = active
            .pending
            .iter()
            .filter_map(|entry| entry.expires)
            .min();
        let frame = if let Some(frame) = queued.pop_front() {
            frame
        } else {
            tokio::select! {
                biased;
                _ = turn.cancelled(), if interrupted.is_none() => continue,
                _ = deadline(cancel_by) => break Err("Codex app-server did not stop the turn in time.".into()),
                frame = rpc.receive() => frame?.0,
                _ = deadline(expiry), if expiry.is_some() => continue,
                response = active.response(), if !active.pending.is_empty() => {
                    let (id, response) = response;
                    bounded_reply(rpc, id, response, cancel_by).await?;
                    continue;
                }
            }
        };
        match frame {
            Frame::Request(rpc_id, method, params) => {
                if rpc.shared()
                    && (params["threadId"].as_str() != Some(thread)
                        || params["turnId"].as_str() != Some(&id))
                {
                    continue;
                }
                if active.seen.contains(&rpc_id) {
                    continue;
                }
                if active.seen.len() >= TURN_DISPLAY_EVENTS {
                    break Err("Codex app-server sent too many requests in one turn.".into());
                }
                active.seen.insert(rpc_id.clone());
                let in_scope = params["threadId"].as_str() == Some(thread)
                    && params["turnId"].as_str() == Some(&id);
                if turn.is_cancelled()
                    || !in_scope
                    || active.pending.len() >= MAX_PENDING_PERMISSIONS
                {
                    timeout_at(write_by(cancel_by), rpc.decline(rpc_id, &method))
                        .await
                        .map_err(|_| "Could not decline a Codex request in time.")??;
                    continue;
                }
                match method.as_str() {
                    question::METHOD => match question::Input::parse(params, thread, &id) {
                        Some(input) if input.is_legacy_approval() => {
                            if mcp_review == McpReview::User
                                && let Some(request) = Request::legacy_mcp(input)
                            {
                                active
                                    .pending
                                    .push(Pending::permission(rpc_id, request, turn));
                            } else {
                                bounded_reply(rpc, rpc_id, json!({"answers": {}}), cancel_by)
                                    .await?;
                            }
                        }
                        Some(input) => active.pending.push(Pending::question(rpc_id, input, turn)),
                        None => {
                            bounded_reply(rpc, rpc_id, json!({"answers": {}}), cancel_by).await?
                        }
                    },
                    approval::MCP => match Request::mcp(&params, &rpc_id) {
                        Some(request) if mcp_review == McpReview::User => {
                            active
                                .pending
                                .push(Pending::permission(rpc_id, request, turn));
                        }
                        request => {
                            // Guardian runs inside Codex, before app-server sends this
                            // request. A client cannot transfer a user callback to it.
                            let meta = if request.is_some() {
                                json!({"codex_approval_cancellation_reason": "non_interactive"})
                            } else {
                                Value::Null
                            };
                            bounded_reply(
                                rpc,
                                rpc_id,
                                approval::mcp_reply("cancel", meta),
                                cancel_by,
                            )
                            .await?;
                        }
                    },
                    _ => {
                        if let Some(request) =
                            Request::parse(&method, params, thread, &id, &active.events)
                        {
                            active
                                .pending
                                .push(Pending::permission(rpc_id, request, turn));
                        } else {
                            timeout_at(write_by(cancel_by), rpc.decline(rpc_id, &method))
                                .await
                                .map_err(|_| "Could not decline a Codex request in time.")??;
                        }
                    }
                }
            }
            Frame::Event(method, params) if method == "serverRequest/resolved" => {
                let resolved: Resolved = rpc::payload(params)?;
                if resolved.thread_id == thread
                    && let Some(index) = active
                        .pending
                        .iter()
                        .position(|entry| entry.id == resolved.request_id)
                {
                    active.pending.remove(index).withdraw(turn)?;
                }
            }
            Frame::Event(method, params) if method == "turn/completed" => {
                let completed: Completed = rpc::payload(params)?;
                if completed.thread_id != thread || completed.turn.id != id {
                    continue;
                }
                break finish(active, completed.turn, turn);
            }
            Frame::Event(method, params) if method == "thread/closed" => {
                if params.get("threadId").and_then(Value::as_str) == Some(thread) {
                    break Err("Codex app-server closed the active thread.".into());
                }
            }
            Frame::Event(method, params) if method == "error" => {
                let error: TurnErrorNotice = rpc::payload(params)?;
                if error.thread_id == thread && error.turn_id == id && !error.will_retry {
                    active.error = Some(error.error);
                }
            }
            Frame::Event(method, params) => {
                if let Some(update) = active.events.notification(&method, params, thread, &id)? {
                    turn.update(update)?;
                }
            }
            Frame::Reply(reply, result) if Some(reply) == interrupted => {
                let _: Value = rpc::decode("turn/interrupt", result)?;
            }
            _ => {}
        }
    }
}

#[derive(PartialEq, Eq)]
enum McpReview {
    User,
    Codex,
}

impl McpReview {
    fn for_turn(params: &Value) -> Self {
        if matches!(
            params["approvalsReviewer"].as_str(),
            Some("auto_review" | "guardian_subagent")
        ) || params["approvalPolicy"] == "never"
        {
            Self::Codex
        } else {
            Self::User
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TurnErrorNotice {
    thread_id: String,
    turn_id: String,
    will_retry: bool,
    error: events::TurnError,
}

fn finish(active: &mut Active<'_>, native: NativeTurn, turn: &Turn) -> Result<&'static str> {
    active.pending.clear();
    for item in &native.items {
        if let Some(update) = active.events.completed(item) {
            turn.update(update)?;
        }
    }
    let (status, result) = match native.status {
        _ if turn.is_cancelled() => ("cancelled", Ok("cancelled")),
        TurnStatus::Completed => ("failed", Ok("end_turn")),
        TurnStatus::Interrupted => ("cancelled", Ok("cancelled")),
        TurnStatus::Failed => (
            "failed",
            Err(native.error.or_else(|| active.error.take()).map_or_else(
                || "Codex reported a failed turn.".into(),
                crate::native::Error::from,
            )),
        ),
        TurnStatus::InProgress => (
            "failed",
            Err("Codex completed a turn without a terminal status.".into()),
        ),
    };
    for update in active.events.open_tools(status) {
        turn.update(update)?;
    }
    result
}

async fn deadline(at: Option<Instant>) {
    if let Some(at) = at {
        sleep_until(at).await;
    } else {
        pending::<()>().await;
    }
}

fn write_by(cancel_by: Option<Instant>) -> Instant {
    cancel_by.unwrap_or_else(|| Instant::now() + CONFIG_TIMEOUT)
}

async fn bounded_reply<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    rpc: &mut Rpc<R, W>,
    id: Id,
    reply: Value,
    cancel_by: Option<Instant>,
) -> Result<()> {
    timeout_at(write_by(cancel_by), rpc.reply(id, reply))
        .await
        .map_err(|_| "Could not answer a Codex request in time.")??;
    Ok(())
}

#[cfg(test)]
mod tests;
