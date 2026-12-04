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

use super::{CliIo, Context, Driver, Notifier, Result, SavedSession, SessionInfo, Turn};
use crate::wire::{
    CONFIG_TIMEOUT, LINE_BYTES, MAX_PENDING_PERMISSIONS, PROMPT_CANCEL_GRACE, TURN_DISPLAY_EVENTS,
};

mod approval;
mod commands;
mod events;
pub(super) mod mode;
mod rpc;
mod session;
mod state;

use approval::Request;
use commands::{Action, Command, Review};
use events::{Completed, Events, NativeTurn, TurnStatus};
use rpc::{Frame, Id, Rpc};
use session::Session;
use state::State;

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

pub(super) struct Codex<R = ChildStdout, W = ChildStdin> {
    rpc: Option<Rpc<R, W>>,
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

    async fn opened(&mut self, notifier: &Notifier) -> Result<()> {
        self.notify_opened(notifier).await
    }

    async fn prompt(&mut self, blocks: Vec<Value>, turn: &Turn) -> Result<&'static str> {
        self.dispatch(blocks, turn).await
    }
}

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin> Codex<R, W> {
    async fn notify_opened(&mut self, notifier: &Notifier) -> Result<()> {
        let rpc = self.rpc.as_mut().ok_or(DISCONNECTED)?;
        notifier
            .update(commands::available(rpc, &mut self.session).await)
            .await?;
        if let Some(update) = self.session.state.title_update() {
            notifier.update(update).await?;
        }
        if let Some(update) = self.session.state.usage_update() {
            notifier.update(update).await?;
        }
        Ok(())
    }

    async fn dispatch(&mut self, blocks: Vec<Value>, turn: &Turn) -> Result<&'static str> {
        if turn.is_cancelled() {
            return Ok("cancelled");
        }
        let action = Command::parse(&blocks);
        let start = match action {
            Some(Action::Answer(text)) => return commands::message(turn, &text),
            Some(Action::Local(command)) => {
                let Some(rpc) = &mut self.rpc else {
                    return commands::message(turn, DISCONNECTED);
                };
                let text = command.answer(rpc, &mut self.session, turn).await?;
                return commands::message(turn, &text);
            }
            Some(Action::Compact) => Start::Compact,
            Some(Action::Review(target)) => Start::Review(target),
            None => Start::Prompt(self.session.turn_params(session::inputs(blocks)?)?),
        };
        let kind = start.kind();
        let result = self.start_turn(start, turn).await;
        match (kind, result) {
            (StartKind::Prompt, outcome) => outcome?.stop_reason(),
            (StartKind::Compact, Ok(End::Completed { .. })) => {
                commands::message(turn, "Context compacted.")
            }
            (StartKind::Review, Ok(End::Completed { answered: true })) => Ok("end_turn"),
            (StartKind::Review, Ok(End::Completed { answered: false })) => {
                commands::message(turn, "Review completed.")
            }
            (_, Ok(End::Cancelled)) => commands::message(turn, "Codex command cancelled."),
            (_, Ok(End::Failed(error)) | Err(error)) => {
                commands::message(turn, &format!("Codex command failed: {error}"))
            }
        }
    }

    async fn start_turn(&mut self, start: Start<'_>, turn: &Turn) -> Result<End> {
        let rpc = self.rpc.as_mut().ok_or(DISCONNECTED)?;
        if rpc.shared() {
            self.session.ensure_idle(rpc, turn).await?;
            if turn.is_cancelled() {
                return Ok(End::Cancelled);
            }
        }
        let ordinary = start.kind() == StartKind::Prompt;
        let result = run(rpc, &self.session.id, &mut self.session.state, start, turn).await;
        if result.is_err() || ordinary && matches!(result, Ok(End::Failed(_))) {
            // Never reuse a stream on which an interrupted or failed request may still be live.
            self.rpc = None;
        }
        result
    }
}

const DISCONNECTED: &str = "Codex app-server is no longer connected.";

enum Start<'a> {
    Prompt(Value),
    Review(Review<'a>),
    Compact,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StartKind {
    Prompt,
    Review,
    Compact,
}

impl Start<'_> {
    fn kind(&self) -> StartKind {
        match self {
            Self::Prompt(_) => StartKind::Prompt,
            Self::Review(_) => StartKind::Review,
            Self::Compact => StartKind::Compact,
        }
    }

    fn request(self, thread: &str) -> (&'static str, Value) {
        match self {
            Self::Prompt(params) => ("turn/start", params),
            Self::Review(target) => (
                "review/start",
                json!({"threadId": thread, "delivery": "inline", "target": target}),
            ),
            Self::Compact => ("thread/compact/start", json!({"threadId": thread})),
        }
    }
}

enum End {
    Completed { answered: bool },
    Cancelled,
    Failed(String),
}

