//! Owned ACP v1 JSON-RPC 2.0 stdio wire layer (`T-PARSE-AT-EDGE`, `ACP-TYPED-EDGE`).
//!
//! Enforces strict FIFO receive-order barriers via a single stdout reader task, bounds all
//! incoming payloads, normalizes `configOptions` and legacy `models`/`modes` at the edge,
//! rejects unknown server requests with `-32601`, and validates ACP v1 contract shapes.

use std::{
    convert::Infallible,
    future::{Future, pending},
    ops::ControlFlow::{self, Break, Continue},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, BufReader},
    process::ChildStdout,
    sync::mpsc,
    task::JoinHandle,
};

use crate::{
    ToolKind,
    catalog::AgentSpec,
    platform,
    process::IsolatedAuthority,
    transport::{
        WorkspaceAuthority,
        outbound::{Authority, Outbound, Rechecked, STDIN_WRITE_TIMEOUT},
    },
};

use artifactize_provider::llm::models::ListedModel;

use super::redactor::StreamRedactor;

pub(crate) mod error;
mod mcp;
pub(crate) mod question;
mod saved;
mod state;
pub use error::{CodexErrorDetail, CodexErrorInfo, ErrorData, RateLimit, RpcError};
use error::{METHOD_NOT_FOUND, RawRpcError, ReceivedError};
pub use question::{
    IncomingQuestion, QuestionAnswer, QuestionField, QuestionId, QuestionOption,
    valid_question_answers,
};
use saved::RawSessionPage;
pub use saved::{ListedSession, ReplayedSession, SessionPage};
pub use state::{SessionState, StateFollow};

use super::{
    ConfigCategory, ConfigChoice, ConfigKind, ConfigOption, ConfigSelection, ContentBlock,
    MessageRole, PermissionOption, PermissionOptionKind, PlanStep, PlanStepStatus, Problem,
    PromptCapabilities, ToolContent, ToolDiff, ToolExit, ToolLink, ToolLocation, ToolStatus,
};

/// Pinned ACP protocol version.
pub const PROTOCOL_VERSION: u32 = 1;

/// A JSON-RPC id inside the wire parser.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum RpcId {
    Number(i64),
    Text(String),
}

impl std::fmt::Debug for RpcId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RpcId(…)")
    }
}

/// Opaque handle for the corresponding permission response. Only its already-scrubbed
/// diagnostic label can be seen outside the protocol adapter.
#[derive(Clone)]
pub struct PermissionId {
    wire: RpcId,
    label: String,
    observed_prompt: u64,
    grant: Option<Arc<PermissionGrant>>,
}

/// Issued by the connection only when handing a permission request to the caller. All options
/// are opaque agent requests, never assertions the host relies on about sandboxing or scope.
struct PermissionGrant {
    connection: u64,
    prompt: u64,
    options: Vec<String>,
    spent: AtomicBool,
}

impl PermissionId {
    pub fn label(&self) -> &str {
        &self.label
    }
}
impl std::fmt::Debug for PermissionId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.label.fmt(formatter)
    }
}

/// Timeout for the ACP `initialize` handshake.
pub const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(15);
/// Timeout for `session/new` and `session/load`.
pub const SESSION_OPEN_TIMEOUT: Duration = Duration::from_secs(30);
/// Timeout for `session/set_config_option` and legacy model/mode setters.
pub const CONFIG_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a stopped prompt may stay silent before Stop settles without its end; it restarts
/// after each frame the agent sends is handled.
pub const PROMPT_CANCEL_GRACE: Duration = Duration::from_secs(2);
/// A person may need to confirm the account in a browser while the agent signs in.
pub const AUTHENTICATE_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// At most this many sign-in methods of one agent are kept.
const MAX_AUTH_METHODS: usize = 16;
/// At most this many frames of a stopped prompt are read before Stop settles.
const CANCEL_DRAIN_FRAMES: usize = 256;
/// Best-effort write timeout for the `session/cancel` notification itself.
const CANCEL_WRITE_GRACE: Duration = Duration::from_millis(250);
/// Maximum size of one JSON-RPC line on ACP stdio.
pub const LINE_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum persisted tool output per tool call.
pub const TOOL_OUTPUT_BYTES: usize = 256 * 1024;
/// Maximum links kept from one tool call update.
pub const TOOL_LINKS: usize = 50;
/// Longest link kept from a tool call; a longer one is dropped, never cut.
pub const LINK_BYTES: usize = 8 * 1024;
/// Maximum persisted inline diff size per tool call update, all its diffs together.
pub const DIFF_BYTES: usize = 512 * 1024;
/// Maximum base64 media (images, audio, resource blobs) kept from one tool call update.
pub const MEDIA_BYTES: usize = 1024 * 1024;
/// Maximum content items kept from one tool call update.
pub const TOOL_CONTENT_ITEMS: usize = 100;
/// Maximum attachments (images, files, links) sent with one prompt.
pub const PROMPT_ATTACHMENTS: usize = 10;
/// Maximum base64 media (images, audio, file blobs) attached to one prompt, all together.
pub const PROMPT_MEDIA_BYTES: usize = 4 * 1024 * 1024;
/// Maximum text of the files attached to one prompt, all together.
pub const PROMPT_CONTEXT_BYTES: usize = 256 * 1024;
/// Maximum commands whose live output is redacted at once; the oldest is flushed first.
const OPEN_TERMINALS: usize = 64;
/// Maximum persisted final answer text per turn.
pub const FINAL_ANSWER_BYTES: usize = 1024 * 1024;
/// Maximum total persisted bytes of display events per turn.
pub const TURN_PERSISTED_BYTES: usize = 8 * 1024 * 1024;
/// Maximum number of display events persisted per turn.
pub const TURN_DISPLAY_EVENTS: usize = 2_000;
/// Maximum concurrent pending permission prompts per turn.
pub const MAX_PENDING_PERMISSIONS: usize = 16;
/// Maximum size of sanitized permission detail text persisted in SQLite.
pub const PERMISSION_DETAIL_BYTES: usize = 16 * 1024;
/// Bounded FIFO channel capacity between the stdout reader task and the turn/connection owner.
pub const UPDATE_CHANNEL_CAPACITY: usize = 256;
/// Maximum buffered config/mode updates accumulated while awaiting an ACP control response.
const MAX_CONFIG_UPDATES: usize = 64;
/// Some Antigravity CLI versions print this line before returning an auth error.
pub const AUTH_LINK_MARKER: &str = "Open the following link to authenticate the ACP server:";

static NEXT_CONNECTION_ID: AtomicU64 = AtomicU64::new(1);

/// Standard ACP MCP descriptor. Stdio has no `type` discriminator on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum McpServer {
    Stdio {
        name: String,
        #[serde(serialize_with = "crate::platform::path_serde::native::serialize_path")]
        command: std::path::PathBuf,
        args: Vec<String>,
        env: Vec<McpEnv>,
    },
    Remote {
        name: String,
        #[serde(rename = "type")]
        transport: McpRemoteTransport,
        url: url::Url,
        headers: Vec<McpEnv>,
    },
}

impl McpServer {
    pub fn name(&self) -> &str {
        match self {
            Self::Stdio { name, .. } | Self::Remote { name, .. } => name,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpEnv {
    pub name: String,
    pub value: String,
}

impl std::fmt::Debug for McpEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpEnv")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum McpRemoteTransport {
    Http,
    Sse,
}

/// ACP requires stdio; HTTP and SSE are independent opt-ins.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpCapabilities {
    #[serde(default)]
    pub http: bool,
    #[serde(default)]
    pub sse: bool,
}

impl McpCapabilities {
    pub fn supports(self, server: &McpServer) -> bool {
        match server {
            McpServer::Stdio { .. } => true,
            McpServer::Remote {
                transport: McpRemoteTransport::Http,
                ..
            } => self.http,
            McpServer::Remote {
                transport: McpRemoteTransport::Sse,
                ..
            } => self.sse,
        }
    }
}

/// Typed agent capabilities extracted from `initialize`.
#[derive(Debug, Clone, Default)]
pub struct AgentCapabilities {
    pub load_session: bool,
    pub list_sessions: bool,
    pub resume_session: bool,
    pub close_session: bool,
    pub logout_supported: bool,
    pub system_prompt_append: bool,
    /// The agent takes the standard ACP `systemPrompt` session parameter, not only the
    /// `_meta` extension older adapters read.
    pub standard_system_prompt: bool,
    /// The ways the agent signs itself in through ACP `authenticate`; a method that needs the
    /// client to run a terminal is not among them.
    pub auth_methods: Vec<crate::AuthMethod>,
    /// What the agent accepts in a prompt besides text and links.
    pub prompt: PromptCapabilities,
    pub mcp: McpCapabilities,
}

/// Typed result of `initialize`.
#[derive(Debug, Clone)]
pub struct Initialized {
    pub capabilities: AgentCapabilities,
}

/// Typed result of `session/new` or `session/load`.
#[derive(Debug, Clone)]
pub struct OpenedSession {
    pub session_id: String,
    pub config_options: Vec<ConfigOption>,
    pub uses_legacy_models: bool,
    pub uses_legacy_modes: bool,
}

/// Typed ACP prompt completion reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    Cancelled,
    Refusal,
    MaxTokens,
    MaxTurnRequests,
    #[serde(other)]
    Other,
}

/// Typed ACP `session/request_permission` payload parsed at the edge.
#[derive(Debug, Clone)]
pub struct IncomingPermission {
    pub rpc_id: PermissionId,
    pub session_id: String,
    pub title: String,
    pub tool_kind: ToolKind,
    pub summary: String,
    pub detail: Option<String>,
    pub options: Vec<PermissionOption>,
    /// The tool call the request is about, when the agent named it.
    pub call_id: Option<String>,
    pub status: Option<ToolStatus>,
    /// What the agent showed of that tool call with the request, in order.
    pub content: Vec<ToolContent>,
}

/// Typed ACP `session/update` event normalized at the edge (no raw `serde_json::Value`).
#[derive(Debug, Clone, Serialize)]
pub enum SessionEvent {
    UserMessageChunk {
        text: String,
    },
    AgentMessageChunk {
        text: String,
    },
    AgentThoughtChunk {
        text: String,
    },
    /// A message's non-text content (an image, audio, a resource or a link), in its place among
    /// the message's text, bounded and redacted.
    MessageContent {
        role: MessageRole,
        content: ContentBlock,
    },
    /// The next content of `role` belongs to a new message: the agent named a different message
    /// than the one before, so the two never run together.
    NewMessage {
        role: MessageRole,
    },
    ToolCall {
        call_id: String,
        title: String,
        /// The agent's own name for the tool, when it gave one.
        name: Option<String>,
        tool_kind: ToolKind,
        status: ToolStatus,
        summary: String,
        locations: Vec<ToolLocation>,
        /// The typed display subset of the tool's input (its command, path, URL...).
        input: Option<String>,
        /// The tool's content, in the agent's order.
        content: Vec<ToolContent>,
        /// The `resource_link` blocks of the tool's content, in order.
        links: Vec<ToolLink>,
        exit: Option<ToolExit>,
    },
    ToolCallUpdate {
        call_id: String,
        title: Option<String>,
        name: Option<String>,
        tool_kind: Option<ToolKind>,
        status: Option<ToolStatus>,
        summary: Option<String>,
        locations: Option<Vec<ToolLocation>>,
        input: Option<String>,
        /// The content that replaces the tool's content: `Some(vec![])` clears it, `None`
        /// leaves it as it was.
        content: Option<Vec<ToolContent>>,
        /// The `resource_link` blocks of the update's content, in order.
        links: Vec<ToolLink>,
        exit: Option<ToolExit>,
    },
    /// The next part of a running command's output, for the terminal its tool call names.
    TerminalOutput {
        call_id: String,
        terminal_id: String,
        text: String,
        /// Part of this chunk was cut to the output bound.
        truncated: bool,
    },
    Plan {
        steps: Vec<PlanStep>,
    },
    ConfigOptionsUpdated {
        options: Vec<ConfigOption>,
    },
    ModeChanged {
        mode_id: String,
    },
    /// The slash commands the session offers now, replacing those it offered before.
    CommandsUpdated {
        commands: Vec<crate::AgentCommand>,
    },
    UsageUpdated {
        usage: crate::ContextUsage,
    },
    /// The agent named the session.
    TitleUpdated {
        title: String,
    },
    Notice {
        text: String,
    },
}

/// Outcome of applying saved `configOptions` in dependency order before `session/prompt`.
#[derive(Debug, Clone)]
pub struct AppliedConfig {
    pub live_options: Vec<ConfigOption>,
    pub effective_selections: Vec<ConfigSelection>,
    pub notices: Vec<String>,
}

/// One parsed line, as only the reader sees it: a message chunk still names its message.
enum Parsed {
    Frame(WireFrame),
    Chunk {
        session_id: String,
        role: MessageRole,
        message_id: Option<String>,
        event: SessionEvent,
    },
}

impl Parsed {
    #[cfg(test)]
    fn into_frame(self) -> WireFrame {
        match self {
            Self::Frame(frame) => frame,
            Self::Chunk {
                session_id, event, ..
            } => WireFrame::Update { session_id, event },
        }
    }
}

/// Frames delivered in strict FIFO receive order from the single stdout reader task.
#[derive(Debug)]
enum WireFrame {
    Update {
        session_id: String,
        event: SessionEvent,
    },
    PermissionRequest(IncomingPermission),
    /// A raw output chunk the reader redacts per terminal before it reaches the caller as
    /// `SessionEvent::TerminalOutput`, with the rest of the update that carried it.
    TerminalOutput {
        session_id: String,
        call_id: String,
        terminal_id: String,
        data: String,
        then: Option<SessionEvent>,
    },
    QuestionRequest {
        session_id: String,
        question: IncomingQuestion,
    },
    QuestionWithdrawn {
        session_id: String,
        id: QuestionId,
    },
    UnknownServerRequest {
        id: RpcId,
        #[cfg(test)]
        method: String,
    },
    Response {
        id: u64,
        reply: Reply,
    },
    Error {
        id: u64,
        error: Box<ReceivedError>,
    },
    SignedOut,
    Eof,
    ProtocolError(String),
}

/// The outstanding client request determines the response schema; the agent cannot select it.
#[derive(Clone, Copy)]
enum Request {
    Initialize,
    New,
    Load,
    Resume,
    Close,
    List,
    Config,
    Model,
    Mode,
    Logout,
    Authenticate,
    Prompt,
}

impl Request {
    fn method(self) -> &'static str {
        match self {
            Self::Initialize => "initialize",
            Self::New => "session/new",
            Self::Load => "session/load",
            Self::Resume => "session/resume",
            Self::Close => "session/close",
            Self::List => "session/list",
            Self::Config => "session/set_config_option",
            Self::Model => "session/set_model",
            Self::Mode => "session/set_mode",
            Self::Logout => "logout",
            Self::Authenticate => "authenticate",
            Self::Prompt => "session/prompt",
        }
    }

    fn decode(self, payload: &RawValue) -> Result<Reply, String> {
        fn decode<T: serde::de::DeserializeOwned>(payload: &RawValue) -> Option<T> {
            serde_json::from_str(payload.get()).ok()
        }
        match self {
            Self::Initialize => decode(payload).map(Reply::Initialized),
            Self::New => decode(payload).map(Reply::Opened),
            Self::Load | Self::Resume => decode(payload).map(Reply::Loaded),
            Self::Close => Some(Reply::Closed),
            Self::List => decode(payload).map(Reply::Listed),
            Self::Config => decode(payload).map(Reply::Configured),
            Self::Model => decode::<Option<RawLegacyReply>>(payload)
                .map(|result| Reply::Model(result.and_then(RawLegacyReply::model))),
            Self::Mode => decode::<Option<RawLegacyReply>>(payload)
                .map(|result| Reply::Mode(result.and_then(RawLegacyReply::mode))),
            Self::Logout | Self::Authenticate => Some(Reply::LoggedOut),
            Self::Prompt => {
                decode::<RawPromptResult>(payload).map(|result| Reply::Prompt(result.stop_reason))
            }
        }
        .ok_or_else(|| format!("ACP agent sent an invalid {} response.", self.method()))
    }
}

enum Reply {
    Initialized(RawInitialized),
    Opened(RawSession),
    Loaded(RawSessionLoadResult),
    Closed,
    Listed(RawSessionPage),
    Configured(RawConfigOptionsReply),
    Model(Option<String>),
    Mode(Option<String>),
    LoggedOut,
    Prompt(StopReason),
}

impl std::fmt::Debug for Reply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Reply(…)")
    }
}

