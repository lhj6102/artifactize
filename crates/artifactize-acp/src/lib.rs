//! ACP v1 transport, Workspace Trust, agent discovery and native sign-in.

pub mod catalog;
mod launcher;
mod native;
pub mod sign_in;
pub use launcher::LaunchError;
#[doc(hidden)]
pub mod platform;
mod process;
pub(crate) mod redactor;
mod storage;
mod task;
pub use storage::State;
pub mod transport;
pub mod trust;
mod wire;
pub mod workspace;
pub use artifactize_provider::secret::Inventory;

use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};

use artifactize_provider::llm::error::{Code, Failure};

/// Maximum length of an ACP agent identifier (`[a-z][a-z0-9-]{0,63}`).
pub const MAX_AGENT_ID_BYTES: usize = 64;

/// Validated ACP agent identifier (`[a-z][a-z0-9-]{0,63}`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct AgentId(String);

impl AgentId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for AgentId {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let bytes = value.as_bytes();
        let valid = (1..=MAX_AGENT_ID_BYTES).contains(&bytes.len())
            && bytes[0].is_ascii_lowercase()
            && bytes[1..]
                .iter()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-');
        if valid {
            Ok(Self(value.to_owned()))
        } else {
            Err(format!(
                "Invalid ACP agent id {value:?}: expected 1–{MAX_AGENT_ID_BYTES} lowercase ASCII letters, digits or hyphens starting with a letter."
            ))
        }
    }
}

impl<'de> Deserialize<'de> for AgentId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

impl fmt::Display for AgentId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl AsRef<str> for AgentId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Canonical ACP `configOptions` category normalized at the edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigCategory {
    Model,
    Mode,
    ThoughtLevel,
    Other,
}

impl ConfigCategory {
    /// Dependency order for applying config options before `session/prompt`:
    /// `model` -> `mode` -> `thought_level` -> rest.
    pub fn apply_rank(self) -> u8 {
        match self {
            Self::Model => 0,
            Self::Mode => 1,
            Self::ThoughtLevel => 2,
            Self::Other => 3,
        }
    }
}

/// One selectable value of an ACP `configOption`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigChoice {
    pub value: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Warn that changing an agent-provided option may affect approvals; ACP cannot attest its behavior.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bypass_warning: bool,
    /// The heading the agent lists this value under, for an option whose values are grouped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

impl ConfigChoice {
    pub(crate) fn from_agent(value: String, name: String, description: Option<String>) -> Self {
        Self {
            value,
            name,
            description,
            // Agent-reported categories, IDs, and labels say nothing about approval behavior.
            bypass_warning: true,
            group: None,
        }
    }
}

/// How a `configOption` is chosen: one value of a list, or on and off.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigKind {
    #[default]
    Select,
    /// Its values are `"false"` and `"true"`, which are also its two choices.
    Boolean,
}

impl ConfigKind {
    pub fn is_select(&self) -> bool {
        *self == Self::Select
    }
}

/// One `configOption` advertised by an ACP agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigOption {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub category: ConfigCategory,
    #[serde(default, skip_serializing_if = "ConfigKind::is_select")]
    pub kind: ConfigKind,
    pub current_value: String,
    pub choices: Vec<ConfigChoice>,
}

/// A slash command an ACP agent offers for its session, as it advertised it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCommand {
    /// The name without its leading `/`.
    pub name: String,
    pub description: String,
    /// What the command takes after its name, when it takes anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// A way an ACP agent signs in when asked to with ACP `authenticate`, as it advertised it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthMethod {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// How much of its context window an agent's session uses, as the agent reports it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextUsage {
    /// Tokens in the context.
    pub used: u64,
    /// The context window, in tokens.
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<UsageCost>,
}

/// What a session has cost so far, in the currency the agent names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCost {
    pub amount: f64,
    pub currency: String,
}

/// One requested value for an ACP `configOption`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigSelection {
    pub id: String,
    pub value: String,
    #[serde(default)]
    pub category: Option<ConfigCategory>,
}

/// A file location reported by an ACP tool call (UI hint only, never a security boundary).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolLocation {
    #[serde(with = "crate::platform::path_serde")]
    pub path: std::path::PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

/// A link an ACP tool call returned as a `resource_link`, relayed as the agent gave it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolLink {
    pub uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// A bounded inline diff reported by an ACP tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDiff {
    #[serde(with = "crate::platform::path_serde")]
    pub path: std::path::PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_text: Option<String>,
    pub new_text: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// One ACP content block as an agent sent it: text, media or a resource, bounded and redacted
/// at the edge. Media and blob `data` is base64 and is left out (`None`) when it is too large to
/// keep or names a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum ContentBlock {
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        truncated: bool,
    },
    Image {
        mime_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        uri: Option<String>,
    },
    Audio {
        mime_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<String>,
    },
    ResourceLink(ToolLink),
    Resource {
        uri: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime_type: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        blob: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        truncated: bool,
    },
}

/// What an agent accepts in a prompt besides text and resource links, as its `initialize`
/// advertised it (ACP `promptCapabilities`). Only these kinds are ever offered or sent to it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptCapabilities {
    #[serde(default)]
    pub image: bool,
    #[serde(default)]
    pub audio: bool,
    #[serde(default)]
    pub embedded_context: bool,
}