impl End {
    fn stop_reason(self) -> Result<&'static str> {
        match self {
            Self::Completed { .. } => Ok("end_turn"),
            Self::Cancelled => Ok("cancelled"),
            Self::Failed(error) => Err(error),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Started {
    turn: Option<TurnId>,
    review_thread_id: Option<String>,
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

enum Begin {
    Active(Beginning),
    Rejected(String),
}

async fn begin<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    rpc: &mut Rpc<R, W>,
    thread: &str,
    start: Start<'_>,
    turn: &Turn,
) -> Result<Begin> {
    let kind = start.kind();
    let (method, params) = start.request(thread);
    let id = timeout(CONFIG_TIMEOUT, rpc.send(method, params))
        .await
        .map_err(|_| "Codex app-server did not accept the turn in time.")??;
    let start_by = Instant::now() + CONFIG_TIMEOUT;
    let mut cancel_by = None;
    let mut queued = VecDeque::new();
    let mut bytes = 0;
    let mut turn_id = None;
    let mut acknowledged = false;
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
                let started: Started = match rpc::decode(method, result) {
                    Ok(started) => started,
                    Err(error @ rpc::Error::Remote { .. }) => {
                        return Ok(Begin::Rejected(error.into()));
                    }
                    Err(error) => return Err(error.into()),
                };
                if started.review_thread_id.is_some_and(|id| id != thread) {
                    return Err("Codex app-server did not start the review inline.".into());
                }
                if let Some(id) = started.turn.map(|turn| turn.id).filter(|id| !id.is_empty()) {
                    turn_id = Some(id);
                } else if kind != StartKind::Compact {
                    return Err("Codex app-server did not identify the started turn.".into());
                }
                acknowledged = true;
            }
            Frame::Request(..) | Frame::Event(..) => {
                // Compaction normally acknowledges with {}. Its started notification supplies
                // the ID, and can arrive before or after the acknowledgement.
                if kind == StartKind::Compact
                    && turn_id.is_none()
                    && let Frame::Event(method, params) = &frame
                {
                    turn_id = compact_id(method, params, thread).map(str::to_owned);
                }
                // Keep early events ordered, but don't publish or answer a permission until
                // the app-server acknowledges the request and we have its turn ID.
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
        if acknowledged && let Some(id) = turn_id {
            return Ok(Begin::Active(Beginning {
                id,
                queued,
                cancel_by,
            }));
        }
    }
}

fn compact_id<'a>(method: &str, params: &'a Value, thread: &str) -> Option<&'a str> {
    if params["threadId"].as_str() != Some(thread) {
        return None;
    }
    match method {
        "turn/started" => params["turn"]["id"].as_str(),
        "item/started" if params["item"]["type"] == "contextCompaction" => {
            params["turnId"].as_str()
        }
        _ => None,
    }
    .filter(|id| !id.is_empty())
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
    error: Option<String>,
    answered: bool,
    review_entered: bool,
}

impl<'a> Active<'a> {
    async fn selected(&mut self) -> (Pending<'a>, Option<String>) {
        // The ACP bridge exposes one permission at a time. Keep receiving Codex
        // events while a person is deciding, but never replace their pending request.
        let selection = self.permissions[0].selected.as_mut().await.ok().flatten();
        (self.permissions.remove(0), selection)
    }

    fn update(&mut self, turn: &Turn, update: Value) -> Result<()> {
        if update["sessionUpdate"] == "agent_message_chunk" {
            self.answered |= update["content"]["text"]
                .as_str()
                .is_some_and(|text| !text.trim().is_empty());
        }
        turn.update(update)
    }
}

async fn run<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    rpc: &mut Rpc<R, W>,
    thread: &str,
    state: &mut State,
    start: Start<'_>,
    turn: &Turn,
) -> Result<End> {
    let kind = start.kind();
    let beginning = match begin(rpc, thread, start, turn).await? {
        Begin::Active(beginning) => beginning,
        Begin::Rejected(_) if turn.is_cancelled() => return Ok(End::Cancelled),
        Begin::Rejected(error) => return Ok(End::Failed(error)),
    };
    let mut active = Active::default();
    let result = drive(rpc, thread, state, turn, kind, beginning, &mut active).await;
    if (result.is_err() || matches!(result, Ok(End::Failed(_)))) && !turn.is_cancelled() {
        for update in active.events.open_tools("failed") {
            turn.update(update)?;
        }
    }
    result
}

async fn drive<'a, R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    rpc: &mut Rpc<R, W>,
    thread: &str,
    state: &mut State,
    turn: &'a Turn,
    kind: StartKind,
    Beginning {
        id,
        mut queued,
        mut cancel_by,
    }: Beginning,
    active: &mut Active<'a>,
) -> Result<End> {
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
                    // A review rejected during preparation never enters review mode and can
                    // report a fatal error without subsequently sending turn/completed.
                    if kind == StartKind::Review && !active.review_entered && !turn.is_cancelled() {
                        break Ok(End::Failed(error.error.message));
                    }
                    active.error = Some(error.error.message);
                }
            }
            Frame::Event(method, params)
                if matches!(
                    method.as_str(),
                    "thread/name/updated" | "thread/tokenUsage/updated"
                ) =>
            {
                if let Some(update) = state.observe(thread, &method, params) {
                    turn.update(update)?;
                }
            }
            Frame::Event(method, params) if !turn.is_cancelled() => {
                if kind == StartKind::Review
                    && matches!(method.as_str(), "item/started" | "item/completed")
                    && params["threadId"].as_str() == Some(thread)
                    && params["turnId"].as_str() == Some(&id)
                    && params["item"]["type"] == "enteredReviewMode"
                {
                    active.review_entered = true;
                }
                if let Some(update) = active.events.notification(&method, params, thread, &id)? {
                    active.update(turn, update)?;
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

fn finish(active: &mut Active<'_>, native: NativeTurn, turn: &Turn) -> Result<End> {
    active.permissions.clear();
    if turn.is_cancelled() {
        return Ok(End::Cancelled);
    }
    for item in &native.items {
        if let Some(update) = active.events.completed(item) {
            active.update(turn, update)?;
        }
    }
    let (status, result) = match native.status {
        TurnStatus::Completed => (
            "failed",
            Ok(End::Completed {
                answered: active.answered,
            }),
        ),
        TurnStatus::Interrupted => ("cancelled", Ok(End::Cancelled)),
        TurnStatus::Failed => (
            "failed",
            Ok(End::Failed(
                native
                    .error
                    .map(|error| error.message)
                    .or_else(|| active.error.take())
                    .unwrap_or_else(|| "Codex reported a failed turn.".into()),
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