/// Signals shared between the stdout reader task and [`Connection`] so quiescence and
/// queued prompt-completion detection never miss buffered or redactor-held frames.
#[derive(Default)]
struct ReaderSignals {
    bundled: bool,
    question_live: AtomicU64,
    /// At most one outstanding client call; later calls supersede timed-out calls.
    request: Mutex<Option<(u64, Request)>>,
    /// Monotonically incremented for every non-whitespace stdout line read from the child,
    /// including late thought chunks held inside the reader's redaction window.
    rx_lines: AtomicU64,
    /// True whenever the reader's thought redactor holds unemitted trailing bytes.
    thought_pending: AtomicBool,
    /// Active `session/prompt` request ID (0 when no prompt is active).
    active_prompt_id: AtomicU64,
    /// The reader sees IDs before frames enter the queue; an ambiguous ID closes approval
    /// for the whole prompt even if the client has not dequeued the duplicate yet.
    server_ids: Mutex<std::collections::BTreeSet<RpcId>>,
    /// Set to true as soon as the stdout reader observes the active prompt's `Response`/`Error`,
    /// or `Eof`/`SignedOut`/`ProtocolError`, so permission delivery never overtakes prompt end.
    prompt_end_queued: AtomicBool,
    /// Whether the client uses the connection: from its first request until it is parked.
    /// Session state reported while it is not is folded without becoming a frame.
    engaged: AtomicBool,
    reported: Arc<state::Reported>,
}

/// Owned ACP JSON-RPC 2.0 stdio client with strict FIFO stdout reader barrier.
pub struct Connection {
    id: u64,
    agent_name: String,
    auth_hint: String,
    redactor: StreamRedactor,
    outbound: Outbound<Box<dyn AsyncWrite + Send + Unpin>>,
    frames: mpsc::Receiver<WireFrame>,
    buffered_frames: std::collections::VecDeque<WireFrame>,
    reader_task: JoinHandle<()>,
    bridge_task: Option<JoinHandle<()>>,
    signals: Arc<ReaderSignals>,
    parked_rx_lines: Option<u64>,
    next_request_id: u64,
    last_prompt_id: Option<u64>,
    capabilities: Option<AgentCapabilities>,
    /// Option and mode changes the agent reported while a configuration request waited for its
    /// answer, for [`Self::apply_config_options`] to take into account.
    config_updates: Vec<(String, SessionEvent)>,
}

impl Connection {
    pub(crate) fn with_workspace_authority(
        spec: &AgentSpec,
        stdout: ChildStdout,
        stdin: crate::process::AdmittedStdin,
        redactor: StreamRedactor,
        authority: Arc<WorkspaceAuthority>,
    ) -> Self {
        Self::new(
            spec,
            stdout,
            redactor,
            Authority::Workspace(authority),
            stdin,
        )
    }

    pub(crate) fn new(
        spec: &AgentSpec,
        stdout: impl AsyncRead + Send + Unpin + 'static,
        redactor: StreamRedactor,
        authority: Authority,
        stdin: impl AsyncWrite + Send + Unpin + 'static,
    ) -> Self {
        let agent_name = safe_label(&redactor, &spec.name);
        let auth_hint = safe_label(&redactor, &spec.install_hint);
        let id = NEXT_CONNECTION_ID.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel(UPDATE_CHANNEL_CAPACITY);
        let signals = Arc::new(ReaderSignals {
            bundled: matches!(&authority, Authority::Bundled(_)),
            ..ReaderSignals::default()
        });
        let reader_task = tokio::spawn(stdout_reader_loop(
            stdout,
            tx,
            redactor.clone(),
            signals.clone(),
        ));
        Self {
            id,
            agent_name,
            auth_hint,
            redactor,
            outbound: Outbound::new(Box::new(stdin), authority),
            frames: rx,
            buffered_frames: std::collections::VecDeque::new(),
            reader_task,
            bridge_task: None,
            signals,
            parked_rx_lines: None,
            next_request_id: 0,
            last_prompt_id: None,
            capabilities: None,
            config_updates: Vec::new(),
        }
    }

    /// Snapshot the stdout reader's received-line counter when parking a warm child so any later
    /// line — even a partial thought chunk held in the reader's redaction window — disqualifies
    /// warm reuse.
    ///
    /// Session state the agent reported after the client's last read is already folded into
    /// [`Self::follow_state`]: those frames are dropped, and from now on such reports are only
    /// folded.
    pub fn mark_quiescent(&mut self) {
        self.signals.engaged.store(false, Ordering::SeqCst);
        let mut kept = std::collections::VecDeque::new();
        let mut unread = std::mem::take(&mut self.buffered_frames);
        while let Ok(frame) = self.frames.try_recv() {
            unread.push_back(frame);
        }
        for frame in unread {
            match frame {
                // Options and modes no turn read any more are display state now.
                WireFrame::Update { session_id, event } if state::is_state(&event) => {
                    self.signals.reported.fold(&session_id, &event, true);
                }
                other => kept.push_back(other),
            }
        }
        self.buffered_frames = kept;
        self.parked_rx_lines = Some(self.signals.rx_lines.load(Ordering::SeqCst));
    }

    /// Resume a prepared `session/new` as a turn. Idle config reports become the opening
    /// snapshot; later changes are queued for the normal pre-prompt mode/config checks.
    pub fn engage_prepared(&mut self, opened: &mut OpenedSession) {
        if let Some(options) = self.signals.reported.engage(
            &opened.session_id,
            &self.signals.engaged,
            &opened.config_options,
        ) {
            opened.config_options = options;
        }
    }

    /// Follow what the agent reports about its sessions, in a turn and while parked.
    pub fn follow_state(&self) -> StateFollow {
        self.signals.reported.follow()
    }

    /// Whether the parked child has stayed completely silent since the previous turn ended:
    /// reader task alive, no queued or buffered unsolicited frames/requests, no pending bytes in
    /// the reader's redaction window, no new stdout lines since parking, and channel open.
    pub fn is_quiescent(&self) -> bool {
        !self.reader_task.is_finished()
            && self.buffered_frames.is_empty()
            && self.frames.is_empty()
            && !self.frames.is_closed()
            && !self.signals.thought_pending.load(Ordering::SeqCst)
            && self
                .parked_rx_lines
                .is_none_or(|seen| self.signals.rx_lines.load(Ordering::SeqCst) == seen)
    }

    /// Whether a prompt-ending frame (`Response`/`Error` for the active `session/prompt`, or
    /// `Eof`/`SignedOut`/`ProtocolError`) has already been read by the stdout reader task and is
    /// waiting in the FIFO queue.
    pub fn is_prompt_end_queued(&self) -> bool {
        self.signals.prompt_end_queued.load(Ordering::SeqCst)
    }

    /// Clear active prompt tracking once the turn loop exits.
    pub fn clear_active_prompt(&mut self) {
        self.signals.active_prompt_id.store(0, Ordering::SeqCst);
        self.signals
            .prompt_end_queued
            .store(false, Ordering::SeqCst);
    }

