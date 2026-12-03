//! ACP v1 stdio framing for the bundled bridges. The ordinary ACP client runs against this
//! byte stream; the only OS process is the admitted CLI. No adapter executable is resolved.

mod claude;
mod codex;
mod pi;

use std::{
    future::Future,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use serde_json::{Value, json};
use tokio::{
    io::{
        AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf,
    },
    process::{ChildStdin, ChildStdout},
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

use crate::{
    catalog::{AgentSpec, AgentTier},
    launcher::Sources,
    wire::LINE_BYTES,
};

use self::{claude::Claude, codex::Codex, pi::Pi};

type Result<T> = std::result::Result<T, String>;

/// How much ACP data can be on the pipe before the client reads it.
const PIPE_BYTES: usize = 64 * 1024;
/// Limit buffered updates while the client is not reading.
const FRAME_QUEUE: usize = 128;
/// Even if a tool emits large diffs, queue at most a small multiple of one wire line.
const QUEUE_BYTES: usize = LINE_BYTES as usize * 2;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Claude,
    Codex,
    Pi,
}

impl Kind {
    pub(crate) fn preset(id: &str) -> Option<Self> {
        match id {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "pi" => Some(Self::Pi),
            _ => None,
        }
    }

    pub(crate) fn of(spec: &AgentSpec) -> Option<Self> {
        (spec.tier == AgentTier::Preset)
            .then(|| Self::preset(spec.id.as_str()))
            .flatten()
    }

    pub(crate) fn args(self) -> &'static [&'static str] {
        match self {
            Self::Claude => claude::ARGS,
            Self::Codex => &["app-server"],
            Self::Pi => &["--mode", "rpc"],
        }
    }

    /// Session identifiers select the CLI's native conversation, not arbitrary command-line
    /// values. Claude accepts UUIDs, which excludes options, paths and display titles.
    pub(crate) fn invocation(self, resume: Option<&str>) -> Result<Invocation> {
        if self != Self::Claude {
            return Ok(Invocation {
                args: Vec::new(),
                session_id: None,
            });
        }
        let id = match resume {
            Some(id) => uuid::Uuid::try_parse(id).map_err(|_| "Invalid Claude session ID.")?,
            None => uuid::Uuid::new_v4(),
        }
        .hyphenated()
        .to_string();
        Ok(Invocation {
            args: vec![
                if resume.is_some() {
                    "--resume"
                } else {
                    "--session-id"
                }
                .into(),
                id.clone().into(),
            ],
            session_id: Some(id),
        })
    }
}

pub(crate) struct Invocation {
    pub(crate) args: Vec<std::ffi::OsString>,
    pub(crate) session_id: Option<String>,
}

pub(super) struct CliIo {
    pub(super) stdin: ChildStdin,
    pub(super) stdout: ChildStdout,
}

struct Context {
    cwd: PathBuf,
    options: OpenOptions,
    io: Mutex<Option<CliIo>>,
    session_id: Option<String>,
    replay: bool,
    codex: Mutex<Option<codex::AppServer>>,
}

#[derive(Default, PartialEq)]
struct OpenOptions {
    mcp_servers: Vec<Value>,
    system_append: Option<String>,
}

