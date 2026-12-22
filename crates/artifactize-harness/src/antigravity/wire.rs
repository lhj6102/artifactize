//! The lines the Antigravity CLI writes in stream-json mode, parsed once into types. Fields
//! artifactize does not use are ignored; an unknown event or step type is `Other`, since new
//! versions add them.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{Code, Failure};

/// A conversation in the CLI's store.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct ConversationId(String);

impl ConversationId {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The ID if it is a UUID, which names one thing only, also as a file name.
    pub fn uuid(&self) -> Option<&str> {
        let groups: Vec<&str> = self.0.split('-').collect();
        (groups.iter().map(|group| group.len()).eq(UUID_GROUPS)
            && groups
                .iter()
                .all(|group| group.bytes().all(|byte| byte.is_ascii_hexdigit())))
        .then_some(&self.0)
    }
}

/// The digits of a UUID's groups (RFC 9562, section 4).
const UUID_GROUPS: [usize; 5] = [8, 4, 4, 4, 12];

/// The CLI writes a UUID. The ID goes back to it as an argument, so nothing that could be
/// read as an option or a pattern is taken for one.
impl TryFrom<String> for ConversationId {
    type Error = &'static str;

    fn try_from(id: String) -> Result<Self, Self::Error> {
        if id.starts_with(|first: char| first.is_ascii_alphanumeric())
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            Ok(Self(id))
        } else {
            Err("not a conversation ID")
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// The conversation started.
    Init { conversation_id: ConversationId },
    /// A step of the conversation started, wrote text, or ended.
    StepUpdate { step_update: Step },
    /// The turn a user message started has ended.
    Result { result: TurnResult },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
pub struct Step {
    pub step_index: u64,
    pub state: State,
    pub step_type: StepType,
    #[serde(default)]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub text_delta: String,
    #[serde(default)]
    pub usage: Option<Usage>,
    #[serde(default)]
    pub tool_info: Option<ToolInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum State {
    Active,
    Done,
    Error,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepType {
    /// One answer of the model: text, tool calls, or both.
    AgentResponse,
    Tool,
    /// The conversation so far was replaced by a summary of it.
    Checkpoint,
    #[serde(other)]
    Other,
}

/// `input_tokens` leaves out what was read from the provider's cache, and `output_tokens`
/// includes the thinking.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub thinking_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
}

#[derive(Debug, Deserialize)]
pub struct ToolInfo {
    #[serde(default)]
    pub parameters: Value,
    /// The result's text as the model got it; a failed tool's is in `error`.
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub error: Option<ToolError>,
}

#[derive(Debug, Deserialize)]
pub struct ToolError {
    #[serde(default)]
    pub message: String,
}

#[derive(Debug, Deserialize)]
pub struct TurnResult {
    pub status: Status,
    #[serde(default)]
    pub response: String,
    #[serde(default)]
    pub structured_output: Option<Value>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Status {
    Success,
    #[serde(other)]
    Failed,
}

/// The line that sends one user message.
pub fn user(text: &str) -> Value {
    json!({"event": "user", "message": {"content": text}})
}

/// Why a turn failed, as its result words it.
pub fn failure(error: Option<&str>) -> Failure {
    let error = error.unwrap_or("it gave no reason");
    if error.contains("authentication") {
        return signed_out();
    }
    Failure::new(
        Code::ProviderError,
        format!(
            "The Antigravity CLI could not answer: {}",
            crate::cli::shown(error)
        ),
    )
}

fn signed_out() -> Failure {
    Failure::new(
        Code::Authentication,
        "The Antigravity CLI is not signed in, or its login expired; run `agy login`.",
    )
}

/// The start of the line the CLI writes on stderr for a failure, before its JSON.
const ERROR_LINE: &str = "AGY_ERROR: ";

/// The machine-readable reason of a failure: a canonical gRPC status and a text.
#[derive(Deserialize)]
struct Reported {
    #[serde(default)]
    status: String,
    #[serde(default)]
    short_error: String,
    /// The limit is one on the rate of requests, not the plan's.
    #[serde(default)]
    retryable: bool,
}

/// What the CLI writes when artifactize stops it, which explains nothing.
const INTERRUPTED: &str = "error: interrupted";

/// A provider failure with the reason the CLI wrote on stderr: its own classification, else
/// the text. A failure artifactize found itself keeps its reason.
pub fn explained(failure: Failure, stderr: &str) -> Failure {
    let stderr = stderr
        .strip_suffix(INTERRUPTED)
        .unwrap_or(stderr)
        .trim_end();
    if failure.code != Code::ProviderError || stderr.is_empty() {
        return failure;
    }
    let reported = stderr
        .lines()
        .filter_map(|line| line.trim().strip_prefix(ERROR_LINE))
        .filter_map(|json| serde_json::from_str::<Reported>(json).ok())
        .next_back();
    let Some(reported) = reported else {
        return Failure {
            message: format!("{} On stderr: {stderr}", failure.message),
            ..failure
        };
    };
    let because = |code, what: &str| {
        Failure::new(
            code,
            format!("{what} {}", crate::cli::shown(&reported.short_error)),
        )
    };
    match reported.status.as_str() {
        "UNAUTHENTICATED" => signed_out(),
        "PERMISSION_DENIED" => because(
            Code::Authentication,
            "The Antigravity service refused this sign-in:",
        ),
        "RESOURCE_EXHAUSTED" if reported.retryable => {
            because(Code::RateLimit, "The Antigravity service limited requests:")
        }
        "RESOURCE_EXHAUSTED" => because(
            Code::Quota,
            "The Antigravity plan's limit is reached; `agy usage` shows when it resets.",
        ),
        "UNAVAILABLE" | "DEADLINE_EXCEEDED" | "INTERNAL" => {
            because(Code::Transient, "The Antigravity service failed:")
        }
        _ => failure,
    }
}

#[cfg(test)]
mod tests;