    /// Drain any config/mode updates already queued on stdout for `session_id` before approving
    /// configuration or sending `session/prompt`. Cancel any pre-prompt
    /// `session/request_permission` on the wire instead of forwarding it into the next prompt.
    /// Unknown server requests get `-32601`. Other frames remain in FIFO order, strictly
    /// bounded by `UPDATE_CHANNEL_CAPACITY`.
    pub async fn drain_pending_config_updates(
        &mut self,
        session_id: &str,
        live: &mut Vec<ConfigOption>,
    ) -> Result<(), Problem> {
        let mut kept = std::collections::VecDeque::new();
        while let Some(frame) = self.buffered_frames.pop_front() {
            if let Some(other) = self
                .apply_or_keep_config_frame(session_id, live, frame)
                .await?
            {
                kept.push_back(other);
            }
        }
        let mut drained_all = false;
        for _ in 0..UPDATE_CHANNEL_CAPACITY {
            match self.frames.try_recv() {
                Ok(frame) => {
                    if let Some(other) = self
                        .apply_or_keep_config_frame(session_id, live, frame)
                        .await?
                    {
                        if kept.len() >= UPDATE_CHANNEL_CAPACITY {
                            self.buffered_frames = kept;
                            return Err(Problem::Failed(format!(
                                "{} flooded ACP output before starting the turn.",
                                self.agent_name
                            )));
                        }
                        kept.push_back(other);
                    }
                }
                Err(mpsc::error::TryRecvError::Empty) => {
                    drained_all = true;
                    break;
                }
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    self.buffered_frames = kept;
                    return Err(Problem::Failed(format!(
                        "{} exited before starting the ACP turn.",
                        self.agent_name
                    )));
                }
            }
        }
        self.buffered_frames = kept;
        if !drained_all {
            match self.frames.try_recv() {
                Err(mpsc::error::TryRecvError::Empty) => {}
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    return Err(Problem::Failed(format!(
                        "{} exited before starting the ACP turn.",
                        self.agent_name
                    )));
                }
                Ok(_) => {
                    return Err(Problem::Failed(format!(
                        "{} flooded ACP output before starting the turn.",
                        self.agent_name
                    )));
                }
            }
        }
        Ok(())
    }

    async fn apply_or_keep_config_frame(
        &mut self,
        session_id: &str,
        live: &mut Vec<ConfigOption>,
        frame: WireFrame,
    ) -> Result<Option<WireFrame>, Problem> {
        match frame {
            WireFrame::Update {
                session_id: update_sid,
                event: SessionEvent::ConfigOptionsUpdated { options },
            } if update_sid == session_id => {
                *live = options;
                Ok(None)
            }
            WireFrame::Update {
                session_id: update_sid,
                event: SessionEvent::ModeChanged { mode_id },
            } if update_sid == session_id => {
                if let Some(mode) = live
                    .iter_mut()
                    .find(|opt| opt.category == ConfigCategory::Mode)
                {
                    mode.current_value = mode_id;
                }
                Ok(None)
            }
            WireFrame::PermissionRequest(req) => {
                // Never carry a pre-prompt permission request into the new turn's prompt loop.
                self.send_permission_cancelled(req.rpc_id).await?;
                Ok(None)
            }
            WireFrame::QuestionRequest { question, .. } => {
                self.send_json(&question::reply(question.id.number, None))
                    .await?;
                Ok(None)
            }
            WireFrame::QuestionWithdrawn { .. } => Ok(None),
            WireFrame::UnknownServerRequest { id, .. } => {
                self.send_method_not_found(id).await?;
                Ok(None)
            }
            WireFrame::SignedOut => Err(Problem::SignedOut {
                agent: self.agent_name.clone(),
                hint: self.auth_hint.clone(),
            }),
            WireFrame::Eof => Err(Problem::Failed(format!(
                "{} exited before starting the ACP turn.",
                self.agent_name
            ))),
            WireFrame::ProtocolError(msg) => Err(Problem::Failed(self.redactor.redact_all(&msg))),
            other => Ok(Some(other)),
        }
    }

    pub fn capabilities(&self) -> Option<&AgentCapabilities> {
        self.capabilities.as_ref()
    }

    pub async fn initialize(&mut self) -> Result<Initialized, Problem> {
        let Reply::Initialized(result) = self
            .request_with_timeout(
                Request::Initialize,
                initialization_params(),
                INITIALIZE_TIMEOUT,
            )
            .await?
        else {
            unreachable!("initialize decodes its own reply")
        };
        if result.protocol_version != PROTOCOL_VERSION {
            return Err(Problem::Failed(format!(
                "{} offered unsupported ACP version {} (expected {PROTOCOL_VERSION}).",
                self.agent_name, result.protocol_version
            )));
        }
        let capabilities = AgentCapabilities {
            load_session: result.agent_capabilities.load_session
                || result
                    .agent_capabilities
                    .session_capabilities
                    .load
                    .is_some(),
            list_sessions: result
                .agent_capabilities
                .session_capabilities
                .list
                .is_some(),
            resume_session: result
                .agent_capabilities
                .session_capabilities
                .resume
                .is_some(),
            close_session: result
                .agent_capabilities
                .session_capabilities
                .close
                .is_some(),
            logout_supported: result.agent_capabilities.auth.logout.is_some(),
            system_prompt_append: result
                .agent_capabilities
                .meta
                .antigravity
                .system_prompt
                .append
                || result.agent_capabilities.meta.system_prompt.append
                || result
                    .agent_capabilities
                    .session_capabilities
                    .system_prompt
                    .is_some(),
            standard_system_prompt: result
                .agent_capabilities
                .session_capabilities
                .system_prompt
                .is_some(),
            auth_methods: auth_methods(result.auth_methods, &self.redactor),
            mcp: match result.agent_capabilities.mcp_capabilities {
                Some(RawMcpCapabilities::Offered(offered)) => offered,
                _ => McpCapabilities::default(),
            },
            prompt: match result.agent_capabilities.prompt_capabilities {
                Some(RawPromptCapabilities::Offered(offered)) => offered,
                _ => PromptCapabilities::default(),
            },
        };
        self.capabilities = Some(capabilities.clone());
        Ok(Initialized { capabilities })
    }

    pub async fn session_new(
        &mut self,
        cwd: &Path,
        mcp_servers: &[McpServer],
        system_append: Option<&str>,
    ) -> Result<OpenedSession, Problem> {
        self.outbound.require_cwd(cwd)?;
        let mcp_servers = self.checked_mcp_servers(cwd, mcp_servers).await?;
        let mut params = serde_json::to_value(NewSessionParams {
            cwd,
            mcp_servers: &mcp_servers,
        })
        .map_err(|error| {
            Problem::Failed(format!(
                "Cannot encode ACP session/new paths for {}: {error}",
                self.agent_name
            ))
        })?;
        if let Some(system) = system_append {
            let system = self.redactor.redact_all(system);
            if self
                .capabilities
                .as_ref()
                .is_some_and(|capabilities| capabilities.standard_system_prompt)
            {
                params["systemPrompt"] = json!({
                    "mode": "append",
                    "content": [{ "type": "text", "text": system }],
                });
            } else {
                params["_meta"] = json!({
                    "antigravity": { "systemPrompt": { "append": system } },
                    "systemPrompt": { "append": system }
                });
            }
        }
        let Reply::Opened(raw) = self
            .request_with_timeout(Request::New, params, SESSION_OPEN_TIMEOUT)
            .await?
        else {
            unreachable!("session/new decodes its own reply")
        };
        self.received_session(raw)
    }

    fn received_session(&self, raw: RawSession) -> Result<OpenedSession, Problem> {
        let session = normalize_session(raw);
        if safe_label(&self.redactor, &session.session_id) != session.session_id {
            return Err(Problem::Failed(
                "ACP returned an unsafe session identifier.".into(),
            ));
        }
        Ok(OpenedSession {
            config_options: super::transport::redact_options(
                &session.config_options,
                &self.redactor,
            ),
            ..session
        })
    }

    pub async fn set_config_option(
        &mut self,
        session_id: &str,
        option: (&str, ConfigKind),
        value: &str,
    ) -> Result<Vec<ConfigOption>, Problem> {
        let (config_id, kind) = option;
        let params = match kind {
            ConfigKind::Select => json!({
                "sessionId": session_id,
                "configId": config_id,
                "value": value,
            }),
            ConfigKind::Boolean => json!({
                "sessionId": session_id,
                "configId": config_id,
                "type": "boolean",
                "value": value == "true",
            }),
        };
        let Reply::Configured(updated) = self
            .request_with_timeout(Request::Config, params, CONFIG_TIMEOUT)
            .await?
        else {
            unreachable!("config setter decodes its own reply")
        };
        Ok(super::transport::redact_options(
            &normalize_config_options(updated.config_options),
            &self.redactor,
        ))
    }

    pub async fn set_legacy_model(
        &mut self,
        session_id: &str,
        model_id: &str,
    ) -> Result<Option<String>, Problem> {
        let Reply::Model(model) = self
            .request_with_timeout(
                Request::Model,
                json!({ "sessionId": session_id, "modelId": model_id }),
                CONFIG_TIMEOUT,
            )
            .await?
        else {
            unreachable!("model setter decodes its own reply")
        };
        Ok(model.map(|model| safe_label(&self.redactor, &model)))
    }

    pub async fn set_legacy_mode(
        &mut self,
        session_id: &str,
        mode_id: &str,
    ) -> Result<Option<String>, Problem> {
        let request_id = self
            .send_request(
                Request::Mode,
                json!({ "sessionId": session_id, "modeId": mode_id }),
            )
            .await?;
        let mut observed_mode: Option<String> = None;
        let outcome = tokio::time::timeout(CONFIG_TIMEOUT, async {
            loop {
                match self.next_raw_frame("session/set_mode").await? {
                    WireFrame::UnknownServerRequest { id, .. } => {
                        self.send_method_not_found(id).await?;
                    }
                    WireFrame::PermissionRequest(req) => {
                        self.send_permission_cancelled(req.rpc_id).await?;
                    }
                    WireFrame::QuestionRequest { question, .. } => {
                        self.send_json(&question::reply(question.id.number, None))
                            .await?;
                    }
                    WireFrame::QuestionWithdrawn { .. } => {}
                    WireFrame::Update {
                        session_id: update_sid,
                        event,
                    } if update_sid == session_id => match event {
                        SessionEvent::ModeChanged { ref mode_id } => {
                            observed_mode = (!mode_id.is_empty()).then(|| mode_id.clone());
                            self.record_config_update(update_sid, event);
                        }
                        // The newest list says which mode is current, or that none is.
                        SessionEvent::ConfigOptionsUpdated { ref options } => {
                            observed_mode = options
                                .iter()
                                .find(|opt| opt.category == ConfigCategory::Mode)
                                .map(|opt| opt.current_value.clone());
                            self.record_config_update(update_sid, event);
                        }
                        _ => {}
                    },
                    WireFrame::Response {
                        id,
                        reply: Reply::Mode(mode),
                    } if id == request_id => {
                        return Ok(mode
                            .or(observed_mode)
                            .map(|mode| safe_label(&self.redactor, &mode)));
                    }
                    WireFrame::Error { id, error } if id == request_id => {
                        return Err(error.classify(
                            &self.agent_name,
                            &self.auth_hint,
                            "session/set_mode",
                            &self.redactor,
                        ));
                    }
                    WireFrame::SignedOut => {
                        return Err(Problem::SignedOut {
                            agent: self.agent_name.clone(),
                            hint: self.auth_hint.clone(),
                        });
                    }
                    WireFrame::Eof => {
                        return Err(Problem::Failed(format!(
                            "{} exited while handling ACP session/set_mode.",
                            self.agent_name
                        )));
                    }
                    WireFrame::ProtocolError(msg) => {
                        return Err(Problem::Failed(self.redactor.redact_all(&msg)));
                    }
                    WireFrame::Update { .. }
                    | WireFrame::TerminalOutput { .. }
                    | WireFrame::Response { .. }
                    | WireFrame::Error { .. } => {}
                }
            }
        })
        .await;
        outcome.unwrap_or_else(|_| {
            Err(Problem::Failed(format!(
                "{} timed out while handling ACP session/set_mode.",
                self.agent_name
            )))
        })
    }

    /// Apply user-selected `configOptions` in dependency order:
    /// `model` -> refresh live options -> `mode` -> `thought_level` -> rest.
    ///
    /// Falls back with a `Notice` only when a previously saved `model` or `thought_level`
    /// disappeared from the live list; **aborts with `Problem::ModeMismatch`** if a user-selected
    /// `mode` is missing or mismatched. A reported configuration is never host authority.
    pub async fn apply_config_options(
        &mut self,
        session: &OpenedSession,
        requested: &[ConfigSelection],
    ) -> Result<AppliedConfig, Problem> {
        if requested.iter().any(|choice| {
            safe_label(&self.redactor, &choice.id) != choice.id
                || safe_label(&self.redactor, &choice.value) != choice.value
        }) {
            return Err(Problem::Failed(
                "An ACP configuration selection contained unsafe text.".into(),
            ));
        }
        let mut live = session.config_options.clone();
        self.config_updates.clear();
        self.drain_pending_config_updates(&session.session_id, &mut live)
            .await?;
        let mut notices = Vec::new();
        // Each selection's category as first read: a mode stays a mode even if a later refresh
        // drops the option that named it.
        // Whether the kind is known at all: saved with the selection or read off a live option.
        let mut ordered: Vec<(u8, ConfigCategory, bool, &ConfigSelection)> = requested
            .iter()
            .map(|sel| {
                let known = sel.category.or_else(|| {
                    live.iter()
                        .find(|opt| opt.id == sel.id)
                        .map(|opt| opt.category)
                });
                let category = known.unwrap_or_else(|| infer_category(&sel.id, None));
                (category.apply_rank(), category, known.is_some(), sel)
            })
            .collect();
        ordered.sort_by_key(|(rank, _, _, _)| *rank);

        let mut effective = Vec::new();
        // The modes asked for, by option ID: a later setter can replace the whole list.
        let mut modes = Vec::new();
        for (_, first_category, known, selection) in ordered {
            let refreshed = selection
                .category
                .or_else(|| {
                    live.iter()
                        .find(|opt| opt.id == selection.id)
                        .map(|opt| opt.category)
                })
                .unwrap_or_else(|| infer_category(&selection.id, None));
            let inferred_cat = if first_category == ConfigCategory::Mode {
                ConfigCategory::Mode
            } else {
                refreshed
            };

            // Match the exact selected option ID first. Only non-Mode options may fall back to
            // matching by category (e.g. a migrated legacy `model` / `thought_level` selection);
            // a Mode selection never silently substitutes another Mode option.
            let Some(current_opt) = live
                .iter()
                .find(|opt| opt.id == selection.id)
                .or_else(|| {
                    (inferred_cat != ConfigCategory::Mode)
                        .then_some(selection.category)
                        .flatten()
                        .filter(|cat| *cat != ConfigCategory::Other)
                        .and_then(|cat| live.iter().find(|opt| opt.category == cat))
                })
                .cloned()
            else {
                if inferred_cat == ConfigCategory::Mode {
                    return Err(Problem::ModeMismatch {
                        requested: selection.value.clone(),
                        actual: None,
                    });
                }
                // Neither saved nor advertised with a kind, it could have been the mode the
                // person chose; the turn stops rather than run under the agent default.
                if !known {
                    return Err(Problem::Failed(format!(
                        "{} no longer offers the saved option {:?}, which could have been its mode; choose the agent's options again.",
                        self.agent_name, selection.id
                    )));
                }
                notices.push(format!(
                    "Saved option {:?} is no longer advertised by {}; using the agent default.",
                    selection.id, self.agent_name
                ));
                continue;
            };

            // A mode is satisfied only by an option the agent calls a mode; another option with
            // the same ID never stands in for it. Likewise, a legacy saved selection with no
            // recorded category (whose ID is not unambiguously model/thought_level) could have
            // been saved as a mode: refuse to let the agent reclassify it as non-mode.
            if inferred_cat == ConfigCategory::Mode && current_opt.category != ConfigCategory::Mode
            {
                return Err(Problem::ModeMismatch {
                    requested: selection.value.clone(),
                    actual: None,
                });
            }
            if selection.category.is_none()
                && current_opt.category != ConfigCategory::Mode
                && !matches!(
                    infer_category(&selection.id, None),
                    ConfigCategory::Model | ConfigCategory::ThoughtLevel
                )
            {
                return Err(Problem::Failed(format!(
                    "Saved option {:?} on {} has no recorded category and may have been a mode; choose the agent's options again.",
                    selection.id, self.agent_name
                )));
            }
            let is_mode = current_opt.category == ConfigCategory::Mode;
            let choice_exists = current_opt
                .choices
                .iter()
                .any(|choice| choice.value == selection.value);
            if !choice_exists {
                if is_mode {
                    return Err(Problem::ModeMismatch {
                        requested: selection.value.clone(),
                        actual: Some(current_opt.current_value.clone()),
                    });
                }
                notices.push(format!(
                    "Saved {} {:?} is no longer available on {}; fell back to {:?}.",
                    current_opt.name, selection.value, self.agent_name, current_opt.current_value
                ));
                effective.push(ConfigSelection {
                    id: current_opt.id.clone(),
                    value: current_opt.current_value.clone(),
                    category: Some(current_opt.category),
                });
                continue;
            }

            // A mode report is display data, never a substitute for asking the agent to
            // apply the person's choice. Its acknowledgement is protocol consistency,
            // not proof of native sandboxing or authority for an ACP permission reply.
            if is_mode || current_opt.current_value != selection.value {
                if session.uses_legacy_models && current_opt.category == ConfigCategory::Model {
                    let confirmed = self
                        .set_legacy_model(&session.session_id, &selection.value)
                        .await?;
                    let actual_model = confirmed.unwrap_or_else(|| selection.value.clone());
                    if let Some(opt) = live.iter_mut().find(|opt| opt.id == current_opt.id) {
                        opt.current_value = actual_model;
                    }
                    self.absorb_config_updates(&session.session_id, &mut live);
                } else if session.uses_legacy_modes && is_mode {
                    let confirmed = self
                        .set_legacy_mode(&session.session_id, &selection.value)
                        .await?;
                    if confirmed.as_deref() != Some(selection.value.as_str()) {
                        return Err(Problem::ModeMismatch {
                            requested: selection.value.clone(),
                            actual: confirmed,
                        });
                    }
                    if let Some(opt) = live.iter_mut().find(|opt| opt.id == current_opt.id) {
                        opt.current_value = selection.value.clone();
                    }
                    self.absorb_config_updates(&session.session_id, &mut live);
                } else {
                    live = self
                        .set_config_option(
                            &session.session_id,
                            (&current_opt.id, current_opt.kind),
                            &selection.value,
                        )
                        .await?;
                    // The answer is newer than anything reported while it was awaited.
                    self.config_updates.clear();
                    let confirmed = live
                        .iter()
                        .find(|opt| opt.id == current_opt.id)
                        .map(|opt| opt.current_value.as_str());
                    if confirmed != Some(selection.value.as_str()) {
                        if is_mode {
                            return Err(Problem::ModeMismatch {
                                requested: selection.value.clone(),
                                actual: confirmed.map(str::to_owned),
                            });
                        }
                        return Err(Problem::Failed(format!(
                            "{} did not confirm {} = {:?}.",
                            self.agent_name, current_opt.id, selection.value
                        )));
                    }
                }
            }
            if is_mode {
                modes.push((current_opt.id.clone(), selection.value.clone()));
            }
            effective.push(ConfigSelection {
                id: current_opt.id,
                value: selection.value.clone(),
                category: Some(current_opt.category),
            });
        }
        // Surface a reported mode change instead of silently ignoring it. This consistency
        // check does not grant permissions or establish what native tools can do.
        self.drain_pending_config_updates(&session.session_id, &mut live)
            .await?;
        for (id, requested) in modes {
            let actual = live
                .iter()
                .find(|opt| opt.id == id && opt.category == ConfigCategory::Mode)
                .map(|opt| opt.current_value.clone());
            if actual.as_deref() != Some(requested.as_str()) {
                return Err(Problem::ModeMismatch { requested, actual });
            }
        }
        // Recheck already-confirmed non-mode options (model, thought level, etc.): a later setter
        // or update may replace the full live option list and reset an earlier choice, which must
        // surface explicitly rather than proceed silently.
        notices.extend(reconcile_non_mode_options(
            &self.agent_name,
            &live,
            &mut effective,
        ));

        Ok(AppliedConfig {
            live_options: live,
            effective_selections: effective,
            notices,
        })
    }

    /// Take in what the agent reported for `session_id` while a legacy setter waited: a replaced
    /// option list, or a mode it switched to. Another session's updates say nothing of this one.
    fn absorb_config_updates(&mut self, session_id: &str, live: &mut Vec<ConfigOption>) {
        let updates = std::mem::take(&mut self.config_updates);
        for (_, event) in updates
            .into_iter()
            .filter(|(update_session, _)| update_session == session_id)
        {
            match event {
                SessionEvent::ConfigOptionsUpdated { options } => *live = options,
                SessionEvent::ModeChanged { mode_id } => {
                    if let Some(mode) = live
                        .iter_mut()
                        .find(|opt| opt.category == ConfigCategory::Mode)
                    {
                        mode.current_value = mode_id;
                    }
                }
                _ => {}
            }
        }
    }

    /// Inspect advertised models (and per-model thought levels when supported) for probes/CLI.
    pub async fn inspect_models(
        &mut self,
        cwd: &Path,
    ) -> Result<(Vec<ListedModel>, Vec<ConfigOption>), Problem> {
        self.initialize().await?;
        let session = self.session_new(cwd, &[], None).await?;
        let mut config = session.config_options.clone();
        let Some(model_opt) = config
            .iter()
            .find(|opt| opt.category == ConfigCategory::Model)
            .cloned()
        else {
            return Ok((Vec::new(), config));
        };
        let mut models = listed_models(&config, &[]);
        if !session.uses_legacy_models {
            for model in models
                .iter_mut()
                .filter(|model| model.slug.as_str() != model_opt.current_value)
            {
                if let Ok(updated) = self
                    .set_config_option(
                        &session.session_id,
                        (&model_opt.id, model_opt.kind),
                        model.slug.as_str(),
                    )
                    .await
                {
                    config = updated;
                    *model = listed_with_thought(model, &config);
                }
            }
        }
        Ok((models, session.config_options))
    }

    pub async fn logout(&mut self) -> Result<(), Problem> {
        let init = self.initialize().await?;
        if !init.capabilities.logout_supported {
            return Err(Problem::Failed(format!(
                "This {} CLI does not offer ACP sign-out. Sign out directly in the CLI (for example `/logout`).",
                self.agent_name
            )));
        }
        self.request_with_timeout(Request::Logout, json!({}), INITIALIZE_TIMEOUT)
            .await?;
        Ok(())
    }

    /// Ask the agent to sign itself in with one of the methods it advertised; it may open a
    /// browser and wait for the person there.
    pub async fn authenticate(&mut self, method: &str) -> Result<(), Problem> {
        let init = self.initialize().await?;
        if !init
            .capabilities
            .auth_methods
            .iter()
            .any(|offered| offered.id == method)
        {
            return Err(Problem::Failed(format!(
                "{} does not offer that way to sign in.",
                self.agent_name
            )));
        }
        self.request_with_timeout(
            Request::Authenticate,
            json!({ "methodId": method }),
            AUTHENTICATE_TIMEOUT,
        )
        .await?;
        Ok(())
    }

    pub async fn start_prompt(&mut self, session_id: &str, text: &str) -> Result<u64, Problem> {
        self.start_prompt_with(session_id, text, &[]).await
    }

    /// Whether this agent accepts `attachments` with a prompt, and why not
    /// ([`prompt_attachments`]).
    pub fn check_attachments(&self, attachments: &[ContentBlock]) -> Result<(), Problem> {
        self.attachment_blocks(attachments).map(drop)
    }

    fn attachment_blocks(&self, attachments: &[ContentBlock]) -> Result<Vec<Value>, Problem> {
        if attachments.is_empty() {
            return Ok(Vec::new());
        }
        let accepts = self
            .capabilities
            .as_ref()
            .map(|capabilities| capabilities.prompt)
            .unwrap_or_default();
        prompt_attachments(attachments, accepts, &self.agent_name, &self.redactor)
            .map_err(Problem::Failed)
    }

    /// Send a prompt: its text, then its attachments in order.
    pub async fn start_prompt_with(
        &mut self,
        session_id: &str,
        text: &str,
        attachments: &[ContentBlock],
    ) -> Result<u64, Problem> {
        let mut prompt = vec![json!({ "type": "text", "text": self.redactor.redact_all(text) })];
        prompt.extend(self.attachment_blocks(attachments)?);
        let result = self
            .send_request(
                Request::Prompt,
                json!({
                    "sessionId": session_id,
                    "prompt": prompt,
                }),
            )
            .await;
        if result.is_err() {
            self.clear_active_prompt();
        }
        result
    }

    /// Receive the next FIFO frame while a prompt is active. Automatically answers unknown
    /// server requests with `-32601` so the caller only sees updates, permissions, and prompt end.
    pub async fn next_prompt_frame(
        &mut self,
        prompt_request_id: u64,
        session_id: &str,
    ) -> Result<PromptFrame, Problem> {
        match self
            .next_prompt_frame_until(prompt_request_id, session_id, pending::<Infallible>())
            .await?
        {
            Continue(frame) => Ok(frame),
            Break(never) => match never {},
        }
    }

    /// Wait for a prompt frame or an interruption while idle between frames. Once a
    /// request is read, finish any automatic reply before polling the interruption again.
    /// Racing the whole receive-and-reply operation would discard a request if the
    /// interruption fired during outbound trust revalidation or the pipe write.
    pub async fn next_prompt_frame_until<T>(
        &mut self,
        prompt_request_id: u64,
        session_id: &str,
        interrupt: impl Future<Output = T>,
    ) -> Result<ControlFlow<T, PromptFrame>, Problem> {
        tokio::pin!(interrupt);
        loop {
            let frame = tokio::select! {
                biased;
                event = &mut interrupt => return Ok(Break(event)),
                frame = self.next_raw_frame("session/prompt") => frame?,
            };
            if let Some(frame) = self
                .prompt_frame(prompt_request_id, session_id, frame)
                .await?
            {
                return Ok(Continue(frame));
            }
        }
    }

    /// Hand one frame of an active prompt to the caller, or answer it here and return `None`:
    /// requests of another prompt or session, unknown requests, and updates of another session.
    async fn prompt_frame(
        &mut self,
        prompt_request_id: u64,
        session_id: &str,
        frame: WireFrame,
    ) -> Result<Option<PromptFrame>, Problem> {
        Ok(match frame {
            WireFrame::Update {
                session_id: sid,
                event,
            } if sid == session_id => Some(PromptFrame::Update(event)),
            // The reader has already turned output chunks into redacted updates.
            WireFrame::Update { .. } | WireFrame::TerminalOutput { .. } => None,
            WireFrame::PermissionRequest(mut req)
                if req.session_id == session_id
                    && safe_label(&self.redactor, &req.session_id) == req.session_id
                    && req.rpc_id.observed_prompt == prompt_request_id
                    && self.signals.active_prompt_id.load(Ordering::SeqCst)
                        == prompt_request_id =>
            {
                req.rpc_id.grant = Some(Arc::new(PermissionGrant {
                    connection: self.id,
                    prompt: prompt_request_id,
                    options: req
                        .options
                        .iter()
                        .map(|opt| opt.option_id.clone())
                        .collect(),
                    spent: AtomicBool::new(false),
                }));
                Some(PromptFrame::Permission(req))
            }
            WireFrame::PermissionRequest(req) => {
                self.send_permission_cancelled(req.rpc_id).await?;
                None
            }
            WireFrame::QuestionRequest {
                session_id: sid,
                mut question,
            } if sid == session_id
                && question.id.prompt == prompt_request_id
                && self.signals.active_prompt_id.load(Ordering::SeqCst) == prompt_request_id =>
            {
                question.id.connection = self.id;
                Some(PromptFrame::Question(question))
            }
            WireFrame::QuestionRequest { question, .. } => {
                self.send_json(&question::reply(question.id.number, None))
                    .await?;
                None
            }
            WireFrame::QuestionWithdrawn {
                session_id: sid,
                mut id,
            } if sid == session_id && id.prompt == prompt_request_id => {
                id.connection = self.id;
                Some(PromptFrame::QuestionWithdrawn(id))
            }
            WireFrame::QuestionWithdrawn { .. } => None,
            WireFrame::UnknownServerRequest { id, .. } => {
                self.send_method_not_found(id).await?;
                None
            }
            WireFrame::Response {
                id,
                reply: Reply::Prompt(reason),
            } if id == prompt_request_id => Some(PromptFrame::Finished(reason)),
            WireFrame::Error { id, error } if id == prompt_request_id => {
                return Err(error.classify(
                    &self.agent_name,
                    &self.auth_hint,
                    "session/prompt",
                    &self.redactor,
                ));
            }
            WireFrame::SignedOut => {
                return Err(Problem::SignedOut {
                    agent: self.agent_name.clone(),
                    hint: self.auth_hint.clone(),
                });
            }
            WireFrame::Eof => {
                return Err(Problem::Failed(format!(
                    "{} exited while handling ACP session/prompt.",
                    self.agent_name
                )));
            }
            WireFrame::ProtocolError(msg) => return Err(Problem::Failed(msg)),
            WireFrame::Response { .. } | WireFrame::Error { .. } => None,
        })
    }

    /// Send ACP `session/request_permission` `selected` outcome on the wire.
    pub async fn send_permission_selected(
        &mut self,
        rpc_id: PermissionId,
        option_id: &str,
    ) -> Result<(), Problem> {
        let rechecked = self.recheck_permission_reply().await?;
        self.send_rechecked_permission_selected(rechecked, rpc_id, option_id)
            .await
    }

    /// Revalidate the admitted launch and workspace for a permission reply. This is the costly
    /// part of a reply, so a caller that must write the reply under a lock pays it first.
    pub async fn recheck_permission_reply(&mut self) -> Result<Rechecked, Problem> {
        self.outbound.recheck(None, &self.redactor).await
    }

    /// Send `selected` for a permission after [`Self::recheck_permission_reply`]. The grant is
    /// still checked here, against the prompt as it is when the reply is written.
    pub async fn send_rechecked_permission_selected(
        &mut self,
        rechecked: Rechecked,
        rpc_id: PermissionId,
        option_id: &str,
    ) -> Result<(), Problem> {
        self.outbound
            .send_rechecked(
                rechecked,
                &permission_selected_reply(rpc_id.wire, option_id),
                &self.agent_name,
                STDIN_WRITE_TIMEOUT,
                || {
                    // Trust revalidation may take time. Check prompt completion after it, not
                    // before it, so an already-queued completion still wins over approval.
                    let valid = rpc_id.grant.is_some_and(|grant| {
                        grant.connection == self.id
                            && grant.prompt == self.signals.active_prompt_id.load(Ordering::SeqCst)
                            && !self.signals.prompt_end_queued.load(Ordering::SeqCst)
                            && grant
                                .options
                                .iter()
                                .filter(|id| id.as_str() == option_id)
                                .count()
                                == 1
                            && !grant.spent.swap(true, Ordering::SeqCst)
                    });
                    if valid {
                        Ok(())
                    } else {
                        Err(Problem::Failed(
                            "ACP permission choice does not match a live request.".into(),
                        ))
                    }
                },
            )
            .await
    }

    /// Send ACP `session/request_permission` `cancelled` outcome per ACP v1 spec.
    pub async fn send_permission_cancelled(&mut self, rpc_id: PermissionId) -> Result<(), Problem> {
        if let Some(grant) = rpc_id.grant
            && (grant.connection != self.id
                || Some(grant.prompt) != self.last_prompt_id
                || grant.spent.swap(true, Ordering::SeqCst))
        {
            return Ok(());
        }
        self.send_json(&permission_cancelled_reply(rpc_id.wire))
            .await
    }

    /// Answer a bundled question once. `false` means it was withdrawn or already settled.
    pub async fn send_question_response(
        &mut self,
        id: QuestionId,
        answers: Option<&[QuestionAnswer]>,
    ) -> Result<bool, Problem> {
        if id.connection != self.id || Some(id.prompt) != self.last_prompt_id {
            return Ok(false);
        }
        let answers = answers.map(|answers| {
            answers
                .iter()
                .map(|answer| QuestionAnswer {
                    choices: answer.choices.clone(),
                    text: self.redactor.redact_all(&answer.text),
                })
                .collect::<Vec<_>>()
        });
        let mut closed = false;
        let sent = self
            .outbound
            .send(
                &question::reply(id.number, answers.as_deref()),
                &self.agent_name,
                &self.redactor,
                || {
                    let ended = self.signals.prompt_end_queued.load(Ordering::SeqCst)
                        || self.signals.active_prompt_id.load(Ordering::SeqCst) != id.prompt;
                    if (answers.is_some() && ended)
                        || self
                            .signals
                            .question_live
                            .compare_exchange(id.number, 0, Ordering::SeqCst, Ordering::SeqCst)
                            .is_err()
                    {
                        closed = true;
                        Err(Problem::Failed("ACP question is no longer open.".into()))
                    } else {
                        Ok(())
                    }
                },
            )
            .await;
        if closed {
            Ok(false)
        } else {
            sent.map(|()| true)
        }
    }

    /// Send `session/cancel` notification with bounded write timeout.
    pub async fn send_cancel(&mut self, session_id: &str) {
        let _ = self
            .outbound
            .send_with_write_timeout(
                &json!({
                    "jsonrpc": "2.0",
                    "method": "session/cancel",
                    "params": { "sessionId": session_id }
                }),
                &self.agent_name,
                &self.redactor,
                CANCEL_WRITE_GRACE,
                || Ok(()),
            )
            .await;
    }

    /// Drain the stopped prompt in order, relaying its final updates but never granting a
    /// permission. Stop owns the outcome even if the agent's completion raced cancellation.
    pub async fn drain_after_cancel(
        &mut self,
        prompt_request_id: u64,
        session_id: &str,
        mut update: impl FnMut(SessionEvent),
    ) {
        self.clear_active_prompt();
        // The grace bounds how long the agent stays silent: it restarts before each frame is
        // awaited, so the time this side takes over a frame (recording an update, revalidating
        // its authority to answer a late request, writing that answer) never counts against
        // the agent, and an answer the agent is owed is always written before Stop settles.
        // A count, not a clock, ends an agent that keeps sending after Stop.
        for _ in 0..CANCEL_DRAIN_FRAMES {
            let frame = tokio::select! {
                biased;
                () = tokio::time::sleep(PROMPT_CANCEL_GRACE) => break,
                frame = self.next_raw_frame("session/prompt") => frame,
            };
            let Ok(frame) = frame else { break };
            match self
                .prompt_frame(prompt_request_id, session_id, frame)
                .await
            {
                Ok(None | Some(PromptFrame::QuestionWithdrawn(_))) => {}
                Ok(Some(PromptFrame::Update(event))) => update(event),
                Ok(Some(PromptFrame::Permission(req))) => {
                    if self.send_permission_cancelled(req.rpc_id).await.is_err() {
                        break;
                    }
                }
                Ok(Some(PromptFrame::Question(question))) => {
                    if self
                        .send_question_response(question.id, None)
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(Some(PromptFrame::Finished(_))) | Err(_) => break,
            }
        }
    }

    async fn send_method_not_found(&mut self, id: RpcId) -> Result<(), Problem> {
        self.send_json(&method_not_found_reply(id)).await
    }

    async fn request_with_timeout(
        &mut self,
        request: Request,
        params: Value,
        timeout: Duration,
    ) -> Result<Reply, Problem> {
        let method = request.method();
        let trace = platform::e2e_trace::Phase::begin(method);
        let request_id = self.send_request(request, params).await?;
        trace.mark("awaiting reply");
        let outcome = tokio::time::timeout(timeout, async {
            loop {
                match self.next_raw_frame(method).await? {
                    WireFrame::UnknownServerRequest { id, .. } => {
                        self.send_method_not_found(id).await?;
                    }
                    WireFrame::PermissionRequest(req) => {
                        self.send_permission_cancelled(req.rpc_id).await?;
                    }
                    WireFrame::QuestionRequest { question, .. } => {
                        self.send_json(&question::reply(question.id.number, None))
                            .await?;
                    }
                    WireFrame::QuestionWithdrawn { .. } => {}
                    WireFrame::Response { id, reply } if id == request_id => return Ok(reply),
                    WireFrame::Error { id, error } if id == request_id => {
                        return Err(error.classify(
                            &self.agent_name,
                            &self.auth_hint,
                            method,
                            &self.redactor,
                        ));
                    }
                    WireFrame::SignedOut => {
                        return Err(Problem::SignedOut {
                            agent: self.agent_name.clone(),
                            hint: self.auth_hint.clone(),
                        });
                    }
                    WireFrame::Eof => {
                        return Err(Problem::Failed(format!(
                            "{} exited while handling ACP {method}.",
                            self.agent_name
                        )));
                    }
                    WireFrame::ProtocolError(msg) => {
                        return Err(Problem::Failed(self.redactor.redact_all(&msg)));
                    }
                    WireFrame::Update {
                        session_id,
                        event:
                            event @ (SessionEvent::ConfigOptionsUpdated { .. }
                            | SessionEvent::ModeChanged { .. }),
                    } => self.record_config_update(session_id, event),
                    WireFrame::Update { .. }
                    | WireFrame::TerminalOutput { .. }
                    | WireFrame::Response { .. }
                    | WireFrame::Error { .. } => {}
                }
            }
        })
        .await;
        trace.mark(match &outcome {
            Ok(Ok(_)) => "reply ok",
            Ok(Err(_)) => "reply error",
            Err(_) => "reply deadline",
        });
        trace.done();
        outcome.unwrap_or_else(|_| {
            Err(Problem::Failed(format!(
                "{} timed out while handling ACP {method}.",
                self.agent_name
            )))
        })
    }

    fn record_config_update(&mut self, session_id: String, event: SessionEvent) {
        match &event {
            SessionEvent::ConfigOptionsUpdated { .. } => {
                // A full option list supersedes every earlier config/mode update for this session.
                self.config_updates.retain(|(sid, _)| sid != &session_id);
            }
            SessionEvent::ModeChanged { .. } => {
                // Only the latest mode change for this session matters after any full list.
                self.config_updates.retain(|(sid, existing)| {
                    !(sid == &session_id && matches!(existing, SessionEvent::ModeChanged { .. }))
                });
            }
            _ => return,
        }
        if self.config_updates.len() >= MAX_CONFIG_UPDATES {
            self.config_updates.remove(0);
        }
        self.config_updates.push((session_id, event));
    }

    async fn send_request(&mut self, request: Request, params: Value) -> Result<u64, Problem> {
        let trace = platform::e2e_trace::Phase::begin(request.method());
        self.next_request_id += 1;
        let id = self.next_request_id;
        self.outbound
            .send(
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": request.method(),
                    "params": params,
                }),
                &self.agent_name,
                &self.redactor,
                || {
                    self.signals.engaged.store(true, Ordering::SeqCst);
                    *self.signals.request.lock().expect("ACP request lock") = Some((id, request));
                    if matches!(request, Request::Prompt) {
                        let mut server_ids = self
                            .signals
                            .server_ids
                            .lock()
                            .expect("ACP permission ID lock");
                        server_ids.clear();
                        self.last_prompt_id = Some(id);
                        self.signals
                            .prompt_end_queued
                            .store(false, Ordering::SeqCst);
                        self.signals.active_prompt_id.store(id, Ordering::SeqCst);
                    }
                    Ok(())
                },
            )
            .await?;
        trace.mark("frame written");
        trace.done();
        Ok(id)
    }

    async fn send_json(&mut self, value: &Value) -> Result<(), Problem> {
        self.outbound
            .send(value, &self.agent_name, &self.redactor, || Ok(()))
            .await
    }

    async fn next_raw_frame(&mut self, method: &str) -> Result<WireFrame, Problem> {
        if let Some(frame) = self.buffered_frames.pop_front() {
            return Ok(frame);
        }
        self.frames.recv().await.ok_or_else(|| {
            Problem::Failed(format!(
                "{} exited while handling ACP {method}.",
                self.agent_name
            ))
        })
    }
}

