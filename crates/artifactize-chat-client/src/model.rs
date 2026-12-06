//! The concrete client vocabulary. No daemon, ACP protocol or state storage types are exported.
use artifactize_provider::names::{DirectBackend, ModelId};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    path::{Path, PathBuf},
    str::FromStr,
};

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

/// One selectable value of an ACP `configOption`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigChoice {
    pub value: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// True when the choice represents an agent-native auto-approval / bypass mode.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bypass_warning: bool,
    /// The heading the agent lists this value under, for an option whose values are grouped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

/// How a `configOption` is chosen: one value of a list, or on and off.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigKind {
    #[default]
    Select,
    /// Its values, and its two choices, are `"false"` and `"true"`.
    Boolean,
}

impl ConfigKind {
    pub fn is_select(&self) -> bool {
        *self == Self::Select
    }
}

/// One typed `configOption` exposed to Chat and Settings.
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

/// A slash command a session's agent offers.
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

/// How much of its context window a session uses, as its agent reports it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextUsage {
    pub used: u64,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<UsageCost>,
}

/// What a session cost so far, in the currency its agent names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCost {
    pub amount: f64,
    pub currency: String,
}

/// What a session's agent last reported about it besides the conversation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentState {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<AgentCommand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<ContextUsage>,
}

impl AgentState {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// What Chat's agents reported they cost, summed from the context usage reports the daemon
/// received. A report's cost is the agent's own running total for its session, so each report
/// adds only what that total rose by since the session's previous report; a total that falls
/// counts again from the new value, as an agent that started counting over. Cost is never
/// estimated: `cost` is empty when no report summed here named one.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Spent {
    /// One sum per currency the agents named, in the currencies' order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cost: Vec<UsageCost>,
}

/// What one agent's reports in one project summed to on one day.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageEntry {
    /// The agent's display name, or its ID once it is no longer installed.
    pub agent: String,
    /// The project's name, as a session's label names it.
    pub project: String,
    pub spent: Spent,
}

/// One day's sums, on the daemon's calendar.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageDay {
    /// The day, `YYYY-MM-DD`.
    pub day: String,
    pub spent: Spent,
    /// Each agent and project that reported usage that day.
    pub entries: Vec<UsageEntry>,
}

/// A sum for one agent, or for one project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageTotal {
    /// The agent's or the project's name.
    pub name: String,
    pub spent: Spent,
}

/// What Chat's agents reported they cost over the most recent [`UsageReport::DAYS`] days: per
/// agent, per project and per day.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageReport {
    /// Today on the daemon's calendar, `YYYY-MM-DD`.
    pub today: String,
    pub agents: Vec<UsageTotal>,
    pub projects: Vec<UsageTotal>,
    /// The days with usage, newest first.
    pub days: Vec<UsageDay>,
}

impl UsageReport {
    /// How many days a report covers, today included: a month of work at a glance.
    pub const DAYS: u16 = 30;
}

/// What a session's usage popover sums: everything received for the session itself and for
/// the session's project, and everything received today.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUsage {
    pub session: Spent,
    pub today: Spent,
    /// The session's project's name.
    pub project: String,
    pub project_spent: Spent,
}

/// One user-selected `configOption` pair stored on `ChatTarget::Acp`.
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
    /// Portable display text produced by the host; never reinterpreted by the client OS.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

/// A bounded inline diff reported by an ACP tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDiff {
    /// Portable display text produced by the host; never reinterpreted by the client OS.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_text: Option<String>,
    pub new_text: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// One block of content an agent sent, as Chat keeps it: text, media or a resource. Media and
/// blob `data` is base64, left out when it was too large to keep.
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
    ResourceLink(Link),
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
    /// A running command's output, as it was written so far.
    Terminal {
        terminal_id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        output: String,
        /// Earlier output was left out to keep it bounded.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        truncated: bool,
    },
}

/// What an agent accepts in a message besides text and links, as it advertised it.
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

/// Lifecycle state of a Chat tool call.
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
    /// Disclosed in UI when the agent may persist this choice in its own settings files.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub persists_in_agent_settings: bool,
}

/// Classification from an agent; for display only, not an authority decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolKind {
    Read,
    Edit,
    Command,
    /// ACP `switch_mode`: the agent asks to change its session mode, such as leaving plan mode.
    /// Read from revision [`crate::wire::SWITCH_MODE_REVISION`].
    SwitchMode,
    Other,
}

/// One question in a bundled agent's form. Choices use their list positions
/// so the user's selection does not have to round-trip through display text.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionField {
    pub header: String,
    pub question: String,
    pub options: Vec<QuestionOption>,
    pub multiple: bool,
    pub allows_text: bool,
    pub secret: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