/// Who a conversation message's content is from: the user, the agent's reply or its thinking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MessageRole {
    User,
    Agent,
    Thought,
}

/// One item of what an agent reported about a tool call, in the order it sent them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum ToolContent {
    Content {
        content: ContentBlock,
    },
    Diff(ToolDiff),
    /// Where a command's live output goes, by the terminal ID its output names.
    Terminal {
        terminal_id: String,
    },
}

/// How a tool call's command ended, as the agent reported it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolExit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
}

/// Lifecycle state of an ACP tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Cancelled,
}

/// Status of one step in an ACP agent plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlanStepStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
}

/// One step in an ACP agent plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanStep {
    pub content: String,
    pub status: PlanStepStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
}

/// Agent-advertised permission classification for display only, not a persistence policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

/// One validated option on an ACP permission card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: PermissionOptionKind,
}

/// Structured ACP transport or setup failure mapped cleanly to `agent::error::Failure`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    Missing {
        agent: String,
        hint: String,
    },
    TooOld {
        agent: String,
        version: semver::Version,
        minimum: semver::Version,
    },
    SignedOut {
        agent: String,
        hint: String,
    },
    Quota {
        agent: String,
    },
    RateLimit {
        agent: String,
    },
    TrustRequired(Box<trust::TrustRequirement>),
    LaunchRefused(String),
    ModeMismatch {
        requested: String,
        actual: Option<String>,
    },
    Rpc(Box<wire::RpcError>),
    Failed(String),
}

impl Problem {
    pub fn classify_text(agent: &str, hint: &str, text: &str) -> Option<Self> {
        let lower = text.to_ascii_lowercase();
        let contains = |markers: &[&str]| markers.iter().any(|marker| lower.contains(marker));
        if contains(&[
            "authentication required",
            "auth_required",
            "unauthenticated",
            "not authenticated",
            "not logged in",
            "not signed in",
            "login required",
            "select an authentication method",
            "no auth method",
            "credentials not found",
            "no browser is available here",
        ]) {
            Some(Self::SignedOut {
                agent: agent.to_owned(),
                hint: hint.to_owned(),
            })
        } else if contains(&[
            "quota_exhausted",
            "quota exhausted",
            "quota exceeded",
            "usage limit reached",
            "usage quota",
        ]) {
            Some(Self::Quota {
                agent: agent.to_owned(),
            })
        } else if contains(&[
            "resource_exhausted",
            "rate_limit_exceeded",
            "rate limit",
            "error 429",
            "code 429",
        ]) || lower.starts_with("429 ")
        {
            Some(Self::RateLimit {
                agent: agent.to_owned(),
            })
        } else {
            None
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&Failure::from(self.clone()), formatter)
    }
}

impl From<Problem> for Failure {
    fn from(problem: Problem) -> Self {
        match problem {
            Problem::Missing { agent, hint } => Self::new(
                Code::Authentication,
                format!("{agent} is not installed on PATH. {hint}"),
            ),
            Problem::TooOld {
                agent,
                version,
                minimum,
            } => Self::new(
                Code::Configuration,
                format!("{agent} {version} is too old; update to {minimum} or newer."),
            ),
            Problem::SignedOut { agent, hint } => Self::new(
                Code::Authentication,
                format!("{agent} requires sign-in. {hint}"),
            ),
            Problem::Quota { agent } => Self::new(
                Code::Quota,
                format!(
                    "Your {agent} account reached its usage quota. Try again when your quota resets."
                ),
            ),
            Problem::RateLimit { agent } => Self::new(
                Code::RateLimit,
                format!("{agent} is rate limiting this account. Try again later."),
            ),
            Problem::TrustRequired(req) => Self::new(
                Code::Configuration,
                format!(
                    "Workspace trust is required before starting {} in {}.",
                    req.agent_id,
                    req.scope.display_label()
                ),
            ),
            Problem::ModeMismatch { requested, actual } => Self::new(
                Code::Configuration,
                match actual {
                    Some(actual) => format!(
                        "ACP agent did not confirm requested mode {requested:?} (reported {actual:?})."
                    ),
                    None => format!(
                        "Requested mode {requested:?} is no longer offered by the ACP agent."
                    ),
                },
            ),
            Problem::LaunchRefused(message) => Self::new(Code::Configuration, message),
            Problem::Rpc(error) => error.failure,
            Problem::Failed(message) => Self::new(Code::ProviderError, message),
        }
    }
}

/// Classification from an agent; for display only, not an authority decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolKind {
    Read,
    Edit,
    Command,
    /// ACP `switch_mode`: the agent asks to change its session mode, such as leaving plan mode.
    SwitchMode,
    Other,
}

impl ToolKind {
    pub fn for_name(name: &str) -> Self {
        match name {
            "read" | "list" | "glob" | "grep" => Self::Read,
            "edit" | "write" => Self::Edit,
            "run_command" => Self::Command,
            _ => Self::Other,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Edit => "edit",
            Self::Command => "command",
            Self::SwitchMode => "switch_mode",
            Self::Other => "other",
        }
    }
    pub fn from_db(text: &str) -> Self {
        match text {
            "read" => Self::Read,
            "edit" => Self::Edit,
            "command" => Self::Command,
            "switch_mode" => Self::SwitchMode,
            _ => Self::Other,
        }
    }
}

#[cfg(test)]
#[path = "platform/tests.rs"]
mod test_os;