/// Legacy setters may report the new selection directly, under a nested legacy field, or
/// as part of a modern options list. An empty reply does not claim a selection.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawLegacyReply {
    current_model_id: Option<String>,
    model_id: Option<String>,
    current_mode_id: Option<String>,
    mode_id: Option<String>,
    models: Option<RawLegacyModels>,
    modes: Option<RawLegacyModes>,
    #[serde(default)]
    config_options: Vec<RawConfigOption>,
}

impl RawLegacyReply {
    fn model(self) -> Option<String> {
        self.current_model_id
            .or(self.model_id)
            .filter(|id| !id.is_empty())
            .or_else(|| {
                self.models
                    .map(|models| models.current_model_id)
                    .filter(|id| !id.is_empty())
            })
            .or_else(|| legacy_option(self.config_options, ConfigCategory::Model))
    }

    fn mode(self) -> Option<String> {
        self.current_mode_id
            .or(self.mode_id)
            .filter(|id| !id.is_empty())
            .or_else(|| {
                self.modes
                    .map(|modes| modes.current_mode_id)
                    .filter(|id| !id.is_empty())
            })
            .or_else(|| legacy_option(self.config_options, ConfigCategory::Mode))
    }
}

fn legacy_option(raw: Vec<RawConfigOption>, category: ConfigCategory) -> Option<String> {
    normalize_config_options(raw)
        .into_iter()
        .find(|option| option.category == category && !option.current_value.is_empty())
        .map(|option| option.current_value)
}

/// A private wire client for an isolated catalog invocation, with no conversation surface.
pub(crate) struct IsolatedConnection {
    connection: Connection,
    kind: Option<crate::native::Kind>,
}

impl IsolatedConnection {
    pub(crate) fn new(
        spec: &AgentSpec,
        stdout: ChildStdout,
        stdin: crate::process::AdmittedStdin,
        redactor: StreamRedactor,
        authority: IsolatedAuthority,
        bundled: Option<(crate::native::Kind, crate::native::Invocation)>,
    ) -> Self {
        if let Some((kind, invocation)) = bundled {
            let mut io = Some(crate::native::CliIo { stdout, stdin });
            let (stdout, stdin, task) =
                crate::native::start(
                    kind,
                    authority.cwd().to_owned(),
                    move |_| {
                        std::future::ready(io.take().map(crate::native::Link::Stdio).ok_or_else(
                            || "The isolated CLI has already opened its session.".into(),
                        ))
                    },
                    invocation.session_id,
                );
            let mut connection = Connection::new(
                spec,
                stdout,
                redactor,
                Authority::Isolated(authority),
                stdin,
            );
            connection.bridge_task = Some(task);
            Self {
                connection,
                kind: Some(kind),
            }
        } else {
            Self {
                connection: Connection::new(
                    spec,
                    stdout,
                    redactor,
                    Authority::Isolated(authority),
                    stdin,
                ),
                kind: None,
            }
        }
    }