/// A live answer sent to the agent, never recorded as a conversation event.
#[derive(Clone, Serialize, Deserialize)]
pub struct QuestionAnswer {
    pub choices: Vec<usize>,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QuestionStatus {
    Pending,
    Answered,
    Cancelled,
}

/// Status of a permission request visible to attached clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PermissionStatus {
    Pending,
    Selected,
    Delivering,
    Delivered,
    Cancelled,
    Expired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectSelection {
    pub backend: DirectBackend,
    pub model: ModelId,
    #[serde(default)]
    pub effort: Option<String>,
}

/// The execution target chosen for a Chat session (`T-ILLEGAL-STATES`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "engine", rename_all = "camelCase")]
pub enum Target {
    /// Direct HTTP API provider (Codex OAuth, OpenAI, Anthropic, Gemini, or custom HTTP).
    Direct {
        backend: DirectBackend,
        model: ModelId,
        #[serde(default)]
        effort: Option<String>,
    },
    /// Unified ACP agentic CLI backend (built-in preset, Registry-installed, or custom).
    Acp {
        agent: AgentId,
        #[serde(default)]
        config: Vec<ConfigSelection>,
    },
    /// Retired `claude-agent` Chat target kept readable for historical sessions; cannot run new turns.
    LegacyClaudeAgent {
        model: ModelId,
        #[serde(default)]
        effort: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Head {
    Branch(String),
    /// A detached worktree, known by its folder.
    Detached(#[serde(with = "crate::platform::path_serde")] PathBuf),
}

/// Where a branch lives: a Git repository's checked-out branch, by the repository's common
/// directory, or a folder outside Git.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Place {
    Git {
        #[serde(with = "crate::platform::path_serde")]
        common: PathBuf,
        head: Head,
    },
    Folder(#[serde(with = "crate::platform::path_serde")] PathBuf),
}

/// A project: a Git repository, by its common directory, or a folder outside Git.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Project {
    Git(#[serde(with = "crate::platform::path_serde")] PathBuf),
    Folder(#[serde(with = "crate::platform::path_serde")] PathBuf),
}

impl Project {
    pub fn path(&self) -> &Path {
        match self {
            Self::Git(path) | Self::Folder(path) => path,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Label {
    pub project: String,
    pub project_key: Option<Project>,
    pub branch: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Branch {
    pub place: Place,
    pub project: String,
    pub name: String,
    #[serde(with = "crate::platform::path_serde")]
    pub workspace: PathBuf,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::platform::path_serde::option"
    )]
    pub common_dir: Option<PathBuf>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::platform::path_serde::option"
    )]
    pub worktree_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Running,
    Completed,
    Failed,
    Stopped,
    Interrupted,
}

/// The workspace view last used in this session, independent of its turn activity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionView {
    #[default]
    Conversation,
    Graph,
}

/// Where a session stands among the others: listed, pinned first in its project, or archived
/// out of the list with its agent's session closed until it is unarchived.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Shelf {
    #[default]
    Listed,
    Pinned,
    Archived,
}

impl Shelf {
    /// Neither pinned nor archived: the default, left out of the wire.
    pub fn is_listed(&self) -> bool {
        *self == Self::Listed
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Block {
    Text {
        text: String,
    },
    Thought {
        text: String,
    },
    Tool {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plugin_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        arguments: String,
        result: Option<ToolResult>,
        tool_kind: ToolKind,
        status: ToolStatus,
        summary: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        locations: Vec<ToolLocation>,
        /// What an agent reported about the call, in its order: text, media, resources, links,
        /// diffs and live command output.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        content: Vec<ToolContent>,
    },
    Plan {
        steps: Vec<PlanStep>,
    },
    Question {
        question_id: String,
        fields: Vec<QuestionField>,
        blocking: bool,
        status: QuestionStatus,
    },
    Permission {
        permission_id: String,
        title: String,
        tool_kind: ToolKind,
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        options: Vec<PermissionOption>,
        status: PermissionStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected_option_id: Option<String>,
        /// The tool call the request is about, and what it shows of it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        content: Vec<ToolContent>,
    },
    Notice {
        text: String,
    },
    /// A message's image, audio, resource or link, in its place among the message's text.
    Content {
        content: ContentBlock,
    },
    Task {
        task: Task,
    },
    Links {
        links: Vec<Link>,
    },
    Handoff {
        from: String,
        to: String,
        summary: String,
    },
}

/// A completed or failed tool result; a pending/running call has no result yet.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResult {
    pub output: String,
    pub failed: Option<bool>,
    pub exit_code: Option<i32>,
    pub omitted_lines: usize,
    pub output_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TurnState {
    Running,
    /// Derived live from `session.running && has_pending_permission`; never persisted in `Activity`.
    WaitingPermission,
    Completed,
    Stopped,
    Interrupted,
    Failed {
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Turn {
    pub user: String,
    /// What the user attached to the message: images, files and links, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<ContentBlock>,
    pub blocks: Vec<Block>,
    pub state: TurnState,
}

/// A server-selected URI, not interpreted by the conversation service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    pub uri: String,
    pub label: Option<String>,
}

/// Both target types see these Task states, separately from the Chat turn's end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Working,
    InputRequired,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    pub tool: String,
    pub status: TaskStatus,
    pub message: Option<String>,
    pub links: Vec<Link>,
    pub result: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct SessionId(String);

impl SessionId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl FromStr for SessionId {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        // IDs are portable single path components; leave space for on-disk suffixes.
        const MAX_ID_BYTES: usize = 128;
        if (1..=MAX_ID_BYTES).contains(&value.len())
            && !matches!(value, "." | "..")
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        {
            Ok(Self(value.into()))
        } else {
            Err("Invalid Chat session id.".into())
        }
    }
}
impl<'de> Deserialize<'de> for SessionId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// A recent agent-owned conversation that does not yet have a Chat row.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSession {
    pub id: SessionId,
    pub agent: AgentId,
    pub agent_name: String,
    pub title: String,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessions {
    pub sessions: Vec<AgentSession>,
    pub trust_required: Vec<crate::settings::TrustRequirement>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub id: SessionId,
    /// The name it is shown by: the one a person gave it, else the title its agent or its
    /// first message gave it.
    pub title: String,
    /// The name a person gave it, which wins over the agent's title until it is cleared.
    /// Unset fields are left out, so a session nobody named or shelved reads as it did
    /// before revision 4.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Shelf::is_listed")]
    pub shelf: Shelf,
    #[serde(with = "crate::platform::path_serde")]
    pub worktree: PathBuf,
    pub repository: Option<Identity>,
    pub branch: Place,
    pub label: Label,
    pub target: Option<Target>,
    pub view: SessionView,
    pub created_at: String,
    pub updated_at: String,
    pub running: bool,
    /// The running turn waits on a person: a pending permission request or a blocking agent
    /// question.
    pub waiting_permission: bool,
    pub outcome: Option<Outcome>,
    pub unseen: bool,
    pub unavailable: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<crate::mcp::Session>,
    /// The session this one is a side chat of: a session of its own, left out of the session
    /// list, whose first message carries a summary of that session's conversation. A daemon
    /// before revision [`crate::wire::SIDE_REVISION`] has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_of: Option<SessionId>,
}

/// The URI of the embedded text resource that carries a summary of session `of`'s conversation
/// in its side chat's first message.
pub fn side_summary_uri(of: &SessionId) -> String {
    format!("{SIDE_SUMMARY_SCHEME}{of}")
}

/// The session whose conversation a side chat's summary resource summarizes, from its URI.
pub fn side_summary_of(uri: &str) -> Option<SessionId> {
    uri.strip_prefix(SIDE_SUMMARY_SCHEME)?.parse().ok()
}

const SIDE_SUMMARY_SCHEME: &str = "chat-summary:";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub session: Session,
    pub turns: Vec<Turn>,
    pub live_config_options: Vec<ConfigOption>,
    /// What the session's agent reported: its commands and context usage.
    #[serde(default, skip_serializing_if = "AgentState::is_empty")]
    pub agent: AgentState,
    pub handoff_from: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchListing {
    pub branches: Vec<Branch>,
    pub sessions: Vec<Session>,
}

/// Transcript changes, in recorder order. A settled outcome explicitly ends the turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Item {
    TextDelta {
        text: String,
        thought: bool,
    },
    User {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<ContentBlock>,
    },
    Block {
        block: Box<Block>,
    },
    QuestionSettled {
        question_id: String,
        status: QuestionStatus,
    },
    TurnEnded {
        state: TurnState,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Follow {
    Replay {
        view: Box<View>,
        cursor: u64,
    },
    Change {
        sequence: u64,
        turn: usize,
        item: Item,
    },
    State {
        session: Box<Session>,
        live_config_options: Vec<ConfigOption>,
        #[serde(default, skip_serializing_if = "AgentState::is_empty")]
        agent: AgentState,
    },
    Removed,
}
