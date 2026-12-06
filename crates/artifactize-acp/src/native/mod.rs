//! ACP v1 stdio framing for the bundled bridges. The ordinary ACP client runs against this
//! byte stream. No adapter executable is resolved.

mod claude;
mod codex;
mod diff;
pub(crate) use codex::mode::is_profile as is_codex_profile;
mod error;
mod pi;
mod replay;
mod tool_title;

pub(crate) use self::error::Error;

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
    process::ChildStdout,
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

use crate::{
    catalog::{AgentSpec, AgentTier},
    platform,
    wire::{LINE_BYTES, error::METHOD_NOT_FOUND},
};

use self::{claude::Claude, codex::Codex, pi::Pi};

type Result<T> = std::result::Result<T, Error>;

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
                stage: None,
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
            stage: None,
        })
    }
}

pub(crate) struct Invocation {
    pub(crate) args: Vec<std::ffi::OsString>,
    pub(crate) session_id: Option<String>,
    pub(crate) stage: Option<crate::platform::script_stage::Stage>,
}

pub(crate) struct CliIo {
    pub(super) stdin: crate::process::AdmittedStdin,
    pub(super) stdout: ChildStdout,
}

pub(crate) enum Link {
    Stdio(CliIo),
    OwnedSocket(Box<dyn platform::owned_codex::Socket>),
}

impl Link {
    fn stdio(self) -> Result<CliIo> {
        match self {
            Self::Stdio(io) => Ok(io),
            Self::OwnedSocket(_) => Err("Expected admitted CLI pipes.".into()),
        }
    }
}

struct Context {
    cwd: PathBuf,
    options: OpenOptions,
    io: Mutex<Option<CliIo>>,
    session_id: Option<String>,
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
    /// Report the session's state once it opened and its reply was sent: the commands it
    /// offers, its context usage and its title, each as the CLI knows it.
    fn opened(&mut self, _notifier: &Notifier) -> impl Future<Output = Result<()>> + Send {
        async { Ok(()) }
    }
}

/// Sends `session/update` notifications for the open session outside a prompt.
struct Notifier {
    session_id: String,
    output: Output,
}