    /// The agent's models, its options and what it accepts in a prompt.
    pub(crate) async fn inspect_models(
        &mut self,
    ) -> Result<(Vec<ListedModel>, Vec<ConfigOption>, PromptCapabilities), Problem> {
        let cwd = self.connection.outbound.cwd().to_owned();
        let (models, mut options) = self.connection.inspect_models(&cwd).await?;
        if self.kind == Some(crate::native::Kind::Codex) {
            // An isolated probe cannot select the actual workspace's initial permission mode.
            for mode in options
                .iter_mut()
                .filter(|option| option.category == ConfigCategory::Mode)
            {
                mode.current_value.clear();
                mode.choices
                    .retain(|choice| !crate::native::is_codex_profile(&choice.value));
            }
        }
        let prompt = self
            .connection
            .capabilities()
            .map(|capabilities| capabilities.prompt)
            .unwrap_or_default();
        Ok((models, options, prompt))
    }

    pub(crate) async fn logout(&mut self) -> Result<(), Problem> {
        self.connection.logout().await
    }

    pub(crate) async fn authenticate(&mut self, method: &str) -> Result<(), Problem> {
        self.connection.authenticate(method).await
    }

    pub(crate) fn mcp_capabilities(&self) -> Option<McpCapabilities> {
        self.connection.capabilities().map(|caps| caps.mcp)
    }

    /// The sign-in methods the agent advertised when it was initialized.
    pub(crate) fn auth_methods(&self) -> Vec<crate::AuthMethod> {
        self.connection
            .capabilities()
            .map(|capabilities| capabilities.auth_methods.clone())
            .unwrap_or_default()
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.reader_task.abort();
        if let Some(task) = &self.bridge_task {
            task.abort();
        }
    }
}

/// Reconcile active non-mode selections (model, thought level, etc.) against a newly received
/// `live` option list, returning explicit fallback notices for any option that changed or was
/// dropped.
pub fn reconcile_non_mode_options(
    agent_name: &str,
    live: &[ConfigOption],
    selections: &mut Vec<ConfigSelection>,
) -> Vec<String> {
    let mut notices = Vec::new();
    let mut reconciled = Vec::with_capacity(selections.len());
    for mut selection in std::mem::take(selections) {
        if selection.category == Some(ConfigCategory::Mode) {
            reconciled.push(selection);
            continue;
        }
        match live.iter().find(|opt| opt.id == selection.id) {
            Some(opt) if opt.current_value != selection.value => {
                notices.push(format!(
                    "{agent_name} changed {} from {:?} to {:?}.",
                    opt.name, selection.value, opt.current_value
                ));
                selection.value = opt.current_value.clone();
                reconciled.push(selection);
            }
            Some(_) => reconciled.push(selection),
            None => {
                notices.push(format!(
                    "{agent_name} dropped {} {:?}.",
                    selection.id, selection.value
                ));
            }
        }
    }
    *selections = reconciled;
    notices
}

/// Frames surfaced to the turn runner during an active `session/prompt`.
#[derive(Debug)]
pub enum PromptFrame {
    Update(SessionEvent),
    Permission(IncomingPermission),
    Question(IncomingQuestion),
    QuestionWithdrawn(QuestionId),
    Finished(StopReason),
}

/// Single stdout reader task enforcing strict FIFO receive-order barriers.
async fn stdout_reader_loop(
    stdout: impl AsyncRead + Unpin,
    tx: mpsc::Sender<WireFrame>,
    redactor: StreamRedactor,
    signals: Arc<ReaderSignals>,
) {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    let mut text = TextStream::new(redactor.clone());
    let mut terminals = TerminalStreams::new(redactor.clone());
    let mut messages = MessageIds::default();
    loop {
        line.clear();
        let read = match (&mut reader)
            .take(LINE_BYTES + 1)
            .read_until(b'\n', &mut line)
            .await
        {
            Ok(count) => count,
            Err(error) => {
                signals.prompt_end_queued.store(true, Ordering::SeqCst);
                let _ = tx
                    .send(WireFrame::ProtocolError(format!(
                        "Cannot read ACP output: {error}."
                    )))
                    .await;
                return;
            }
        };
        if read == 0 {
            if !text.finish(&tx).await || !terminals.finish(&tx).await {
                return;
            }
            signals.prompt_end_queued.store(true, Ordering::SeqCst);
            let _ = tx.send(WireFrame::Eof).await;
            return;
        }
        if line.len() as u64 > LINE_BYTES {
            signals.rx_lines.fetch_add(1, Ordering::SeqCst);
            signals.prompt_end_queued.store(true, Ordering::SeqCst);
            let _ = tx
                .send(WireFrame::ProtocolError(
                    "ACP agent wrote an oversized message (> 32 MiB).".into(),
                ))
                .await;
            return;
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let parsed = match parse_line(&line, &redactor, &signals) {
            Ok(Some(Parsed::Chunk {
                session_id,
                role,
                message_id,
                event,
            })) => {
                signals.rx_lines.fetch_add(1, Ordering::SeqCst);
                if !push_chunk(
                    &tx,
                    (&mut text, &mut terminals, &mut messages),
                    session_id,
                    (role, message_id),
                    event,
                )
                .await
                {
                    return;
                }
                signals
                    .thought_pending
                    .store(text.redactor.has_pending(), Ordering::SeqCst);
                continue;
            }
            Ok(Some(Parsed::Frame(frame))) => frame,
            Ok(None) => {
                signals.rx_lines.fetch_add(1, Ordering::SeqCst);
                continue;
            }
            Err(error) => {
                signals.rx_lines.fetch_add(1, Ordering::SeqCst);
                signals.prompt_end_queued.store(true, Ordering::SeqCst);
                let _ = tx.send(WireFrame::ProtocolError(error)).await;
                return;
            }
        };
        if let WireFrame::Update { session_id, event } = &parsed
            && state::is_state(event)
        {
            let idle = signals
                .reported
                .receive(session_id, event, &signals.engaged);
            if idle {
                continue;
            }
        }
        signals.rx_lines.fetch_add(1, Ordering::SeqCst);

        if matches!(parsed, WireFrame::SignedOut) {
            signals.prompt_end_queued.store(true, Ordering::SeqCst);
            let _ = tx.send(parsed).await;
            return;
        }

        let active_prompt = signals.active_prompt_id.load(Ordering::SeqCst);
        if active_prompt != 0
            && matches!(
                &parsed,
                WireFrame::Response { id, .. } | WireFrame::Error { id, .. } if *id == active_prompt
            )
        {
            signals.prompt_end_queued.store(true, Ordering::SeqCst);
        }

        match parsed {
            WireFrame::TerminalOutput {
                session_id,
                call_id,
                terminal_id,
                data,
                then,
            } => {
                text.barrier();
                // A call's first output follows the call; any other update follows the output.
                let (before, after) = match then {
                    Some(event @ SessionEvent::ToolCall { .. }) => (Some(event), None),
                    event => (None, event),
                };
                if let Some(event) = before
                    && !terminals.forward(&tx, session_id.clone(), event).await
                {
                    return;
                }
                if !terminals
                    .push(&tx, &session_id, &call_id, &terminal_id, &data)
                    .await
                {
                    return;
                }
                if let Some(event) = after
                    && !terminals.forward(&tx, session_id, event).await
                {
                    return;
                }
            }
            WireFrame::Update { session_id, event } => {
                text.barrier();
                if !terminals.forward(&tx, session_id, event).await {
                    return;
                }
            }
            frame => {
                if matches!(frame, WireFrame::Response { .. } | WireFrame::Error { .. }) {
                    if !text.finish(&tx).await || !terminals.finish(&tx).await {
                        return;
                    }
                } else {
                    text.barrier();
                }
                if tx.send(frame).await.is_err() {
                    return;
                }
            }
        }
        signals
            .thought_pending
            .store(text.redactor.has_pending(), Ordering::SeqCst);
    }
}

/// Send one message chunk on: text through its role's redacted stream, other content after the
/// text before it, and first a new message's start when it names another message.
async fn push_chunk(
    tx: &mpsc::Sender<WireFrame>,
    (text, terminals, messages): (&mut TextStream, &mut TerminalStreams, &mut MessageIds),
    session_id: String,
    (role, message_id): (MessageRole, Option<String>),
    event: SessionEvent,
) -> bool {
    if messages.starts_new(&session_id, role, message_id) {
        // The message before has ended: what it held back is its own end.
        if !text.finish(tx).await
            || !terminals
                .forward(tx, session_id.clone(), SessionEvent::NewMessage { role })
                .await
        {
            return false;
        }
    }
    match event {
        SessionEvent::UserMessageChunk { text: chunk } => {
            text.push(tx, session_id, TextKind::User, &chunk).await
        }
        SessionEvent::AgentMessageChunk { text: chunk } => {
            text.push(tx, session_id, TextKind::Message, &chunk).await
        }
        SessionEvent::AgentThoughtChunk { text: chunk } => {
            text.push(tx, session_id, TextKind::Thought, &chunk).await
        }
        event => {
            text.barrier();
            terminals.forward(tx, session_id, event).await
        }
    }
}

/// The message each role's last chunk named, per session, to tell where one message ends and
/// the next of the same role begins. Only a change between two named messages is a boundary.
#[derive(Default)]
struct MessageIds {
    last: Vec<(String, MessageRole, Option<String>)>,
}

impl MessageIds {
    /// Sessions whose messages are told apart at once; the oldest is forgotten first.
    const SESSIONS: usize = 16;

    fn starts_new(&mut self, session: &str, role: MessageRole, id: Option<String>) -> bool {
        let at = self
            .last
            .iter()
            .position(|(known, known_role, _)| known == session && *known_role == role);
        let new = at.is_some_and(
            |at| matches!((&self.last[at].2, &id), (Some(last), Some(id)) if last != id),
        );
        if let Some(at) = at {
            self.last.remove(at);
        } else if self.last.len() == Self::SESSIONS * 3 {
            self.last.remove(0);
        }
        self.last.push((session.to_owned(), role, id));
        new
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextKind {
    User,
    Message,
    Thought,
}

struct TextStream {
    redactor: StreamRedactor,
    source: Option<(String, TextKind)>,
}

impl TextStream {
    fn new(redactor: StreamRedactor) -> Self {
        Self {
            redactor,
            source: None,
        }
    }

    async fn push(
        &mut self,
        tx: &mpsc::Sender<WireFrame>,
        session: String,
        kind: TextKind,
        chunk: &str,
    ) -> bool {
        if !self
            .source
            .as_ref()
            .is_some_and(|(id, previous)| id == &session && *previous == kind)
        {
            self.barrier();
            self.source = Some((session, kind));
        }
        let safe = self.redactor.push(chunk);
        self.emit(tx, safe).await
    }

    fn barrier(&mut self) {
        // An unresolved tail can be the beginning of a credential. Never emit it past an
        // intervening event or flush it ahead of a later chunk that could complete it.
        self.redactor.flush();
        self.source = None;
    }

    async fn finish(&mut self, tx: &mpsc::Sender<WireFrame>) -> bool {
        let safe = self.redactor.flush();
        let sent = self.emit(tx, safe).await;
        self.source = None;
        sent
    }

    async fn emit(&self, tx: &mpsc::Sender<WireFrame>, text: String) -> bool {
        if text.is_empty() {
            return true;
        }
        let Some((session_id, kind)) = &self.source else {
            return true;
        };
        let text = bound_text(&text, FINAL_ANSWER_BYTES).0;
        let event = match kind {
            TextKind::User => SessionEvent::UserMessageChunk { text },
            TextKind::Message => SessionEvent::AgentMessageChunk { text },
            TextKind::Thought => SessionEvent::AgentThoughtChunk { text },
        };
        tx.send(WireFrame::Update {
            session_id: session_id.clone(),
            event,
        })
        .await
        .is_ok()
    }
}

/// A running command's output, redacted across chunk boundaries per terminal like prose: a
/// chunk's tail that could begin a secret waits for the next chunk of that terminal, or for its
/// tool call's next update, which flushes it first.
struct TerminalStreams {
    redactor: StreamRedactor,
    open: Vec<OpenTerminal>,
}

struct OpenTerminal {
    session_id: String,
    call_id: String,
    terminal_id: String,
    redactor: StreamRedactor,
}

impl TerminalStreams {
    fn new(redactor: StreamRedactor) -> Self {
        Self {
            redactor,
            open: Vec::new(),
        }
    }

    async fn push(
        &mut self,
        tx: &mpsc::Sender<WireFrame>,
        session_id: &str,
        call_id: &str,
        terminal_id: &str,
        data: &str,
    ) -> bool {
        let at = match self.open.iter().position(|open| {
            open.session_id == session_id
                && open.call_id == call_id
                && open.terminal_id == terminal_id
        }) {
            Some(at) => at,
            None => {
                if self.open.len() == OPEN_TERMINALS {
                    let oldest = self.open.remove(0);
                    if !Self::flush(tx, oldest).await {
                        return false;
                    }
                }
                self.open.push(OpenTerminal {
                    session_id: session_id.to_owned(),
                    call_id: call_id.to_owned(),
                    terminal_id: terminal_id.to_owned(),
                    redactor: self.redactor.clone(),
                });
                self.open.len() - 1
            }
        };
        let (data, truncated) = bound_text(data, TOOL_OUTPUT_BYTES);
        let open = &mut self.open[at];
        let text = open.redactor.push(&data);
        Self::emit(tx, open, text, truncated).await
    }

    /// Send `event` after the output its tool call held back.
    async fn forward(
        &mut self,
        tx: &mpsc::Sender<WireFrame>,
        session_id: String,
        event: SessionEvent,
    ) -> bool {
        if let SessionEvent::ToolCall { call_id, .. }
        | SessionEvent::ToolCallUpdate { call_id, .. } = &event
        {
            let (ended, open) = std::mem::take(&mut self.open)
                .into_iter()
                .partition(|open| open.session_id == session_id && &open.call_id == call_id);
            self.open = open;
            for terminal in ended {
                if !Self::flush(tx, terminal).await {
                    return false;
                }
            }
        }
        tx.send(WireFrame::Update { session_id, event })
            .await
            .is_ok()
    }

    async fn finish(&mut self, tx: &mpsc::Sender<WireFrame>) -> bool {
        for terminal in std::mem::take(&mut self.open) {
            if !Self::flush(tx, terminal).await {
                return false;
            }
        }
        true
    }

    async fn flush(tx: &mpsc::Sender<WireFrame>, mut terminal: OpenTerminal) -> bool {
        let text = terminal.redactor.flush();
        Self::emit(tx, &terminal, text, false).await
    }

    async fn emit(
        tx: &mpsc::Sender<WireFrame>,
        terminal: &OpenTerminal,
        text: String,
        truncated: bool,
    ) -> bool {
        if text.is_empty() && !truncated {
            return true;
        }
        tx.send(WireFrame::Update {
            session_id: terminal.session_id.clone(),
            event: SessionEvent::TerminalOutput {
                call_id: terminal.call_id.clone(),
                terminal_id: terminal.terminal_id.clone(),
                text,
                truncated,
            },
        })
        .await
        .is_ok()
    }
}

/// Pure edge parser turning one JSON-RPC line into a typed [`WireFrame`] (`T-PARSE-AT-EDGE`).
#[cfg(test)]
fn parse_wire_frame(bytes: &[u8], redactor: &StreamRedactor) -> Result<Option<WireFrame>, String> {
    parse_line(bytes, redactor, &ReaderSignals::default()).map(|line| line.map(Parsed::into_frame))
}

fn parse_line(
    bytes: &[u8],
    redactor: &StreamRedactor,
    signals: &ReaderSignals,
) -> Result<Option<Parsed>, String> {
    let incoming: RawIncoming<'_> = match serde_json::from_slice(bytes) {
        Ok(incoming) => incoming,
        // JSON-RPC is UTF-8. Only the agent's human sign-in banner uses native output text.
        Err(_) if platform::output_text(bytes).starts_with(AUTH_LINK_MARKER) => {
            return Ok(Some(Parsed::Frame(WireFrame::SignedOut)));
        }
        Err(error) => {
            return Err(safe_label(
                redactor,
                &format!("ACP agent wrote an invalid JSON-RPC message: {error}."),
            ));
        }
    };
    if let Some(method) = incoming.method {
        let prompt = {
            let mut ids = signals
                .server_ids
                .lock()
                .expect("ACP server request ID lock");
            let prompt = signals.active_prompt_id.load(Ordering::SeqCst);
            if let Some(id) = incoming.id.as_ref()
                && prompt != 0
                && (ids.len() >= TURN_DISPLAY_EVENTS || !ids.insert(id.clone()))
            {
                signals.prompt_end_queued.store(true, Ordering::SeqCst);
                return Err("ACP agent reused or exceeded its server request identifiers.".into());
            }
            prompt
        };
        return match (incoming.id, method.as_str()) {
            (Some(RpcId::Number(number)), question::ASK) if signals.bundled => {
                let request: question::Request = incoming
                    .params
                    .and_then(|raw| serde_json::from_str(raw.get()).ok())
                    .ok_or("Bundled adapter sent a malformed question.")?;
                let mut fields = request.fields;
                if !question::valid_question_fields(&fields) {
                    return Err("Bundled adapter sent invalid question fields.".into());
                }
                question::scrub(&mut fields, redactor);
                let number = u64::try_from(number)
                    .ok()
                    .filter(|id| *id != 0)
                    .ok_or("Invalid bundled question ID.")?;
                signals.question_live.store(number, Ordering::SeqCst);
                let id = QuestionId {
                    number,
                    prompt,
                    connection: 0,
                };
                Ok(Some(Parsed::Frame(WireFrame::QuestionRequest {
                    session_id: request.session_id,
                    question: IncomingQuestion {
                        id,
                        fields,
                        blocking: request.blocking,
                    },
                })))
            }
            (None, question::WITHDRAW) if signals.bundled => {
                let request: question::Withdrawal = incoming
                    .params
                    .and_then(|raw| serde_json::from_str(raw.get()).ok())
                    .ok_or("Bundled adapter sent a malformed question withdrawal.")?;
                let _ = signals.question_live.compare_exchange(
                    request.request_id,
                    0,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                );
                let id = QuestionId {
                    number: request.request_id,
                    prompt,
                    connection: 0,
                };
                Ok(Some(Parsed::Frame(WireFrame::QuestionWithdrawn {
                    session_id: request.session_id,
                    id,
                })))
            }
            (Some(id), "session/request_permission") => {
                let params = incoming
                    .params
                    .and_then(|raw| serde_json::from_str(raw.get()).ok())
                    .ok_or("ACP agent sent malformed session/request_permission parameters.")?;
                let mut request = normalize_permission(id, params, redactor);
                request.rpc_id.observed_prompt = prompt;
                Ok(Some(Parsed::Frame(WireFrame::PermissionRequest(request))))
            }
            (Some(id), _) => Ok(Some(Parsed::Frame(WireFrame::UnknownServerRequest {
                id,
                #[cfg(test)]
                method,
            }))),
            (None, "session/update") => {
                let mut update: RawUpdateNotification = incoming
                    .params
                    .and_then(|raw| serde_json::from_str(raw.get()).ok())
                    .ok_or("ACP agent sent malformed session/update notification.")?;
                let output = update.update.take_terminal_output();
                let chunk = update.update.message();
                let event = normalize_update(update.update, redactor);
                if let Some((role, message_id)) = chunk {
                    return Ok(event.map(|event| Parsed::Chunk {
                        session_id: update.session_id,
                        role,
                        message_id,
                        event,
                    }));
                }
                Ok(match output {
                    Some((call_id, output)) => Some(WireFrame::TerminalOutput {
                        session_id: update.session_id,
                        call_id: safe_label(redactor, &call_id),
                        terminal_id: safe_label(redactor, &output.terminal_id),
                        data: output.data,
                        then: event.filter(|event| !carries_nothing(event)),
                    }),
                    None => event.map(|event| WireFrame::Update {
                        session_id: update.session_id,
                        event,
                    }),
                }
                .map(Parsed::Frame))
            }
            (None, _) => Ok(None),
        };
    }
    let Some(RpcId::Number(id)) = incoming.id else {
        return Ok(None);
    };
    let Ok(id) = u64::try_from(id) else {
        return Ok(None);
    };
    let request = {
        let mut pending = signals.request.lock().expect("ACP request lock");
        pending
            .as_ref()
            .is_some_and(|(expected, _)| *expected == id)
            .then(|| pending.take().expect("matching ACP request").1)
    };
    let Some(request) = request else {
        return Ok(None);
    };
    match (incoming.result, incoming.error) {
        (Some(result), None) => request
            .decode(result)
            .map(|reply| Some(Parsed::Frame(WireFrame::Response { id, reply }))),
        (None, Some(error)) => {
            let error: RawRpcError<'_> = serde_json::from_str(error.get())
                .map_err(|_| "ACP agent sent a malformed JSON-RPC error.")?;
            Ok(Some(Parsed::Frame(WireFrame::Error {
                id,
                error: Box::new(error.normalize(redactor)),
            })))
        }
        _ => Err("ACP agent sent an invalid JSON-RPC response envelope.".into()),
    }
}

pub(crate) fn initialization_params() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "clientCapabilities": {
            "fs": {
                "readTextFile": false,
                "writeTextFile": false
            },
            "terminal": false,
            "session": { "configOptions": { "boolean": {} } }
        },
        "clientInfo": {
            "name": "artifactize",
            "title": "Artifactize",
            "version": env!("CARGO_PKG_VERSION"),
        }
    })
}