impl Context {
    fn cwd(&self) -> &Path {
        &self.cwd
    }
    fn mcp_servers(&self) -> &[Value] {
        &self.options.mcp_servers
    }
    fn system_append(&self) -> Option<&str> {
        self.options.system_append.as_deref()
    }
    fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }
    fn replay(&self) -> bool {
        self.replay
    }
    fn take_codex(&self) -> Result<codex::AppServer> {
        self.codex
            .lock()
            .expect("Codex connection lock")
            .take()
            .ok_or_else(|| "Codex connection already taken.".into())
    }
    fn take_io(&self) -> Result<CliIo> {
        self.io
            .lock()
            .expect("bundled CLI pipes lock")
            .take()
            .ok_or_else(|| "The CLI pipes are already open.".into())
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SavedSession {
    #[serde(rename = "sessionId")]
    id: String,
    title: Option<String>,
    updated_at: Option<String>,
}

#[derive(Default)]
struct SessionInfo {
    config: Vec<Value>,
    history: Vec<Value>,
}

trait Driver: Sized + Send {
    fn open(
        context: &Context,
        resume: Option<&str>,
    ) -> impl Future<Output = Result<(Self, SessionInfo)>> + Send;
    fn session_id(&self) -> &str;
    fn prompt(
        &mut self,
        blocks: Vec<Value>,
        turn: &Turn,
    ) -> impl Future<Output = Result<&'static str>> + Send;
    fn set_config(
        &mut self,
        id: &str,
        value: &str,
    ) -> impl Future<Output = Result<Vec<Value>>> + Send;
}

struct Turn {
    session_id: String,
    output: Output,
    cancel: CancellationToken,
    next_permission: Arc<AtomicU64>,
    permission: Mutex<PendingPermission>,
    config: Mutex<Option<Vec<Value>>>,
}

#[derive(Default)]
struct PendingPermission {
    pending: Option<(u64, oneshot::Sender<Value>)>,
}

impl Turn {
    fn update(&self, update: Value) -> Result<()> {
        if update["sessionUpdate"] == "config_option_update"
            && let Some(options) = update["configOptions"].as_array()
        {
            *self.config.lock().expect("bundled config lock") = Some(options.clone());
        }
        self.output.try_send(update_frame(&self.session_id, update))
    }

    async fn cancelled(&self) {
        self.cancel.cancelled().await;
    }
    fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    async fn permission(&self, call: Value, options: Vec<Value>) -> Result<Option<String>> {
        let (tx, rx) = oneshot::channel();
        let id = {
            let mut permission = self.permission.lock().expect("bundled permission lock");
            let id = self.next_permission.fetch_add(1, Ordering::Relaxed);
            permission.pending = Some((id, tx));
            id
        };
        self.output
            .send(
                json!({"jsonrpc":"2.0", "id": id, "method":"session/request_permission", "params": {
                    "sessionId": self.session_id, "toolCall": call, "options": options,
                }}),
            )
            .await?;
        let response = tokio::select! {
            biased;
            () = self.cancelled() => return Ok(None),
            response = rx => response.map_err(|_| "The ACP permission request was closed.")?,
        };
        let outcome = &response["outcome"];
        let selected = (outcome["outcome"] == "selected")
            .then(|| outcome["optionId"].as_str())
            .flatten();
        Ok(selected
            .filter(|id| options.iter().any(|option| option["optionId"] == *id))
            .map(str::to_owned))
    }

    fn receive_permission(&self, id: &Value, result: Value) {
        let mut pending = self.permission.lock().expect("bundled permission lock");
        if pending
            .pending
            .as_ref()
            .is_some_and(|(key, _)| id.as_u64() == Some(*key))
            && let Some((_, response)) = pending.pending.take()
        {
            let _ = response.send(result);
        }
    }
}

fn update_frame(session_id: &str, update: Value) -> Value {
    json!({"jsonrpc":"2.0", "method":"session/update", "params":{"sessionId":session_id,"update":update}})
}

/// Connect the bundled adapter's byte streams to the regular ACP wire client. The opener
/// always supplies already-admitted CLI pipes, and replaces the CLI on session changes.
pub(crate) fn start<F, Fut>(
    kind: Kind,
    cwd: PathBuf,
    open: F,
    initial_session_id: Option<String>,
) -> (
    ReadHalf<DuplexStream>,
    WriteHalf<DuplexStream>,
    JoinHandle<()>,
)
where
    F: FnMut(Invocation) -> Fut + Send + 'static,
    Fut: Future<Output = Result<CliIo>> + Send,
{
    let (client, agent) = tokio::io::duplex(PIPE_BYTES);
    let (client_out, client_in) = tokio::io::split(client);
    let (agent_in, agent_out) = tokio::io::split(agent);
    let task = tokio::spawn(async move {
        let (tx, rx) = mpsc::channel(FRAME_QUEUE);
        let output = Output {
            tx,
            memory: Arc::new(Semaphore::new(QUEUE_BYTES)),
        };
        let mut agent_in = Input {
            reader: BufReader::new(agent_in),
            partial: Vec::new(),
        };
        let writer = write_frames(agent_out, rx);
        let server = async {
            match kind {
                Kind::Claude => {
                    run::<Claude, _, _>(kind, &cwd, &mut agent_in, output, open, initial_session_id)
                        .await
                }
                Kind::Codex => {
                    run::<Codex, _, _>(kind, &cwd, &mut agent_in, output, open, initial_session_id)
                        .await
                }
                Kind::Pi => {
                    run::<Pi, _, _>(kind, &cwd, &mut agent_in, output, open, initial_session_id)
                        .await
                }
            }
        };
        tokio::select! { _ = writer => {}, () = server => {} }
    });
    (client_out, client_in, task)
}

struct Input {
    reader: BufReader<ReadHalf<DuplexStream>>,
    partial: Vec<u8>,
}

impl Input {
    async fn next(&mut self) -> Option<Value> {
        let remaining = LINE_BYTES.checked_sub(self.partial.len() as u64)? + 1;
        (&mut self.reader)
            .take(remaining)
            .read_until(b'\n', &mut self.partial)
            .await
            .ok()?;
        if self.partial.len() as u64 > LINE_BYTES {
            return None;
        }
        let parsed = serde_json::from_slice(&self.partial).ok();
        self.partial.clear();
        parsed
    }
}

#[derive(Clone)]
struct Output {
    tx: mpsc::Sender<Frame>,
    memory: Arc<Semaphore>,
}

struct Frame {
    bytes: Vec<u8>,
    _memory: OwnedSemaphorePermit,
}

impl Output {
    fn bytes(frame: Value) -> Result<Vec<u8>> {
        let mut bytes = serde_json::to_vec(&frame).map_err(|error| error.to_string())?;
        if bytes.len() as u64 >= LINE_BYTES {
            return Err("Bundled ACP frame is too large.".into());
        }
        bytes.push(b'\n');
        Ok(bytes)
    }

    fn try_send(&self, frame: Value) -> Result<()> {
        let bytes = Self::bytes(frame)?;
        let memory = self
            .memory
            .clone()
            .try_acquire_many_owned(bytes.len() as u32)
            .map_err(|_| "The ACP client stopped draining updates.")?;
        self.tx
            .try_send(Frame {
                bytes,
                _memory: memory,
            })
            .map_err(|_| "The ACP client stopped draining updates.".into())
    }

    async fn send(&self, frame: Value) -> Result<()> {
        let bytes = Self::bytes(frame)?;
        let memory = self
            .memory
            .clone()
            .acquire_many_owned(bytes.len() as u32)
            .await
            .map_err(|_| "The ACP client stopped reading frames.")?;
        self.tx
            .send(Frame {
                bytes,
                _memory: memory,
            })
            .await
            .map_err(|_| "The ACP client stopped reading frames.".into())
    }
}

async fn write_frames(
    mut writer: WriteHalf<DuplexStream>,
    mut frames: mpsc::Receiver<Frame>,
) -> std::io::Result<()> {
    while let Some(frame) = frames.recv().await {
        writer.write_all(&frame.bytes).await?;
    }
    Ok(())
}

struct Session<D> {
    driver: D,
    options: OpenOptions,
    config: Vec<Value>,
}

async fn run<D, F, Fut>(
    kind: Kind,
    cwd: &Path,
    input: &mut Input,
    output: Output,
    mut open: F,
    mut initial_session_id: Option<String>,
) where
    D: Driver,
    F: FnMut(Invocation) -> Fut,
    Fut: Future<Output = Result<CliIo>>,
{
    let mut session: Option<Session<D>> = None;
    let mut catalog = None;
    let next_permission = Arc::new(AtomicU64::new(1));
    while let Some(request) = input.next().await {
        let Some(id) = request.get("id") else {
            continue;
        };
        let params = &request["params"];
        let result = match request["method"].as_str() {
            Some("initialize") => Ok(json!({
                "protocolVersion": crate::wire::PROTOCOL_VERSION,
                "agentCapabilities": {"loadSession":true, "sessionCapabilities":{"list":{},"load":{},"resume":{}}, "_meta":{"systemPrompt":{"append":kind != Kind::Pi}}},
                "authMethods": [],
            })),
            Some("session/list") if params["cwd"].as_str() == cwd.to_str() => {
                if kind == Kind::Codex && session.is_some() {
                    Err("List Codex sessions before opening a conversation.".into())
                } else {
                    list(kind, cwd, &params["cursor"], &mut open, &mut catalog).await
                }
            }
            Some("session/list") => {
                Err("The ACP list directory does not match the admitted CLI.".into())
            }
            Some(method @ ("session/new" | "session/load" | "session/resume")) => {
                let resume = if method != "session/new" {
                    params["sessionId"].as_str()
                } else {
                    None
                };
                let pending_fork = params
                    .pointer("/_meta/artifactize/pendingFork")
                    .and_then(Value::as_str)
                    .filter(|_| method == "session/resume" && kind == Kind::Claude);
                if params["cwd"].as_str() != cwd.to_str() {
                    Err("The ACP session directory does not match the admitted CLI.".into())
                } else if method != "session/new" && resume.is_none() {
                    Err("A session ID is required to reopen a session.".into())
                } else {
                    let mcp_servers = match checked_mcp_servers(cwd, &params["mcpServers"]).await {
                        Ok(servers) => servers,
                        Err(error) => {
                            if output.send(error_frame(id, -32602, &error)).await.is_err() {
                                return;
                            }
                            continue;
                        }
                    };
                    let system_append = params
                        .pointer("/_meta/systemPrompt/append")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        // ACP load carries the same Chat system prompt as the preceding open.
                        .or_else(|| {
                            resume.and_then(|remote| {
                                session
                                    .as_ref()
                                    .filter(|s| s.driver.session_id() == remote)?
                                    .options
                                    .system_append
                                    .clone()
                            })
                        });
                    let options = OpenOptions {
                        mcp_servers,
                        system_append,
                    };
                    if let Some(active) = session.as_ref().filter(|s| {
                        method == "session/resume"
                            && Some(s.driver.session_id()) == pending_fork.or(resume)
                            && s.options == options
                    }) {
                        Ok(
                            json!({"sessionId": active.driver.session_id(), "configOptions": active.config}),
                        )
                    } else {
                        drop(session.take());
                        match open_session::<D, _>(
                            kind,
                            cwd,
                            options,
                            (resume, pending_fork, method == "session/load"),
                            &mut open,
                            initial_session_id.take(),
                        )
                        .await
                        {
                            Ok((active, history)) => {
                                let session_id = active.driver.session_id();
                                for update in history {
                                    if output.send(update_frame(session_id, update)).await.is_err()
                                    {
                                        return;
                                    }
                                }
                                let reply = json!({"sessionId": session_id, "configOptions": active.config});
                                session = Some(active);
                                Ok(reply)
                            }
                            Err(error) => Err(error),
                        }
                    }
                }
            }
            Some("session/set_config_option") => match (
                active(&mut session, params),
                params["configId"].as_str(),
                params["value"].as_str(),
            ) {
                (Ok(session), Some(key), Some(value)) => {
                    match session.driver.set_config(key, value).await {
                        Ok(config) => {
                            session.config = config;
                            Ok(json!({"configOptions":session.config}))
                        }
                        Err(error) => Err(error),
                    }
                }
                _ => Err("Invalid ACP configuration selection.".into()),
            },
            Some("session/prompt") => match active(&mut session, params) {
                Ok(active) => match params["prompt"].as_array() {
                    Some(blocks) => {
                        let turn = Turn {
                            session_id: active.driver.session_id().to_owned(),
                            output: output.clone(),
                            cancel: CancellationToken::new(),
                            next_permission: next_permission.clone(),
                            permission: Mutex::default(),
                            config: Mutex::default(),
                        };
                        let Some(result) =
                            prompt(&mut active.driver, blocks.clone(), &turn, input).await
                        else {
                            return;
                        };
                        if let Some(config) = turn.config.into_inner().expect("bundled config lock")
                        {
                            active.config = config;
                        }
                        result.map(|stop| json!({"stopReason":stop}))
                    }
                    None => Err("The ACP prompt does not contain content blocks.".into()),
                },
                Err(error) => Err(error),
            },
            _ => {
                if output
                    .send(error_frame(id, -32601, "ACP method not found."))
                    .await
                    .is_err()
                {
                    return;
                }
                continue;
            }
        };
        let response = match result {
            Ok(result) => json!({"jsonrpc":"2.0", "id":id, "result":result}),
            Err(error) => error_frame(id, -32603, &error),
        };
        if output.send(response).await.is_err() {
            return;
        }
    }
}

/// Stdio descriptors are host-supplied executable inputs, not a CLI's own project
/// configuration. Check both their declaration and the canonical executable before a
/// bundled driver gives the descriptors to its CLI, including on load of a warm session.
async fn checked_mcp_servers(cwd: &Path, params: &Value) -> Result<Vec<Value>> {
    let servers = params
        .as_array()
        .ok_or("Bundled ACP requires an MCP server list.")?;
    if servers.is_empty() {
        return Ok(Vec::new());
    }
    let cwd = cwd.to_owned();
    let mut servers = servers.clone();
    crate::task::blocking(move || {
        let sources = Sources::discover(Some(&cwd)).map_err(|error| error.to_string())?;
        for server in &mut servers {
            let command = server["command"]
                .as_str()
                .map(Path::new)
                .filter(|command| command.is_absolute())
                .ok_or("A bundled ACP MCP command must be an absolute installed path.")?;
            let resolved = sources
                .resolve(command)
                .map_err(|error| error.to_string())?;
            let arguments = server["args"]
                .as_array()
                .ok_or("Invalid bundled ACP MCP arguments.")?;
            let environment = server["env"]
                .as_array()
                .ok_or("Invalid bundled ACP MCP environment.")?;
            for value in arguments {
                let value = value.as_str().ok_or("Invalid bundled ACP MCP argument.")?;
                sources
                    .check_operands(&cwd, value)
                    .map_err(|error| error.to_string())?;
            }
            for variable in environment {
                let key = variable["name"]
                    .as_str()
                    .ok_or("Invalid bundled ACP MCP environment name.")?;
                let value = variable["value"]
                    .as_str()
                    .ok_or("Invalid bundled ACP MCP environment value.")?;
                sources
                    .check_environment(&cwd, key, value)
                    .map_err(|error| error.to_string())?;
            }
            server["command"] = json!(
                resolved
                    .to_str()
                    .ok_or("An MCP command path must be Unicode.")?
            );
        }
        Ok(servers)
    })
    .await
    .map_err(|error| error.to_string())?
}

fn error_frame(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "error":{"code":code,"message":message}})
}

