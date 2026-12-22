//! The lines Claude Code writes in `stream-json` mode, parsed once into types, and the lines
//! artifactize writes back. Fields artifactize does not use are ignored; an unknown line or
//! block type is `Other`, since Claude Code adds new ones between versions.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::{json_lines, names::ModelId};

pub use crate::json_lines::{ChannelError, Problem};

/// Claude Code's stream.
pub type Channel<R, W> = json_lines::Channel<R, W, Line>;

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin> Channel<R, W> {
    pub fn new(reader: R, writer: W) -> Self {
        Self::of("Claude Code", reader, writer)
    }
}

/// One line from Claude Code.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Line {
    /// Claude Code asks the host something: here, a message for the host's MCP server.
    ControlRequest {
        request_id: ClaudeRequestId,
        request: ControlRequest,
    },
    /// The answer to a request the host sent: here, `initialize`.
    ControlResponse {
        response: ControlResponse,
    },
    System(System),
    Assistant(Assistant),
    User(User),
    StreamEvent {
        event: StreamEvent,
        #[serde(default)]
        parent_tool_use_id: Option<ClaudeToolUseId>,
    },
    RateLimitEvent {
        rate_limit_info: RateLimit,
    },
    Result(Box<TurnResult>),
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
pub enum ControlRequest {
    McpMessage {
        server_name: String,
        message: Value,
    },
    CanUseTool {
        tool_name: String,
        tool_use_id: ClaudeToolUseId,
        input: Value,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
pub enum ControlResponse {
    Success {
        request_id: ClaudeRequestId,
        #[serde(default)]
        response: Option<Value>,
    },
    Error {
        request_id: ClaudeRequestId,
        #[serde(default)]
        error: String,
    },
}

/// What `initialize` answers: the session's account, Claude Code's version, and the
/// models and commands it offers. No message has been sent, so no tokens were used.
#[derive(Debug, Default, Deserialize)]
pub struct Initialized {
    #[serde(default)]
    pub models: Vec<Model>,
    #[serde(default)]
    pub commands: Vec<SlashCommand>,
    #[serde(default)]
    pub account: Option<Account>,
    #[serde(default)]
    pub claude_code_version: Option<String>,
    #[serde(default)]
    pub current_permission_mode: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    /// What `--model` takes: an alias such as `opus`, or a model id.
    pub value: String,
    /// The model id the value runs.
    #[serde(default)]
    pub resolved_model: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    pub supports_effort: Option<bool>,
    pub supported_effort_levels: Option<Vec<String>>,
    pub default_effort: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlashCommand {
    pub name: String,
    pub description: Option<String>,
    pub argument_hint: Option<CommandHint>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum CommandHint {
    Text(String),
    Words(Vec<String>),
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    #[serde(default)]
    pub subscription_type: Option<String>,
    #[serde(default)]
    pub api_provider: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
pub enum System {
    /// The session started, with the model it runs.
    Init {
        #[serde(default, deserialize_with = "reported_model")]
        model: Option<ModelId>,
        #[serde(default, rename = "permissionMode")]
        permission_mode: Option<String>,
        terminal_slash_commands: Option<Vec<String>>,
    },
    CompactBoundary {
        compact_metadata: Option<CompactMetadata>,
    },
    Status {
        #[serde(default)]
        status: Option<String>,
        #[serde(default, rename = "permissionMode")]
        permission_mode: Option<String>,
    },
    LocalCommandOutput {
        #[serde(default)]
        content: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
pub struct CompactMetadata {
    pub trigger: Option<CompactTrigger>,
    pub post_tokens: Option<u64>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactTrigger {
    Manual,
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
pub struct Assistant {
    pub message: AssistantMessage,
    #[serde(default)]
    pub error: Option<AssistantError>,
    #[serde(default)]
    pub parent_tool_use_id: Option<ClaudeToolUseId>,
}

/// Why Claude Code could not answer: it writes the reason as a synthetic assistant message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssistantError {
    AuthenticationFailed,
    BillingError,
    RateLimit,
    InvalidRequest,
    ServerError,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Deserialize)]
pub struct AssistantMessage {
    /// Absent, or empty, on the synthetic message of an error.
    #[serde(default, deserialize_with = "nonempty")]
    pub id: Option<ClaudeMessageId>,
    #[serde(default, deserialize_with = "reported_model")]
    pub model: Option<ModelId>,
    #[serde(default)]
    pub content: Vec<Block>,
    #[serde(default)]
    pub usage: Option<Usage>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Text {
        text: String,
    },
    Thinking {
        #[serde(default)]
        thinking: String,
        #[serde(default)]
        signature: String,
    },
    #[serde(alias = "server_tool_use", alias = "mcp_tool_use")]
    ToolUse {
        id: ClaudeToolUseId,
        name: String,
        #[serde(default)]
        input: Value,
    },
    #[serde(
        alias = "mcp_tool_result",
        alias = "web_fetch_tool_result",
        alias = "web_search_tool_result",
        alias = "tool_search_tool_result",
        alias = "code_execution_tool_result",
        alias = "bash_code_execution_tool_result",
        alias = "text_editor_code_execution_tool_result"
    )]
    ToolResult {
        tool_use_id: ClaudeToolUseId,
        #[serde(default)]
        content: ResultContent,
        #[serde(default)]
        is_error: bool,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
pub struct User {
    pub message: UserMessage,
    #[serde(default)]
    pub tool_use_result: Option<Value>,
    #[serde(default)]
    pub parent_tool_use_id: Option<ClaudeToolUseId>,
}

#[derive(Debug, Deserialize)]
pub struct UserMessage {
    pub content: UserContent,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum UserContent {
    Text(String),
    Blocks(Vec<UserBlock>),
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UserBlock {
    Text {
        text: String,
    },
    /// An image the user pasted; its `source` as Claude Code saved it (base64 or a URL).
    Image {
        #[serde(default)]
        source: Value,
    },
    #[serde(
        alias = "mcp_tool_result",
        alias = "web_fetch_tool_result",
        alias = "web_search_tool_result",
        alias = "tool_search_tool_result",
        alias = "code_execution_tool_result",
        alias = "bash_code_execution_tool_result",
        alias = "text_editor_code_execution_tool_result"
    )]
    ToolResult {
        tool_use_id: ClaudeToolUseId,
        #[serde(default)]
        content: ResultContent,
        #[serde(default)]
        is_error: bool,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum ResultContent {
    Text(String),
    Blocks(Vec<ResultBlock>),
    Other(Value),
}

impl Default for ResultContent {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResultBlock {
    Text {
        text: String,
    },
    Image {
        source: ImageSource,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ImageSource {
    pub media_type: String,
    pub data: String,
}

/// The Messages API's streaming events, which Claude Code passes on.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamEvent {
    MessageStart {
        message: StartedMessage,
    },
    ContentBlockStart {
        index: usize,
        content_block: Block,
    },
    ContentBlockDelta {
        index: usize,
        delta: Delta,
    },
    ContentBlockStop {
        index: usize,
    },
    MessageDelta {
        #[serde(default)]
        usage: Option<Usage>,
    },
    MessageStop,
    #[serde(other)]
    Other,
}

fn reported_model<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<ModelId>, D::Error> {
    Option::<String>::deserialize(de)?
        .filter(|name| !name.is_empty())
        .map(|name| name.parse().map_err(serde::de::Error::custom))
        .transpose()
}

#[derive(Debug, Deserialize)]
pub struct StartedMessage {
    pub id: ClaudeMessageId,
    #[serde(default, deserialize_with = "reported_model")]
    pub model: Option<ModelId>,
    #[serde(default)]
    pub usage: Option<Usage>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Delta {
    #[serde(rename = "text_delta")]
    Text { text: String },
    #[serde(rename = "thinking_delta")]
    Thinking { thinking: String },
    #[serde(other)]
    Other,
}

/// One response's token counters, as the Messages API reports them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub cache_read_input_tokens: Option<u64>,
    #[serde(default)]
    pub cache_creation_input_tokens: Option<u64>,
    #[serde(default)]
    pub cache_creation: Option<CacheCreation>,
    #[serde(default)]
    pub output_tokens_details: Option<OutputDetails>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct CacheCreation {
    #[serde(default)]
    pub ephemeral_1h_input_tokens: Option<u64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct OutputDetails {
    #[serde(default)]
    pub thinking_tokens: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateLimit {
    pub status: LimitStatus,
    /// When the window resets; Claude Code writes Unix seconds.
    #[serde(default, deserialize_with = "unix_time")]
    pub resets_at: Option<time::OffsetDateTime>,
    /// The window: `five_hour`, `seven_day` and others.
    #[serde(default)]
    pub rate_limit_type: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitStatus {
    Allowed,
    AllowedWarning,
    Rejected,
    #[serde(other)]
    Other,
}

/// What the CLI reports for a terminal turn. Consumers decide which endings count as success.
#[derive(Debug, Deserialize)]
pub struct TurnResult {
    #[serde(default)]
    pub subtype: String,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub structured_output: Option<Value>,
    #[serde(default)]
    pub errors: Vec<String>,
    #[serde(default)]
    pub stop_reason: Option<String>,
    #[serde(default)]
    pub terminal_reason: Option<String>,
    #[serde(default)]
    pub startup_failure_reason: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
    pub total_cost_usd: Option<f64>,
    #[serde(rename = "modelUsage")]
    pub model_usage: Option<BTreeMap<String, ModelUsage>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsage {
    pub context_window: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct Origin {
    pub kind: String,
}

/// An id that may be absent or empty: `None` then.
fn nonempty<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ClaudeMessageId>, D::Error> {
    Option::<String>::deserialize(deserializer)?
        .filter(|id| !id.is_empty())
        .map(|id| id.parse().map_err(serde::de::Error::custom))
        .transpose()
}

/// Unix seconds as a time; a time out of range is unknown.
fn unix_time<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<time::OffsetDateTime>, D::Error> {
    Ok(Option::<i64>::deserialize(deserializer)?
        .and_then(|seconds| time::OffsetDateTime::from_unix_timestamp(seconds).ok()))
}

// Claude Code's opaque wire identities are nonempty and are never interpreted as paths or names.
macro_rules! identity {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl std::str::FromStr for $name {
            type Err = String;
            fn from_str(value: &str) -> Result<Self, Self::Err> {
                if value.is_empty() {
                    Err(format!("Invalid {}: {value:?}", stringify!($name)))
                } else {
                    Ok(Self(value.into()))
                }
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
                String::deserialize(de)?
                    .parse()
                    .map_err(serde::de::Error::custom)
            }
        }
    };
}

identity!(ClaudeMessageId);
identity!(ClaudeToolUseId);
identity!(ClaudeRequestId);

/// A host control request, correlated by its opaque request id.
pub fn control(request_id: &str, request: Value) -> Value {
    json!({"type": "control_request", "request_id": request_id, "request": request})
}

/// A user message with native CLI context enabled and human provenance.
pub fn human_message(session_id: &str, content: Vec<Value>) -> Value {
    let mut message = user_message(session_id, content);
    message["origin"] = json!({"kind": "human"});
    message
}

/// A user message sent verbatim, without CLI-supplied context for this turn.
pub fn verbatim(text: &str) -> Value {
    let mut message = user_message("", vec![json!({"type": "text", "text": text})]);
    message["client_composed"] = json!(true);
    message
}

fn user_message(session_id: &str, content: Vec<Value>) -> Value {
    json!({
        "type": "user", "session_id": session_id,
        "message": {"role": "user", "content": content},
        "parent_tool_use_id": null,
    })
}

/// A successful control reply. Its data is specific to the request subtype.
pub fn reply(request_id: &ClaudeRequestId, response: Value) -> Value {
    json!({
        "type": "control_response",
        "response": {"subtype": "success", "request_id": request_id, "response": response},
    })
}

/// The refusal of a control request artifactize does not serve.
pub fn refusal(request_id: &ClaudeRequestId, error: &str) -> Value {
    json!({
        "type": "control_response",
        "response": {"subtype": "error", "request_id": request_id, "error": error},
    })
}