pub(crate) fn permission_selected_reply(id: RpcId, option_id: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "outcome": {
                "outcome": "selected",
                "optionId": option_id
            }
        }
    })
}

pub(crate) fn permission_cancelled_reply(id: RpcId) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "outcome": {
                "outcome": "cancelled"
            }
        }
    })
}

pub(crate) fn method_not_found_reply(id: RpcId) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": METHOD_NOT_FOUND,
            "message": "Artifactize does not provide this ACP capability."
        }
    })
}

pub(crate) fn listed_models(config: &[ConfigOption], previous: &[ListedModel]) -> Vec<ListedModel> {
    let Some(option) = config
        .iter()
        .find(|opt| opt.category == ConfigCategory::Model)
    else {
        return Vec::new();
    };
    option
        .choices
        .iter()
        .filter_map(|choice| {
            let slug = choice.value.parse().ok()?;
            let base = ListedModel::new(slug, choice.name.clone());
            if choice.value == option.current_value {
                return Some(listed_with_thought(&base, config));
            }
            Some(
                previous
                    .iter()
                    .find(|model| model.slug == base.slug)
                    .map_or(base, |model| {
                        let mut model = model.clone();
                        model.display_name.clone_from(&choice.name);
                        model
                    }),
            )
        })
        .collect()
}

fn listed_with_thought(model: &ListedModel, config: &[ConfigOption]) -> ListedModel {
    let base = ListedModel::new(model.slug.clone(), model.display_name.clone());
    let Some(option) = config
        .iter()
        .find(|opt| opt.category == ConfigCategory::ThoughtLevel)
    else {
        return base;
    };
    base.with_efforts(
        option.choices.iter().map(|choice| choice.value.clone()),
        Some(option.current_value.clone()),
    )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NewSessionParams<'a> {
    #[serde(serialize_with = "crate::platform::path_serde::native::serialize_path")]
    cwd: &'a Path,
    mcp_servers: &'a [McpServer],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LoadSessionParams<'a> {
    session_id: &'a str,
    #[serde(serialize_with = "crate::platform::path_serde::native::serialize_path")]
    cwd: &'a Path,
    mcp_servers: &'a [McpServer],
}

/// Borrow opaque wire fragments only inside this parser. The matching request or event
/// name selects the typed schema before anything enters the FIFO queue.
#[derive(Deserialize)]
struct RawIncoming<'a> {
    id: Option<RpcId>,
    method: Option<String>,
    #[serde(borrow)]
    params: Option<&'a RawValue>,
    #[serde(borrow, default, deserialize_with = "present_result")]
    result: Option<&'a RawValue>,
    #[serde(borrow)]
    error: Option<&'a RawValue>,
}

/// A present JSON null is an intentional legacy setter or logout acknowledgement.
fn present_result<'de: 'a, 'a, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<&'a RawValue>, D::Error> {
    <&RawValue>::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawInitialized {
    protocol_version: u32,
    #[serde(default)]
    agent_capabilities: RawCapabilities,
    #[serde(default)]
    auth_methods: Vec<Value>,
}

#[derive(Deserialize)]
struct RawAuthMethod {
    id: String,
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default, rename = "type")]
    kind: Option<String>,
}