/// Bound a bundled list page without reading more session files on later pages.
const SESSION_PAGE_SIZE: usize = 25;

async fn list<Fut: Future<Output = Result<CliIo>>>(
    kind: Kind,
    cwd: &Path,
    cursor: &Value,
    open: &mut impl FnMut(Invocation) -> Fut,
    catalog: &mut Option<Vec<SavedSession>>,
) -> Result<Value> {
    let cursor = match cursor {
        Value::Null => None,
        Value::String(value) => Some(value.as_str()),
        _ => return Err("Invalid ACP list cursor.".into()),
    };
    if kind == Kind::Codex {
        let mut rpc = connect_codex(open, true).await?;
        let (sessions, next) = codex::list(cwd, &mut rpc, cursor).await?;
        return Ok(list_page(cwd, sessions.iter(), next));
    }
    if catalog.is_none() || cursor.is_none() {
        let path = cwd.to_owned();
        let mut sessions = crate::task::blocking(move || match kind {
            Kind::Claude => claude::list(&path),
            Kind::Pi => pi::list(&path),
            Kind::Codex => unreachable!(),
        })
        .await
        .map_err(|error| error.to_string())??;
        sessions.sort_unstable_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        *catalog = Some(sessions);
    }
    let sessions = catalog.as_ref().expect("native catalog populated");
    let offset = cursor
        .map_or(Ok(0), str::parse::<usize>)
        .map_err(|_| "Invalid ACP list cursor.")?;
    let end = offset.saturating_add(SESSION_PAGE_SIZE);
    let next = (end < sessions.len()).then(|| end.to_string());
    Ok(list_page(
        cwd,
        sessions.iter().skip(offset).take(SESSION_PAGE_SIZE),
        next,
    ))
}