impl Notifier {
    async fn update(&self, update: Value) -> Result<()> {
        self.output
            .send(update_frame(&self.session_id, update))
            .await
    }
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
        let response = self
            .interaction(
                self.interaction_id(),
                "session/request_permission",
                json!({
                    "sessionId": self.session_id, "toolCall": call, "options": options,
                }),
            )
            .await?;
        let outcome = &response["outcome"];
        let selected = (outcome["outcome"] == "selected")
            .then(|| outcome["optionId"].as_str())
            .flatten();
        Ok(selected
            .filter(|id| options.iter().any(|option| option["optionId"] == *id))
            .map(str::to_owned))
    }

    fn interaction_id(&self) -> u64 {
        self.next_permission.fetch_add(1, Ordering::Relaxed)
    }

    async fn interaction(&self, id: u64, method: &str, params: Value) -> Result<Value> {
        let (tx, rx) = oneshot::channel();
        self.permission
            .lock()
            .expect("bundled interaction lock")
            .pending = Some((id, tx));
        self.output
            .send(json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params}))
            .await?;
        tokio::select! {
            biased;
            () = self.cancelled() => Ok(Value::Null),
            response = rx => response.map_err(|_| "The ACP interaction was closed.".into()),
        }
    }

    async fn question(
        &self,
        id: u64,
        fields: &[crate::wire::QuestionField],
        blocking: bool,
    ) -> Result<Option<Vec<crate::wire::QuestionAnswer>>> {
        use crate::wire::question::{ASK, valid_question_answers, valid_question_fields};
        if !valid_question_fields(fields) || self.is_cancelled() {
            return Ok(None);
        }
        let mut response = self
            .interaction(
                id,
                ASK,
                json!({
                    "sessionId": self.session_id, "fields": fields, "blocking": blocking,
                }),
            )
            .await?;
        let answers = serde_json::from_value::<Vec<_>>(response["answers"].take()).ok();
        Ok(answers.filter(|answers| valid_question_answers(fields, answers)))
    }

    fn withdraw_question(&self, id: u64) -> Result<()> {
        self.output.try_send(
            json!({"jsonrpc":"2.0", "method": crate::wire::question::WITHDRAW,
            "params": {"sessionId": self.session_id, "requestId": id}}),
        )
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
    Fut: Future<Output = Result<Link>> + Send,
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
    Fut: Future<Output = Result<Link>>,
{
    let mut session: Option<Session<D>> = None;
    let mut catalog = None;
    let mut codex = None;
    let mut replayed = None;
    let next_permission = Arc::new(AtomicU64::new(1));
    let admitted_cwd = platform::path_text(cwd);
    while let Some(request) = input.next().await {
        let Some(id) = request.get("id") else {
            continue;
        };
        let params = &request["params"];
        let matches_cwd = || {
            params["cwd"]
                .as_str()
                .and_then(|path| platform::external_path(path).ok())
                .is_some_and(|path| platform::path_text(&path) == admitted_cwd)
        };
        let result = match request["method"].as_str() {
            Some("initialize") => Ok(json!({
                "protocolVersion": crate::wire::PROTOCOL_VERSION,
                "agentCapabilities": {
                    "loadSession": true,
                    "sessionCapabilities": system_prompt_capability(kind, json!({"list":{},"load":{},"resume":{},"close":{}})),
                    // Every bridge hands images and embedded files to its CLI (`Driver::prompt`).
                    "promptCapabilities": {"image":true,"audio":false,"embeddedContext":true},
                    "mcpCapabilities": {"http": kind == Kind::Claude, "sse": kind == Kind::Claude},
                },
                "authMethods": [],
            })),
            Some("session/list") if matches_cwd() => {
                if kind == Kind::Codex && session.is_some() {
                    Err("List Codex sessions before opening a conversation.".into())
                } else {
                    list(
                        kind,
                        cwd,
                        &params["cursor"],
                        &mut open,
                        &mut catalog,
                        &mut codex,
                    )
                    .await
                }
            }
            Some("session/list") => Err(Error::invalid(
                "The ACP list directory does not match the admitted CLI.",
            )),
            Some("session/load") if session.is_some() && matches_cwd() => Err(Error::invalid(
                "Close the active ACP session before replaying saved history.",
            )),
            Some("session/load") if matches_cwd() => match params["sessionId"].as_str() {
                Some(id) => match read_saved(kind, cwd, id, &mut open, &mut codex).await {
                    Ok((session_id, history)) => {
                        for update in history.events {
                            if output
                                .send(update_frame(&session_id, update))
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                        let reply = json!({"sessionId":session_id, "_meta":{
                            "artifactize":{"replayTruncated":history.truncated}
                        }});
                        replayed = Some(session_id);
                        Ok(reply)
                    }
                    Err(error) => Err(error),
                },
                None => Err(Error::invalid(
                    "A session ID is required to reopen a session.",
                )),
            },
            Some("session/load") => Err(Error::invalid(
                "The ACP session directory does not match the admitted CLI.",
            )),
            Some("session/close") if active(&mut session, params).is_ok() => {
                drop(session.take());
                replayed = None;
                Ok(json!({}))
            }
            Some("session/close")
                if replayed
                    .as_deref()
                    .is_some_and(|id| params["sessionId"] == id) =>
            {
                replayed = None;
                Ok(json!({}))
            }
            Some("session/close") => Err(Error::invalid("Unknown ACP session.")),
            Some(method @ ("session/new" | "session/resume")) => {
                let resume = if method != "session/new" {
                    params["sessionId"].as_str()
                } else {
                    None
                };
                let pending_fork = params
                    .pointer("/_meta/artifactize/pendingFork")
                    .and_then(Value::as_str)
                    .filter(|_| method == "session/resume" && kind == Kind::Claude);
                if !matches_cwd() {
                    Err(Error::invalid(
                        "The ACP session directory does not match the admitted CLI.",
                    ))
                } else if method != "session/new" && resume.is_none() {
                    Err(Error::invalid(
                        "A session ID is required to reopen a session.",
                    ))
                } else {
                    // The only writer of these private ACP pipes is Connection, whose
                    // typed session requests validate the host-supplied MCP launch inputs.
                    let Some(mcp_servers) = params["mcpServers"].as_array().cloned() else {
                        if output
                            .send(Error::invalid("Invalid bundled ACP MCP server list.").frame(id))
                            .await
                            .is_err()
                        {
                            return;
                        }
                        continue;
                    };
                    let system_append = system_append(params)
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
                        replayed = None;
                        match open_session::<D, _>(
                            kind,
                            cwd,
                            options,
                            (resume, pending_fork),
                            &mut open,
                            initial_session_id.take(),
                            &mut codex,
                        )
                        .await
                        {
                            Ok(active) => {
                                let session_id = active.driver.session_id();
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
                _ => Err(Error::invalid("Invalid ACP configuration selection.")),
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
                    None => Err(Error::invalid(
                        "The ACP prompt does not contain content blocks.",
                    )),
                },
                Err(error) => Err(error),
            },
            _ => {
                if output
                    .send(error_frame(id, METHOD_NOT_FOUND, "ACP method not found."))
                    .await
                    .is_err()
                {
                    return;
                }
                continue;
            }
        };
        let opened = result.is_ok()
            && matches!(
                request["method"].as_str(),
                Some("session/new" | "session/load" | "session/resume")
            );
        let response = match result {
            Ok(result) => json!({"jsonrpc":"2.0", "id":id, "result":result}),
            Err(error) => error.frame(id),
        };
        if output.send(response).await.is_err() {
            return;
        }
        if opened && let Some(active) = session.as_mut() {
            let notifier = Notifier {
                session_id: active.driver.session_id().to_owned(),
                output: output.clone(),
            };
            // What a session reports about itself is display state; failing to read it does
            // not fail the session it describes.
            let _ = active.driver.opened(&notifier).await;
        }
    }
}

/// Native commands that use a separate CLI method cannot consume ACP attachment blocks.
fn check_command_content(blocks: &[Value]) -> Result<()> {
    // Chat writes the command's text first and places its attachments after it.
    if blocks
        .iter()
        .skip_while(|block| block["type"] != "text")
        .any(|block| block["type"] != "text")
    {
        return Err("This command cannot take attachments. Send the command and the attachments in separate messages.".into());
    }
    Ok(())
}

/// The bundled bridges take the standard ACP system-prompt append; pi has no such option.
fn system_prompt_capability(kind: Kind, mut capabilities: Value) -> Value {
    if kind != Kind::Pi {
        capabilities["systemPrompt"] = json!({});
    }
    capabilities
}

/// The text a session's standard `systemPrompt` parameter appends.
fn system_append(params: &Value) -> Option<String> {
    let prompt = params.get("systemPrompt")?;
    if prompt["mode"] != "append" {
        return None;
    }
    let text: Vec<&str> = prompt["content"]
        .as_array()?
        .iter()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .collect();
    (!text.is_empty()).then(|| text.join("\n\n"))
}

fn error_frame(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "error":{"code":code,"message":message}})
}

/// Bound a bundled list page without reading more session files on later pages.
const SESSION_PAGE_SIZE: usize = 25;

async fn list<Fut: Future<Output = Result<Link>>>(
    kind: Kind,
    cwd: &Path,
    cursor: &Value,
    open: &mut impl FnMut(Invocation) -> Fut,
    catalog: &mut Option<Vec<SavedSession>>,
    codex: &mut Option<codex::AppServer>,
) -> Result<Value> {
    let cursor = match cursor {
        Value::Null => None,
        Value::String(value) => Some(value.as_str()),
        _ => return Err(Error::invalid("Invalid ACP list cursor.")),
    };
    if kind == Kind::Codex {
        let mut rpc = private_codex(codex, open).await?;
        let (sessions, next) = codex::list(cwd, &mut rpc, cursor).await?;
        *codex = Some(rpc);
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
    let cwd = platform::path_text(cwd);
    let sessions: Vec<_> = sessions
        .map(|session| {
            let mut info = json!(session);
            info["cwd"] = json!(cwd);
            info
        })
        .collect();
    json!({"sessions":sessions,"nextCursor":next})
}

async fn private_codex<Fut: Future<Output = Result<Link>>>(
    pending: &mut Option<codex::AppServer>,
    open: &mut impl FnMut(Invocation) -> Fut,
) -> Result<codex::AppServer> {
    if let Some(admitted) = pending.take() {
        return Ok(admitted);
    }
    // An existing terminal daemon cannot prove which startup environment or loaded code
    // preceded our connection. Only use the app server we start through ACP admission.
    match open(Kind::Codex.invocation(None)?).await? {
        Link::Stdio(io) => codex::connect(io).await,
        Link::OwnedSocket(socket) => codex::connect_owned(socket).await,
    }
}

async fn read_saved<Fut: Future<Output = Result<Link>>>(
    kind: Kind,
    cwd: &Path,
    id: &str,
    open: &mut impl FnMut(Invocation) -> Fut,
    codex: &mut Option<codex::AppServer>,
) -> Result<(String, replay::Replay)> {
    if kind == Kind::Codex {
        let mut rpc = private_codex(codex, open).await?;
        let replay = codex::replay(cwd, &mut rpc, id).await?;
        *codex = Some(rpc);
        return Ok((id.to_owned(), replay));
    }
    let (cwd, id) = (cwd.to_owned(), id.to_owned());
    crate::task::blocking(move || match kind {
        Kind::Claude => {
            let history = claude::replay(&cwd, &id)?;
            let id = if claude::fork_live(&cwd, &id) {
                uuid::Uuid::new_v4().to_string()
            } else {
                id
            };
            Ok((id, history))
        }
        Kind::Pi => Ok((id.clone(), pi::replay(&cwd, &id)?)),
        Kind::Codex => unreachable!("Codex reads via its app server"),
    })
    .await
    .map_err(|_| "Saved agent replay stopped unexpectedly.")?
}

async fn open_session<D: Driver, Fut: Future<Output = Result<Link>>>(
    kind: Kind,
    cwd: &Path,
    options: OpenOptions,
    (resume, pending_fork): (Option<&str>, Option<&str>),
    open: &mut impl FnMut(Invocation) -> Fut,
    initial_session_id: Option<String>,
    cached_codex: &mut Option<codex::AppServer>,
) -> Result<Session<D>> {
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
        (None, Some(private_codex(cached_codex, open).await?))
    } else {
        if kind == Kind::Pi {
            invocation = pi::stage_plugins(invocation, cwd, &options.mcp_servers).await?;
        }
        (Some(open(invocation).await?.stdio()?), None)
    };
    let context = Context {
        cwd: cwd.to_owned(),
        options,
        io: Mutex::new(io),
        session_id,
        codex: Mutex::new(codex),
    };
    let (driver, info) = D::open(&context, resume).await?;
    Ok(Session {
        driver,
        options: context.options,
        config: info.config,
    })
}

fn active<'a, D: Driver>(
    session: &'a mut Option<Session<D>>,
    params: &Value,
) -> Result<&'a mut Session<D>> {
    session
        .as_mut()
        .filter(|session| Some(session.driver.session_id()) == params["sessionId"].as_str())
        .ok_or_else(|| Error::invalid("Unknown ACP session."))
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

#[cfg(test)]
mod tests;