/// The methods the agent runs itself. A method of another type, a terminal the client would
/// have to start among them, is not one Chat can offer; nor is one whose ID holds a secret.
fn auth_methods(raw: Vec<Value>, redactor: &StreamRedactor) -> Vec<crate::AuthMethod> {
    raw.into_iter()
        .filter_map(|method| serde_json::from_value::<RawAuthMethod>(method).ok())
        .filter(|method| method.kind.as_deref().is_none_or(|kind| kind == "agent"))
        .filter(|method| !method.id.is_empty() && safe_label(redactor, &method.id) == method.id)
        .take(MAX_AUTH_METHODS)
        .map(|method| crate::AuthMethod {
            name: safe_label(redactor, &method.name),
            description: method.description.map(|text| safe_label(redactor, &text)),
            id: method.id,
        })
        .collect()
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCapabilities {
    #[serde(default)]
    load_session: bool,
    #[serde(default)]
    session_capabilities: RawSessionCapabilities,
    #[serde(default)]
    auth: RawAuthCapabilities,
    #[serde(default)]
    prompt_capabilities: Option<RawPromptCapabilities>,
    #[serde(default)]
    mcp_capabilities: Option<RawMcpCapabilities>,
    #[serde(default, rename = "_meta")]
    meta: RawAgentMeta,
}

/// A malformed `mcpCapabilities` does not opt in to an optional transport.
#[derive(Deserialize)]
#[serde(untagged)]
enum RawMcpCapabilities {
    Offered(McpCapabilities),
    Other(serde::de::IgnoredAny),
}

/// A malformed `promptCapabilities` offers nothing beyond text and links.
#[derive(Deserialize)]
#[serde(untagged)]
enum RawPromptCapabilities {
    Offered(PromptCapabilities),
    Other(serde::de::IgnoredAny),
}

#[derive(Default, Deserialize)]
struct RawSessionCapabilities {
    list: Option<Capability>,
    load: Option<Capability>,
    resume: Option<Capability>,
    #[serde(rename = "systemPrompt")]
    system_prompt: Option<serde::de::IgnoredAny>,
    close: Option<Capability>,
}

// ACP advertises each session method by including a capability object.
#[derive(Deserialize)]
struct Capability {}

#[derive(Default, Deserialize)]
struct RawAuthCapabilities {
    logout: Option<serde::de::IgnoredAny>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAgentMeta {
    #[serde(default)]
    antigravity: RawAntigravityCapabilities,
    #[serde(default)]
    system_prompt: RawSystemPrompt,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAntigravityCapabilities {
    #[serde(default)]
    system_prompt: RawSystemPrompt,
}

#[derive(Default, Deserialize)]
struct RawSystemPrompt {
    #[serde(default)]
    append: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSession {
    session_id: String,
    #[serde(default)]
    config_options: Option<Vec<RawConfigOption>>,
    #[serde(default)]
    models: Option<RawLegacyModels>,
    #[serde(default)]
    modes: Option<RawLegacyModes>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSessionLoadResult {
    #[serde(default, rename = "_meta")]
    meta: Option<RawSessionLoadMeta>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    config_options: Option<Vec<RawConfigOption>>,
    #[serde(default)]
    models: Option<RawLegacyModels>,
    #[serde(default)]
    modes: Option<RawLegacyModes>,
}

#[derive(Default, Deserialize)]
struct RawSessionLoadMeta {
    #[serde(default)]
    artifactize: Option<RawArtifactizeLoadMeta>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawArtifactizeLoadMeta {
    #[serde(default)]
    replay_truncated: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawConfigOptionsReply {
    #[serde(default)]
    config_options: Vec<RawConfigOption>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawLegacyModels {
    #[serde(default)]
    current_model_id: String,
    #[serde(default)]
    available_models: Vec<RawLegacyModelEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawLegacyModelEntry {
    model_id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawLegacyModes {
    #[serde(default)]
    current_mode_id: String,
    #[serde(default)]
    available_modes: Vec<RawLegacyModeEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawLegacyModeEntry {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum RawConfigOption {
    Select {
        id: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        category: Option<String>,
        #[serde(rename = "currentValue")]
        current_value: String,
        #[serde(default)]
        options: Vec<RawChoice>,
    },
    Boolean {
        id: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        description: Option<String>,
        #[serde(rename = "currentValue")]
        current_value: bool,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawChoice {
    Value {
        value: String,
        name: String,
        #[serde(default)]
        description: Option<String>,
    },
    Group {
        #[serde(default)]
        name: Option<String>,
        options: Vec<RawChoice>,
    },
    Other(serde::de::IgnoredAny),
}

/// The values of a select, in order, each under the heading of the group it is listed in.
fn flatten_choices(raw: &[RawChoice], group: Option<&str>, out: &mut Vec<ConfigChoice>) {
    for item in raw {
        match item {
            RawChoice::Value {
                value,
                name,
                description,
            } => {
                if !out.iter().any(|existing| existing.value == *value) {
                    let mut choice =
                        ConfigChoice::from_agent(value.clone(), name.clone(), description.clone());
                    choice.group = group.map(str::to_owned);
                    out.push(choice);
                }
            }
            // ACP groups one level deep; a nested group keeps its outer heading.
            RawChoice::Group { name, options } => {
                flatten_choices(options, group.or(name.as_deref()), out);
            }
            RawChoice::Other(_) => {}
        }
    }
}

/// A Boolean option's two values, as choices every selection check already understands.
fn boolean_choices() -> Vec<ConfigChoice> {
    [("false", "Off"), ("true", "On")]
        .into_iter()
        .map(|(value, name)| ConfigChoice::from_agent(value.into(), name.into(), None))
        .collect()
}

fn infer_category(id: &str, category: Option<&str>) -> ConfigCategory {
    match category {
        Some("model") => ConfigCategory::Model,
        Some("mode") => ConfigCategory::Mode,
        Some("thought_level") => ConfigCategory::ThoughtLevel,
        _ => match id {
            "model" => ConfigCategory::Model,
            "mode" => ConfigCategory::Mode,
            "thought_level" | "thinking" | "thinking_level" | "effort" => {
                ConfigCategory::ThoughtLevel
            }
            _ => ConfigCategory::Other,
        },
    }
}

fn normalize_config_options(raw: Vec<RawConfigOption>) -> Vec<ConfigOption> {
    raw.into_iter()
        .filter_map(|opt| match opt {
            RawConfigOption::Select {
                id,
                name,
                description,
                category,
                current_value,
                options,
            } => {
                let category = infer_category(&id, category.as_deref());
                let mut choices = Vec::new();
                flatten_choices(&options, None, &mut choices);
                Some(ConfigOption {
                    name: name.unwrap_or_else(|| id.clone()),
                    id,
                    description,
                    category,
                    kind: ConfigKind::Select,
                    current_value,
                    choices,
                })
            }
            // A switch is never a model, a mode or a thought level, whatever category it claims:
            // those are lists the person picks one value of.
            RawConfigOption::Boolean {
                id,
                name,
                description,
                current_value,
            } => Some(ConfigOption {
                name: name.unwrap_or_else(|| id.clone()),
                id,
                description,
                category: ConfigCategory::Other,
                kind: ConfigKind::Boolean,
                current_value: current_value.to_string(),
                choices: boolean_choices(),
            }),
            RawConfigOption::Other => None,
        })
        .collect()
}

fn normalize_session(raw: RawSession) -> OpenedSession {
    let mut config_options = raw
        .config_options
        .map(normalize_config_options)
        .unwrap_or_default();
    let mut uses_legacy_models = false;
    let mut uses_legacy_modes = false;

    if !config_options
        .iter()
        .any(|opt| opt.category == ConfigCategory::Model)
        && let Some(models) = raw.models
    {
        uses_legacy_models = true;
        config_options.push(ConfigOption {
            id: "model".into(),
            name: "Model".into(),
            description: None,
            category: ConfigCategory::Model,
            kind: ConfigKind::Select,
            current_value: models.current_model_id,
            choices: models
                .available_models
                .into_iter()
                .map(|entry| {
                    let name = entry.name.unwrap_or_else(|| entry.model_id.clone());
                    ConfigChoice::from_agent(entry.model_id, name, entry.description)
                })
                .collect(),
        });
    }
    if !config_options
        .iter()
        .any(|opt| opt.category == ConfigCategory::Mode)
        && let Some(modes) = raw.modes
    {
        uses_legacy_modes = true;
        config_options.push(ConfigOption {
            id: "mode".into(),
            name: "Mode".into(),
            description: None,
            category: ConfigCategory::Mode,
            kind: ConfigKind::Select,
            current_value: modes.current_mode_id,
            choices: modes
                .available_modes
                .into_iter()
                .map(|entry| {
                    let name = entry.name.unwrap_or_else(|| entry.id.clone());
                    ConfigChoice::from_agent(entry.id, name, entry.description)
                })
                .collect(),
        });
    }

    OpenedSession {
        session_id: raw.session_id,
        config_options,
        uses_legacy_models,
        uses_legacy_modes,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawUpdateNotification {
    session_id: String,
    update: RawUpdate,
}

#[derive(Deserialize)]
#[serde(tag = "sessionUpdate", rename_all = "snake_case")]
enum RawUpdate {
    UserMessageChunk {
        content: RawContentBlock,
        #[serde(rename = "messageId", default)]
        message_id: Option<String>,
    },
    AgentMessageChunk {
        content: RawContentBlock,
        #[serde(rename = "messageId", default)]
        message_id: Option<String>,
    },
    AgentThoughtChunk {
        content: RawContentBlock,
        #[serde(rename = "messageId", default)]
        message_id: Option<String>,
    },
    ToolCall {
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        #[serde(default)]
        title: String,
        #[serde(flatten)]
        tool: RawToolFields,
        #[serde(default)]
        locations: Vec<RawToolLocation>,
        #[serde(default)]
        content: Vec<RawToolContent>,
    },
    ToolCallUpdate {
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(flatten)]
        tool: RawToolFields,
        #[serde(default)]
        locations: Option<Vec<RawToolLocation>>,
        #[serde(default)]
        content: Option<Vec<RawToolContent>>,
    },
    Plan {
        #[serde(default)]
        entries: Vec<RawPlanEntry>,
    },
    ConfigOptionUpdate {
        #[serde(rename = "configOptions", default)]
        config_options: Vec<RawConfigOption>,
    },
    CurrentModeUpdate {
        #[serde(rename = "currentModeId", default)]
        current_mode_id: String,
    },
    // Session state never ends a turn: a report that does not parse is ignored.
    AvailableCommandsUpdate {
        #[serde(rename = "availableCommands", default)]
        available_commands: Vec<Value>,
    },
    UsageUpdate {
        #[serde(default)]
        used: Value,
        #[serde(default)]
        size: Value,
        #[serde(default)]
        cost: Value,
    },
    SessionInfoUpdate {
        #[serde(default)]
        title: Value,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum RawContentBlock {
    Text {
        text: String,
    },
    Image {
        #[serde(default)]
        data: String,
        #[serde(rename = "mimeType", default)]
        mime_type: String,
        #[serde(default)]
        uri: Option<String>,
    },
    Audio {
        #[serde(default)]
        data: String,
        #[serde(rename = "mimeType", default)]
        mime_type: String,
    },
    ResourceLink {
        #[serde(default)]
        uri: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        title: Option<String>,
    },
    Resource {
        resource: RawResource,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawResource {
    #[serde(default)]
    uri: String,
    #[serde(default)]
    mime_type: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    blob: Option<String>,
}

/// The fields `tool_call`, `tool_call_update` and a permission's `toolCall` share beyond their
/// ID, title, locations and content. `rawInput` keeps only its typed display subset, `rawOutput`
/// only an exit code, and `_meta` only the terminal output conventions of the ACP adapters.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawToolFields {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    raw_input: Option<RawPermissionInput>,
    #[serde(default)]
    raw_output: Option<RawToolOutput>,
    #[serde(rename = "_meta", default)]
    meta: Option<RawToolMeta>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawToolOutput {
    Exit(RawExitFields),
    Other(serde::de::IgnoredAny),
}

#[derive(Deserialize)]
struct RawExitFields {
    #[serde(default, alias = "exitCode")]
    exit_code: Option<i64>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawToolMeta {
    Terminal(RawTerminalMeta),
    Other(serde::de::IgnoredAny),
}

/// `terminal_output` (pi-acp, Zed) and `terminal_output_delta` (codex-acp) carry the next
/// chunk of a command's output; `terminal_exit` how it ended.
#[derive(Deserialize)]
struct RawTerminalMeta {
    #[serde(default)]
    terminal_output: Option<RawTerminalData>,
    #[serde(default)]
    terminal_output_delta: Option<RawTerminalData>,
    #[serde(default)]
    terminal_exit: Option<RawTerminalExit>,
}

#[derive(Deserialize)]
struct RawTerminalData {
    terminal_id: String,
    data: String,
}

#[derive(Deserialize)]
struct RawTerminalExit {
    #[serde(default)]
    exit_code: Option<i64>,
    #[serde(default)]
    signal: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawToolLocation {
    #[serde(deserialize_with = "crate::platform::path_serde::deserialize_external")]
    path: PathBuf,
    #[serde(default)]
    line: Option<u32>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum RawToolContent {
    Content {
        content: RawContentBlock,
    },
    Diff {
        #[serde(deserialize_with = "crate::platform::path_serde::deserialize_external")]
        path: PathBuf,
        #[serde(rename = "oldText", default)]
        old_text: Option<String>,
        #[serde(rename = "newText", default)]
        new_text: String,
    },
    Terminal {
        #[serde(rename = "terminalId")]
        terminal_id: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPlanEntry {
    content: String,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    priority: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPermissionParams {
    session_id: String,
    #[serde(default)]
    tool_call: Option<RawPermissionToolCall>,
    #[serde(default)]
    options: Vec<RawPermissionOption>,
}

/// The tool call a permission request is about: an ACP `ToolCallUpdate`.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPermissionToolCall {
    #[serde(default)]
    tool_call_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(flatten)]
    tool: RawToolFields,
    #[serde(default)]
    locations: Vec<RawToolLocation>,
    #[serde(default)]
    content: Option<Vec<RawToolContent>>,
}

/// Typed display subset extracted from ACP `toolCall.rawInput` at the edge; unknown JSON shapes
/// and unparsed fields are discarded rather than forwarded into public `Block::Permission.detail`.
#[derive(Deserialize)]
#[serde(untagged)]
enum RawPermissionInput {
    Text(String),
    Fields(RawPermissionFields),
    Other(serde::de::IgnoredAny),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawCommandField {
    Text(String),
    Argv(Vec<String>),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPermissionFields {
    #[serde(default, alias = "cmd")]
    command: Option<RawCommandField>,
    #[serde(default)]
    program: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default, alias = "filePath", alias = "file_path")]
    path: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPermissionOption {
    option_id: String,
    name: String,
    kind: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPromptResult {
    stop_reason: StopReason,
}

impl RawToolFields {
    fn name(&self, redactor: &StreamRedactor) -> Option<String> {
        self.name
            .as_deref()
            .map(|name| safe_label(redactor, name))
            .filter(|name| !name.trim().is_empty())
    }

    fn exit(&self, redactor: &StreamRedactor) -> Option<ToolExit> {
        let reported = |code: Option<i64>| code.and_then(|code| i32::try_from(code).ok());
        let terminal = match &self.meta {
            Some(RawToolMeta::Terminal(RawTerminalMeta {
                terminal_exit: Some(exit),
                ..
            })) => Some(ToolExit {
                exit_code: reported(exit.exit_code),
                signal: exit
                    .signal
                    .as_deref()
                    .map(|signal| safe_label(redactor, signal))
                    .filter(|signal| !signal.trim().is_empty()),
            }),
            _ => None,
        };
        terminal.or_else(|| match &self.raw_output {
            Some(RawToolOutput::Exit(RawExitFields {
                exit_code: Some(code),
            })) => reported(Some(*code)).map(|code| ToolExit {
                exit_code: Some(code),
                signal: None,
            }),
            _ => None,
        })
    }

    fn input(self, redactor: &StreamRedactor) -> Option<String> {
        self.raw_input
            .and_then(|input| format_permission_detail(input, redactor))
    }

    /// The output chunk the update's `_meta` carries, under either adapter's name.
    fn take_output(&mut self) -> Option<RawTerminalData> {
        match &mut self.meta {
            Some(RawToolMeta::Terminal(meta)) => meta
                .terminal_output_delta
                .take()
                .or_else(|| meta.terminal_output.take()),
            _ => None,
        }
    }
}

impl RawUpdate {
    /// For a message chunk, whose it is and the message the agent said it belongs to.
    fn message(&mut self) -> Option<(MessageRole, Option<String>)> {
        let (role, message_id) = match self {
            Self::UserMessageChunk { message_id, .. } => (MessageRole::User, message_id),
            Self::AgentMessageChunk { message_id, .. } => (MessageRole::Agent, message_id),
            Self::AgentThoughtChunk { message_id, .. } => (MessageRole::Thought, message_id),
            _ => return None,
        };
        Some((role, message_id.take()))
    }

    fn take_terminal_output(&mut self) -> Option<(String, RawTerminalData)> {
        match self {
            Self::ToolCall {
                tool_call_id, tool, ..
            }
            | Self::ToolCallUpdate {
                tool_call_id, tool, ..
            } => tool
                .take_output()
                .map(|output| (tool_call_id.clone(), output)),
            _ => None,
        }
    }
}

/// An update that only carried output: nothing else about the tool call changed.
fn carries_nothing(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::ToolCallUpdate {
            title: None,
            name: None,
            tool_kind: None,
            status: None,
            summary: None,
            locations: None,
            input: None,
            content: None,
            links,
            exit: None,
            ..
        } if links.is_empty()
    )
}

fn map_tool_kind(kind: Option<&str>) -> ToolKind {
    match kind {
        Some("read" | "search") => ToolKind::Read,
        Some("edit" | "delete" | "move") => ToolKind::Edit,
        Some("execute") => ToolKind::Command,
        Some("switch_mode") => ToolKind::SwitchMode,
        _ => ToolKind::Other,
    }
}

fn map_tool_status(status: Option<&str>) -> Option<ToolStatus> {
    match status {
        Some("pending") => Some(ToolStatus::Pending),
        Some("in_progress" | "running") => Some(ToolStatus::Running),
        Some("completed") => Some(ToolStatus::Completed),
        Some("failed" | "error") => Some(ToolStatus::Failed),
        Some("cancelled" | "canceled") => Some(ToolStatus::Cancelled),
        _ => None,
    }
}

fn map_plan_status(status: Option<&str>) -> PlanStepStatus {
    match status {
        Some("in_progress") => PlanStepStatus::InProgress,
        Some("completed") => PlanStepStatus::Completed,
        Some("failed") => PlanStepStatus::Failed,
        _ => PlanStepStatus::Pending,
    }
}

/// What a tool call's content shows, in order, and the links among it.
#[derive(Default)]
struct Extracted {
    content: Vec<ToolContent>,
    links: Vec<ToolLink>,
}

/// One update's content, whole and in order but bounded: its text shares `TOOL_OUTPUT_BYTES`,
/// its diffs `DIFF_BYTES` and its media `MEDIA_BYTES`. A diff past its bound keeps its path; text
/// past its bound marks the text before it cut; media past its bound or naming a secret keeps
/// only its type.
fn extract_tool_content(items: Vec<RawToolContent>, redactor: &StreamRedactor) -> Extracted {
    let mut extracted = Extracted::default();
    let mut text_room = TOOL_OUTPUT_BYTES;
    let mut diff_room = DIFF_BYTES;
    let mut media_room = MEDIA_BYTES;
    let bound_part = |text: &str, room: &mut usize| {
        let (bounded, truncated) = bound_text(&redactor.redact_all(text), *room);
        *room -= bounded.len();
        (bounded, truncated)
    };
    let keep_media = |data: String, room: &mut usize| {
        (data.len() <= *room && media_is_clean(&data, redactor)).then(|| {
            *room -= data.len();
            data
        })
    };
    for item in items {
        if extracted.content.len() == TOOL_CONTENT_ITEMS {
            break;
        }
        let block = match item {
            RawToolContent::Content { content } => match content {
                RawContentBlock::Text { text: raw } => {
                    if raw.is_empty() {
                        continue;
                    }
                    let (text, truncated) = bound_part(&raw, &mut text_room);
                    if text.is_empty() {
                        mark_cut(&mut extracted.content);
                        continue;
                    }
                    ContentBlock::Text { text, truncated }
                }
                RawContentBlock::Image {
                    data,
                    mime_type,
                    uri,
                } => ContentBlock::Image {
                    mime_type: safe_label(redactor, &mime_type),
                    data: keep_media(data, &mut media_room),
                    uri: uri
                        .and_then(|uri| tool_link(redactor, uri, None))
                        .map(|link| link.uri),
                },
                RawContentBlock::Audio { data, mime_type } => ContentBlock::Audio {
                    mime_type: safe_label(redactor, &mime_type),
                    data: keep_media(data, &mut media_room),
                },
                RawContentBlock::ResourceLink { uri, name, title } => {
                    let Some(link) = tool_link(redactor, uri, title.or(name)) else {
                        continue;
                    };
                    if extracted.links.len() < TOOL_LINKS
                        && !extracted.links.iter().any(|known| known.uri == link.uri)
                    {
                        extracted.links.push(link.clone());
                    }
                    ContentBlock::ResourceLink(link)
                }
                RawContentBlock::Resource { resource } => {
                    let (text, truncated) = resource
                        .text
                        .map(|raw| bound_part(&raw, &mut text_room))
                        .map_or((None, false), |(text, cut)| (Some(text), cut));
                    ContentBlock::Resource {
                        uri: tool_link(redactor, resource.uri, None)
                            .map(|link| link.uri)
                            .unwrap_or_default(),
                        mime_type: resource.mime_type.map(|mime| safe_label(redactor, &mime)),
                        text,
                        blob: resource
                            .blob
                            .and_then(|blob| keep_media(blob, &mut media_room)),
                        truncated,
                    }
                }
                RawContentBlock::Other => continue,
            },
            RawToolContent::Diff {
                path,
                old_text,
                new_text,
            } => {
                let (old_text, new_text, truncated) =
                    bound_diff(old_text, new_text, redactor, diff_room);
                diff_room -= old_text.as_ref().map_or(0, String::len) + new_text.len();
                extracted.content.push(ToolContent::Diff(ToolDiff {
                    path: display_path(redactor, &path),
                    old_text,
                    new_text,
                    truncated,
                }));
                continue;
            }
            RawToolContent::Terminal { terminal_id } => {
                extracted.content.push(ToolContent::Terminal {
                    terminal_id: safe_label(redactor, &terminal_id),
                });
                continue;
            }
            RawToolContent::Other => continue,
        };
        extracted
            .content
            .push(ToolContent::Content { content: block });
    }
    extracted
}

/// One message chunk: its text as the text chunk of its role, anything else as content of its
/// own, each bounded alone like a tool call's (the turn's budget bounds them together).
fn message_chunk(
    role: MessageRole,
    content: RawContentBlock,
    redactor: &StreamRedactor,
) -> Option<SessionEvent> {
    let content = match content {
        RawContentBlock::Text { text } => {
            return Some(match role {
                MessageRole::User => SessionEvent::UserMessageChunk { text },
                MessageRole::Agent => SessionEvent::AgentMessageChunk { text },
                MessageRole::Thought => SessionEvent::AgentThoughtChunk { text },
            });
        }
        content => content,
    };
    let Extracted { content, .. } =
        extract_tool_content(vec![RawToolContent::Content { content }], redactor);
    match content.into_iter().next() {
        Some(ToolContent::Content { content }) => {
            Some(SessionEvent::MessageContent { role, content })
        }
        _ => None,
    }
}

/// Base64 media is kept or sent only whole, so a secret inside it could not be redacted: media
/// whose text, or whose decoded bytes read as text, contain a known secret is left out. Data that
/// is not base64 is not media and is left out too.
pub(crate) fn media_is_clean(data: &str, redactor: &StreamRedactor) -> bool {
    use base64::Engine as _;
    if redactor.redact_all(data) != data {
        return false;
    }
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
        return false;
    };
    let decoded = String::from_utf8_lossy(&bytes);
    redactor.redact_all(&decoded) == decoded
}

/// Images a prompt may carry: the raster types every built-in agent's CLI reads.
pub const PROMPT_IMAGE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

/// Why `attachments` cannot be sent with a prompt to `agent`, which accepts `accepts`
/// ([`prompt_attachments`]). A caller without the agent's capabilities checks with all of them.
pub fn check_prompt_attachments(
    attachments: &[ContentBlock],
    accepts: PromptCapabilities,
    agent: &str,
    redactor: &StreamRedactor,
) -> Result<(), String> {
    prompt_attachments(attachments, accepts, agent, redactor).map(drop)
}

/// The ACP blocks a prompt's attachments become, or why they cannot be sent to an agent that
/// accepts `accepts`. Each kind goes only to an agent that advertised it (a link to any). The
/// attachments together stay within [`PROMPT_ATTACHMENTS`], [`PROMPT_MEDIA_BYTES`] and
/// [`PROMPT_CONTEXT_BYTES`]. A file's text is redacted like the prompt's own text; media cannot
/// be redacted, so one that holds a known secret is refused, as is a link that names one.
pub(crate) fn prompt_attachments(
    attachments: &[ContentBlock],
    accepts: PromptCapabilities,
    agent: &str,
    redactor: &StreamRedactor,
) -> Result<Vec<Value>, String> {
    if attachments.len() > PROMPT_ATTACHMENTS {
        return Err(format!(
            "A message can carry at most {PROMPT_ATTACHMENTS} attachments."
        ));
    }
    let mut media = 0usize;
    let mut context = 0usize;
    let mut checked_media = |kind: &str, data: Option<&String>| -> Result<String, String> {
        let data = data.ok_or_else(|| format!("An attached {kind} has no content."))?;
        media = media.saturating_add(data.len());
        if media > PROMPT_MEDIA_BYTES {
            return Err(format!(
                "Attached images and files can hold at most {} MiB together.",
                PROMPT_MEDIA_BYTES / (1024 * 1024)
            ));
        }
        if !media_is_clean(data, redactor) {
            return Err(format!(
                "An attached {kind} contains a saved secret or is not valid data, so it was not sent."
            ));
        }
        Ok(data.clone())
    };
    let refused = |what: &str| format!("{agent} does not accept {what} in a message.");
    attachments
        .iter()
        .map(|attachment| match attachment {
            ContentBlock::Image { mime_type, data, .. } => {
                if !accepts.image {
                    return Err(refused("images"));
                }
                if !PROMPT_IMAGE_TYPES.contains(&mime_type.as_str()) {
                    return Err("Only PNG, JPEG, GIF or WebP images can be attached.".into());
                }
                let data = checked_media("image", data.as_ref())?;
                Ok(json!({"type": "image", "mimeType": mime_type, "data": data}))
            }
            ContentBlock::Audio { mime_type, data } => {
                if !accepts.audio {
                    return Err(refused("audio"));
                }
                let data = checked_media("recording", data.as_ref())?;
                Ok(json!({"type": "audio", "mimeType": safe_label(redactor, mime_type), "data": data}))
            }
            ContentBlock::ResourceLink(link) => {
                let kept = tool_link(redactor, link.uri.clone(), link.label.clone())
                    .ok_or("An attached link is empty, too long or contains a saved secret.")?;
                let name = kept.label.unwrap_or_else(|| kept.uri.clone());
                Ok(json!({"type": "resource_link", "uri": kept.uri, "name": name}))
            }
            ContentBlock::Resource {
                uri,
                mime_type,
                text,
                blob,
                ..
            } => {
                // Every agent reads text (ACP's baseline): a text resource goes to an agent
                // without embedded context as the same text under its URI; data cannot.
                if !accepts.embedded_context && (text.is_none() || blob.is_some()) {
                    return Err(refused("attached files"));
                }
                let uri = tool_link(redactor, uri.clone(), None)
                    .ok_or("An attached file's name is empty, too long or contains a saved secret.")?
                    .uri;
                let mut resource = json!({"uri": uri});
                if let Some(mime) = mime_type {
                    resource["mimeType"] = json!(safe_label(redactor, mime));
                }
                match (text, blob) {
                    (Some(text), None) => {
                        context = context.saturating_add(text.len());
                        if context > PROMPT_CONTEXT_BYTES {
                            return Err(format!(
                                "Attached files can hold at most {} KiB of text together.",
                                PROMPT_CONTEXT_BYTES / 1024
                            ));
                        }
                        resource["text"] = json!(redactor.redact_all(text));
                    }
                    (None, blob @ Some(_)) => {
                        resource["blob"] = json!(checked_media("file", blob.as_ref())?);
                    }
                    _ => return Err("An attached file must hold either text or data.".into()),
                }
                if !accepts.embedded_context {
                    let text = resource["text"].as_str().unwrap_or_default();
                    return Ok(json!({
                        "type": "text",
                        "text": format!("<context ref=\"{uri}\">\n{text}\n</context>"),
                    }));
                }
                Ok(json!({"type": "resource", "resource": resource}))
            }
            ContentBlock::Text { .. } => {
                Err("A message's text is not an attachment.".into())
            }
        })
        .collect()
}

/// Text past the update's bound was left out: the text kept before it says it was cut.
fn mark_cut(content: &mut [ToolContent]) {
    if let Some(ToolContent::Content {
        content: ContentBlock::Text { truncated, .. } | ContentBlock::Resource { truncated, .. },
    }) = content.iter_mut().rev().find(|item| {
        matches!(
            item,
            ToolContent::Content {
                content: ContentBlock::Text { .. } | ContentBlock::Resource { text: Some(_), .. }
            }
        )
    }) {
        *truncated = true;
    }
}

/// A link is kept only whole: one that is empty, too long or names a secret is left out,
/// since a redacted or cut URI would lead somewhere else.
fn tool_link(redactor: &StreamRedactor, uri: String, label: Option<String>) -> Option<ToolLink> {
    if uri.trim().is_empty() || uri.len() > LINK_BYTES || redactor.redact_all(&uri) != uri {
        return None;
    }
    let label = label
        .map(|label| safe_label(redactor, &label))
        .filter(|label| !label.trim().is_empty());
    Some(ToolLink { uri, label })
}

/// One diff within `room` bytes, each side within half of it.
fn bound_diff(
    old_text: Option<String>,
    new_text: String,
    redactor: &StreamRedactor,
    room: usize,
) -> (Option<String>, String, bool) {
    let half = room.min(DIFF_BYTES) / 2;
    let (old_bounded, old_trunc) = match old_text {
        Some(text) => {
            let redacted = redactor.redact_all(&text);
            let (b, t) = bound_text(&redacted, half);
            (Some(b), t)
        }
        None => (None, false),
    };
    let redacted_new = redactor.redact_all(&new_text);
    let (new_bounded, new_trunc) = bound_text(
        &redacted_new,
        room.min(DIFF_BYTES)
            .saturating_sub(old_bounded.as_ref().map_or(0, String::len)),
    );
    (old_bounded, new_bounded, old_trunc || new_trunc)
}

pub fn bound_text(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_owned(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), true)
}

/// Keep paths typed through the adapter. They are UI hints, never reopened by the host.
fn display_path(redactor: &StreamRedactor, path: &Path) -> PathBuf {
    let safe = safe_path_text(redactor, path);
    let clean_native = |native: &Path| {
        let text = platform::os_text(native.as_os_str());
        redactor.redact_all(&text) == text
    };
    match platform::files::path_from_text(&safe) {
        Ok(native) if clean_native(&native) => native,
        // A redacted or clipped encoding can be unreadable, and interpreting a display
        // label must not restore a secret hidden by portable separators.
        _ => PathBuf::from("[path withheld]"),
    }
}

fn safe_path_text(redactor: &StreamRedactor, path: &Path) -> String {
    // Check both forms: converting separators can hide a native credential, or recreate
    // a credential spelled with portable separators.
    let native = platform::os_text(path.as_os_str());
    let redacted = redactor.redact_all(&native);
    let portable = if redacted == native {
        platform::path_text(path)
    } else {
        platform::path_text(Path::new(&redacted))
    };
    safe_label(redactor, &portable)
}

fn safe_label(redactor: &StreamRedactor, text: &str) -> String {
    bound_text(&redactor.redact_all(text), PERMISSION_DETAIL_BYTES).0
}

fn normalize_update(raw: RawUpdate, redactor: &StreamRedactor) -> Option<SessionEvent> {
    match raw {
        RawUpdate::UserMessageChunk { content, .. } => {
            message_chunk(MessageRole::User, content, redactor)
        }
        RawUpdate::AgentMessageChunk { content, .. } => {
            message_chunk(MessageRole::Agent, content, redactor)
        }
        RawUpdate::AgentThoughtChunk { content, .. } => {
            message_chunk(MessageRole::Thought, content, redactor)
        }
        RawUpdate::ToolCall {
            tool_call_id,
            title,
            tool,
            locations,
            content,
        } => {
            let Extracted { content, links } = extract_tool_content(content, redactor);
            let locations: Vec<ToolLocation> = locations
                .into_iter()
                .map(|loc| ToolLocation {
                    path: display_path(redactor, &loc.path),
                    line: loc.line,
                })
                .collect();
            let summary = if !title.trim().is_empty() {
                title.clone()
            } else if let Some(first) = locations.first() {
                platform::path_text(&first.path)
            } else {
                "Tool call".into()
            };
            Some(SessionEvent::ToolCall {
                call_id: safe_label(redactor, &tool_call_id),
                title: safe_label(redactor, &title),
                name: tool.name(redactor),
                tool_kind: map_tool_kind(tool.kind.as_deref()),
                status: map_tool_status(tool.status.as_deref()).unwrap_or(ToolStatus::Running),
                summary: safe_label(redactor, &summary),
                locations,
                exit: tool.exit(redactor),
                input: tool.input(redactor),
                content,
                links,
            })
        }
        RawUpdate::ToolCallUpdate {
            tool_call_id,
            title,
            tool,
            locations,
            content,
        } => {
            let (content, links) = match content.map(|items| extract_tool_content(items, redactor))
            {
                Some(Extracted { content, links }) => (Some(content), links),
                None => (None, Vec::new()),
            };
            let locations = locations.map(|locs| {
                locs.into_iter()
                    .map(|loc| ToolLocation {
                        path: display_path(redactor, &loc.path),
                        line: loc.line,
                    })
                    .collect()
            });
            let summary = title.clone();
            Some(SessionEvent::ToolCallUpdate {
                call_id: safe_label(redactor, &tool_call_id),
                title: title.as_deref().map(|text| safe_label(redactor, text)),
                name: tool.name(redactor),
                tool_kind: tool.kind.as_deref().map(|k| map_tool_kind(Some(k))),
                status: map_tool_status(tool.status.as_deref()),
                summary: summary.as_deref().map(|text| safe_label(redactor, text)),
                locations,
                exit: tool.exit(redactor),
                input: tool.input(redactor),
                content,
                links,
            })
        }
        RawUpdate::Plan { entries } => Some(SessionEvent::Plan {
            steps: entries
                .into_iter()
                .map(|entry| PlanStep {
                    content: safe_label(redactor, &entry.content),
                    status: map_plan_status(entry.status.as_deref()),
                    priority: entry
                        .priority
                        .as_deref()
                        .map(|text| safe_label(redactor, text)),
                })
                .collect(),
        }),
        RawUpdate::ConfigOptionUpdate { config_options } => {
            Some(SessionEvent::ConfigOptionsUpdated {
                options: super::transport::redact_options(
                    &normalize_config_options(config_options),
                    redactor,
                ),
            })
        }
        RawUpdate::CurrentModeUpdate { current_mode_id } => Some(SessionEvent::ModeChanged {
            mode_id: safe_label(redactor, &current_mode_id),
        }),
        RawUpdate::AvailableCommandsUpdate { available_commands } => {
            Some(SessionEvent::CommandsUpdated {
                commands: state::commands(
                    available_commands
                        .into_iter()
                        .filter_map(|command| serde_json::from_value(command).ok())
                        .collect(),
                    redactor,
                ),
            })
        }
        RawUpdate::UsageUpdate { used, size, cost } => state::usage(
            used.as_u64()?,
            size.as_u64()?,
            serde_json::from_value(cost).ok(),
        )
        .map(|usage| SessionEvent::UsageUpdated { usage }),
        RawUpdate::SessionInfoUpdate { title } => {
            state::title(serde_json::from_value(title).ok().flatten(), redactor)
                .map(|title| SessionEvent::TitleUpdated { title })
        }
        _ => None,
    }
}

fn format_permission_detail(
    input: RawPermissionInput,
    redactor: &StreamRedactor,
) -> Option<String> {
    let raw = match input {
        RawPermissionInput::Text(text) => text,
        RawPermissionInput::Fields(fields) => {
            let mut lines = Vec::new();
            if let Some(command) = fields.command {
                let text = match command {
                    RawCommandField::Text(s) => s,
                    RawCommandField::Argv(argv) => argv.join(" "),
                };
                if !text.trim().is_empty() {
                    lines.push(("Command", text));
                }
            } else if let Some(program) = fields.program
                && !program.trim().is_empty()
            {
                let text = if fields.args.is_empty() {
                    program
                } else {
                    format!("{program} {}", fields.args.join(" "))
                };
                lines.push(("Command", text));
            }
            if let Some(path) = fields.path
                && !path.trim().is_empty()
            {
                lines.push((
                    "Path",
                    platform::external_path(&path).map_or_else(
                        |_| safe_label(redactor, &path),
                        |path| safe_path_text(redactor, &path),
                    ),
                ));
            }
            if let Some(cwd) = fields.cwd
                && !cwd.trim().is_empty()
            {
                lines.push((
                    "Directory",
                    platform::external_path(&cwd).map_or_else(
                        |_| safe_label(redactor, &cwd),
                        |path| safe_path_text(redactor, &path),
                    ),
                ));
            }
            if let Some(url) = fields.url
                && !url.trim().is_empty()
            {
                lines.push(("URL", url));
            }
            if let Some(description) = fields.description
                && !description.trim().is_empty()
            {
                lines.push(("Description", description));
            }
            match lines.as_slice() {
                [] => return None,
                [(_, only)] => only.clone(),
                many => many
                    .iter()
                    .map(|(label, value)| format!("{label}: {value}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            }
        }
        RawPermissionInput::Other(_) => return None,
    };
    let cleaned = platform::clean_text(&redactor.redact_all(&raw));
    let redacted = redactor.redact_all(&cleaned);
    let (bounded, _) = bound_text(&redacted, PERMISSION_DETAIL_BYTES);
    (!bounded.trim().is_empty()).then_some(bounded)
}

fn normalize_permission(
    rpc_id: RpcId,
    raw: RawPermissionParams,
    redactor: &StreamRedactor,
) -> IncomingPermission {
    let tool = raw.tool_call.unwrap_or_default();
    let title = tool
        .title
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "Agent permission request".into());
    let tool_kind = map_tool_kind(tool.tool.kind.as_deref());
    let status = map_tool_status(tool.tool.status.as_deref());
    let call_id = tool
        .tool_call_id
        .as_deref()
        .map(|id| safe_label(redactor, id))
        .filter(|id| !id.trim().is_empty());
    let content = tool
        .content
        .map(|items| extract_tool_content(items, redactor).content)
        .unwrap_or_default();
    let summary = if !tool.locations.is_empty() {
        let paths: Vec<_> = tool
            .locations
            .iter()
            .map(|loc| {
                let path = safe_path_text(redactor, &loc.path);
                match loc.line {
                    Some(line) => format!("{path}:{line}"),
                    None => path,
                }
            })
            .collect();
        format!("{title} ({})", paths.join(", "))
    } else {
        title.clone()
    };
    let detail = tool.tool.input(redactor);
    let mut identifiers = std::collections::BTreeSet::new();
    let mut ambiguous = std::collections::BTreeSet::new();
    for option in &raw.options {
        if !identifiers.insert(&option.option_id) {
            ambiguous.insert(option.option_id.clone());
        }
    }
    let options = raw
        .options
        .into_iter()
        .filter(|opt| !ambiguous.contains(&opt.option_id))
        .filter_map(|opt| {
            let kind = match opt.kind.as_str() {
                "allow_once" => PermissionOptionKind::AllowOnce,
                "allow_always" => PermissionOptionKind::AllowAlways,
                "reject_once" => PermissionOptionKind::RejectOnce,
                "reject_always" => PermissionOptionKind::RejectAlways,
                _ => return None,
            };
            if safe_label(redactor, &opt.option_id) != opt.option_id {
                return None;
            }
            Some(PermissionOption {
                option_id: opt.option_id,
                name: safe_label(redactor, &opt.name),
                kind,
            })
        })
        .collect();
    let label = match &rpc_id {
        RpcId::Number(id) => id.to_string(),
        RpcId::Text(id) => safe_label(redactor, id),
    };
    IncomingPermission {
        rpc_id: PermissionId {
            wire: rpc_id,
            label,
            observed_prompt: 0,
            grant: None,
        },
        session_id: raw.session_id,
        title: safe_label(redactor, &title),
        tool_kind,
        summary: safe_label(redactor, &summary),
        detail,
        options,
        call_id,
        status,
        content,
    }
}

#[cfg(test)]
mod tests;