fn list_page<'a>(
    cwd: &Path,
    sessions: impl Iterator<Item = &'a SavedSession>,
    next: Option<String>,
) -> Value {
    let sessions: Vec<_> = sessions
        .map(|session| {
            let mut info = json!(session);
            info["cwd"] = json!(cwd);
            info
        })
        .collect();
    json!({"sessions":sessions,"nextCursor":next})
}

async fn connect_codex<Fut: Future<Output = Result<CliIo>>>(
    open: &mut impl FnMut(Invocation) -> Fut,
    shared: bool,
) -> Result<codex::AppServer> {
    if shared {
        let mut invocation = Kind::Codex.invocation(None)?;
        invocation.args.push("proxy".into());
        let io = open(invocation).await?;
        if let Ok(rpc) = codex::connect(io, true).await {
            return Ok(rpc);
        }
    }
    let io = open(Kind::Codex.invocation(None)?).await?;
    codex::connect(io, false).await
}

async fn open_session<D: Driver, Fut: Future<Output = Result<CliIo>>>(
    kind: Kind,
    cwd: &Path,
    options: OpenOptions,
    (resume, pending_fork, replay): (Option<&str>, Option<&str>, bool),
    open: &mut impl FnMut(Invocation) -> Fut,
    initial_session_id: Option<String>,
) -> Result<(Session<D>, Vec<Value>)> {
    let mut invocation = kind.invocation(resume)?;
    if kind == Kind::Claude
        && let Some(id) = resume
    {
        let fork = if let Some(pending) = pending_fork {
            Some(uuid::Uuid::try_parse(pending).map_err(|_| "Invalid Claude fork session ID.")?)
        } else {
            let (path, id) = (cwd.to_owned(), id.to_owned());
            crate::task::blocking(move || claude::fork_live(&path, &id))
                .await
                .unwrap_or(false)
                .then(uuid::Uuid::new_v4)
        };
        if let Some(fork) = fork {
            let fork = fork.hyphenated().to_string();
            invocation.args.extend([
                "--fork-session".into(),
                "--session-id".into(),
                fork.clone().into(),
            ]);
            invocation.session_id = Some(fork);
        }
    }
    let session_id = initial_session_id.or_else(|| invocation.session_id.clone());
    let (io, codex) = if kind == Kind::Codex {
        (None, Some(connect_codex(open, resume.is_some()).await?))
    } else {
        (Some(open(invocation).await?), None)
    };
    let context = Context {
        cwd: cwd.to_owned(),
        options,
        io: Mutex::new(io),
        session_id,
        replay,
        codex: Mutex::new(codex),
    };
    let (driver, info) = D::open(&context, resume).await?;
    Ok((
        Session {
            driver,
            options: context.options,
            config: info.config,
        },
        info.history,
    ))
}

fn active<'a, D: Driver>(
    session: &'a mut Option<Session<D>>,
    params: &Value,
) -> Result<&'a mut Session<D>> {
    session
        .as_mut()
        .filter(|session| Some(session.driver.session_id()) == params["sessionId"].as_str())
        .ok_or_else(|| "Unknown ACP session.".into())
}

async fn prompt<D: Driver>(
    driver: &mut D,
    blocks: Vec<Value>,
    turn: &Turn,
    input: &mut Input,
) -> Option<Result<&'static str>> {
    let pending = driver.prompt(blocks, turn);
    tokio::pin!(pending);
    loop {
        tokio::select! {
            result = &mut pending => return Some(result),
            request = input.next() => {
                let mut request = request?;
                match request["method"].as_str() {
                    Some("session/cancel") if request["params"]["sessionId"] == turn.session_id => turn.cancel.cancel(),
                    None => { let result = request["result"].take(); turn.receive_permission(&request["id"], result); }
                    _ => {},
                }
            }
        }
    }
}
