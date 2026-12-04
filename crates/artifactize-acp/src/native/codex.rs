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

type Selection<'a> = Pin<Box<dyn Future<Output = Result<Option<String>>> + Send + 'a>>;

struct Pending<'a> {
    id: Id,
    request: Request,
    selected: Selection<'a>,
}

#[derive(Default)]
struct Active<'a> {
    events: Events,
    seen: HashSet<Id>,
    permissions: Vec<Pending<'a>>,
    error: Option<events::TurnError>,
}

impl<'a> Active<'a> {
    async fn selected(&mut self) -> (Pending<'a>, Option<String>) {
        // The ACP bridge exposes one permission at a time. Keep receiving Codex
        // events while a person is deciding, but never replace their pending request.
        let selection = self.permissions[0].selected.as_mut().await.ok().flatten();
        (self.permissions.remove(0), selection)
    }
}

async fn run<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    rpc: &mut Rpc<R, W>,
    thread: &str,
    params: Value,
    turn: &Turn,
) -> Result<&'static str> {
    let beginning = begin(rpc, params, turn).await?;
    let mut active = Active::default();
    let result = drive(rpc, thread, turn, beginning, &mut active).await;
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
) -> Result<&'static str> {
    let mut interrupted = None;
    loop {
        if turn.is_cancelled() && interrupted.is_none() {
            let deadline = *cancel_by.get_or_insert_with(|| Instant::now() + PROMPT_CANCEL_GRACE);
            // Ignore pending client replies after stop, including one already queued locally.
            active.permissions.clear();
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
        }
        let frame = if let Some(frame) = queued.pop_front() {
            frame
        } else {
            tokio::select! {
                biased;
                _ = turn.cancelled(), if interrupted.is_none() => continue,
                _ = deadline(cancel_by) => break Err("Codex app-server did not stop the turn in time.".into()),
                frame = rpc.receive() => frame?.0,
                selection = active.selected(), if !active.permissions.is_empty() => {
                    let (permission, selection) = selection;
                    let selection = selection.as_deref().filter(|_| !turn.is_cancelled());
                    bounded_reply(rpc, permission.id, permission.request.answer(selection), cancel_by).await?;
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
                let request = (!turn.is_cancelled()
                    && active.permissions.len() < MAX_PENDING_PERMISSIONS)
                    .then(|| Request::parse(&method, params, thread, &id, &active.events))
                    .flatten();
                if let Some(request) = request {
                    let (tool_call, options) = request.offer();
                    active.permissions.push(Pending {
                        id: rpc_id,
                        request,
                        selected: Box::pin(turn.permission(tool_call, options)),
                    });
                } else {
                    timeout_at(write_by(cancel_by), rpc.decline(rpc_id, &method))
                        .await
                        .map_err(|_| "Could not decline a Codex request in time.")??;
                }
            }
            Frame::Event(method, params) if method == "serverRequest/resolved" => {
                let resolved: Resolved = rpc::payload(params)?;
                if resolved.thread_id == thread {
                    active
                        .permissions
                        .retain(|permission| permission.id != resolved.request_id);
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TurnErrorNotice {
    thread_id: String,
    turn_id: String,
    will_retry: bool,
    error: events::TurnError,
}

fn finish(active: &mut Active<'_>, native: NativeTurn, turn: &Turn) -> Result<&'static str> {
    active.permissions.clear();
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
