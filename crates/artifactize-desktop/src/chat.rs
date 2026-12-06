//! Chat through the Chat client seam (DS-CHAT-BY-CLIENT): the app maps the daemon's sessions
//! and conversations into its own view model (DS-OWN-VIEW), and recognises the Runs a
//! conversation refers to, which it reads through the Verify library (DS-RUN-REFERENCE).
use artifactize_chat_client::{self as client, Head, Place, Reply, Request, SessionId};
use artifactize_core::{config, runs};
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{
    App, Failure,
    browse::{BranchKey, PathKey},
    ids::{RunKey, SessionKey},
};

pub(crate) mod changes;
pub(crate) mod commit;
pub(crate) mod first_run;
pub(crate) mod fix;
pub(crate) mod mcp;
pub(crate) mod mention;
pub(crate) mod notice;
pub(crate) mod plan;
pub(crate) mod plugin;
mod run_link;
mod service;
pub(crate) mod side;
mod signals;

pub(crate) use crate::browse::RunOrigin;
pub(crate) use service::{Chat, unexpected};
pub use signals::ChatAttention;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ChatConfigCategory {
    Model,
    Mode,
    ThoughtLevel,
    Other,
}

impl From<client::ConfigCategory> for ChatConfigCategory {
    fn from(category: client::ConfigCategory) -> Self {
        match category {
            client::ConfigCategory::Model => Self::Model,
            client::ConfigCategory::Mode => Self::Mode,
            client::ConfigCategory::ThoughtLevel => Self::ThoughtLevel,
            client::ConfigCategory::Other => Self::Other,
        }
    }
}

impl From<ChatConfigCategory> for client::ConfigCategory {
    fn from(category: ChatConfigCategory) -> Self {
        match category {
            ChatConfigCategory::Model => Self::Model,
            ChatConfigCategory::Mode => Self::Mode,
            ChatConfigCategory::ThoughtLevel => Self::ThoughtLevel,
            ChatConfigCategory::Other => Self::Other,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatConfigChoice {
    pub value: String,
    pub name: String,
    pub description: Option<String>,
    pub bypass_warning: bool,
    /// The heading the agent lists this value under, for an option whose values are grouped.
    pub group: Option<String>,
}

impl From<client::ConfigChoice> for ChatConfigChoice {
    fn from(choice: client::ConfigChoice) -> Self {
        Self {
            value: choice.value,
            name: choice.name,
            description: choice.description,
            bypass_warning: choice.bypass_warning,
            group: choice.group,
        }
    }
}

/// How an option is chosen: one value of a list, or on and off (`"true"` or `"false"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ChatConfigKind {
    Select,
    Boolean,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatConfigOption {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub category: ChatConfigCategory,
    pub kind: ChatConfigKind,
    pub current_value: String,
    pub choices: Vec<ChatConfigChoice>,
}

impl From<client::ConfigOption> for ChatConfigOption {
    fn from(option: client::ConfigOption) -> Self {
        Self {
            id: option.id,
            name: option.name,
            description: option.description,
            category: option.category.into(),
            kind: match option.kind {
                client::ConfigKind::Select => ChatConfigKind::Select,
                client::ConfigKind::Boolean => ChatConfigKind::Boolean,
            },
            current_value: option.current_value,
            choices: option.choices.into_iter().map(Into::into).collect(),
        }
    }
}

/// A slash command the session's agent offers, its name without the leading `/`.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatAgentCommand {
    pub name: String,
    pub description: String,
    /// What it takes after its name, when it takes anything.
    pub hint: Option<String>,
}

/// How much of its context window the session uses, in tokens, and what it cost so far.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatContextUsage {
    pub used: u32,
    pub size: u32,
    pub cost: Option<ChatUsageCost>,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatUsageCost {
    pub amount: f64,
    pub currency: String,
}

/// What the session's agent last reported about it besides the conversation.
#[derive(Debug, Clone, Default, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatAgentState {
    pub commands: Vec<ChatAgentCommand>,
    pub usage: Option<ChatContextUsage>,
}

impl From<client::AgentState> for ChatAgentState {
    fn from(state: client::AgentState) -> Self {
        // A context window is far below 2^32 tokens; a larger count reads as full.
        let count = |tokens: u64| u32::try_from(tokens).unwrap_or(u32::MAX);
        Self {
            commands: state
                .commands
                .into_iter()
                .map(|command| ChatAgentCommand {
                    name: command.name,
                    description: command.description,
                    hint: command.hint,
                })
                .collect(),
            usage: state.usage.map(|usage| ChatContextUsage {
                used: count(usage.used),
                size: count(usage.size),
                cost: usage.cost.map(|cost| ChatUsageCost {
                    amount: cost.amount,
                    currency: cost.currency,
                }),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatConfigSelection {
    pub id: String,
    pub value: String,
    #[serde(default)]
    pub category: Option<ChatConfigCategory>,
}

impl From<client::ConfigSelection> for ChatConfigSelection {
    fn from(selection: client::ConfigSelection) -> Self {
        Self {
            id: selection.id,
            value: selection.value,
            category: selection.category.map(Into::into),
        }
    }
}

impl From<ChatConfigSelection> for client::ConfigSelection {
    fn from(selection: ChatConfigSelection) -> Self {
        Self {
            id: selection.id,
            value: selection.value,
            category: selection.category.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ChatDirectBackend {
    Builtin { provider: String },
    Custom { name: String },
}

impl TryFrom<ChatDirectBackend> for config::DirectBackend {
    type Error = Failure;

    fn try_from(backend: ChatDirectBackend) -> Result<Self, Failure> {
        match backend {
            ChatDirectBackend::Builtin { provider } => {
                let provider = config::HttpProvider::named(&provider).ok_or_else(|| {
                    Failure::Invalid(format!(
                        "{provider:?} is not a built-in direct HTTP provider."
                    ))
                })?;
                Ok(Self::Builtin { provider })
            }
            ChatDirectBackend::Custom { name } => Ok(Self::Custom {
                name: name.parse().map_err(Failure::Invalid)?,
            }),
        }
    }
}

impl From<config::DirectBackend> for ChatDirectBackend {
    fn from(backend: config::DirectBackend) -> Self {
        match backend {
            config::DirectBackend::Builtin { provider } => Self::Builtin {
                provider: provider.as_str().to_owned(),
            },
            config::DirectBackend::Custom { name } => Self::Custom {
                name: name.as_str().to_owned(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "engine", rename_all = "camelCase")]
pub enum ChatTarget {
    Direct {
        backend: ChatDirectBackend,
        model: String,
        #[serde(default)]
        effort: Option<String>,
    },
    Acp {
        agent: String,
        #[serde(default)]
        config: Vec<ChatConfigSelection>,
    },
    LegacyClaudeAgent {
        model: String,
        #[serde(default)]
        effort: Option<String>,
    },
}

impl TryFrom<ChatTarget> for client::Target {
    type Error = Failure;

    fn try_from(target: ChatTarget) -> Result<Self, Failure> {
        match target {
            ChatTarget::Direct {
                backend,
                model,
                effort,
            } => Ok(Self::Direct {
                backend: backend.try_into()?,
                model: model.parse().map_err(Failure::Invalid)?,
                effort,
            }),
            ChatTarget::Acp { agent, config } => Ok(Self::Acp {
                agent: agent.parse().map_err(Failure::Invalid)?,
                config: config.into_iter().map(Into::into).collect(),
            }),
            ChatTarget::LegacyClaudeAgent { model, effort } => Ok(Self::LegacyClaudeAgent {
                model: model.parse().map_err(Failure::Invalid)?,
                effort,
            }),
        }
    }
}

impl From<client::Target> for ChatTarget {
    fn from(target: client::Target) -> Self {
        match target {
            client::Target::Direct {
                backend,
                model,
                effort,
            } => Self::Direct {
                backend: backend.into(),
                model: model.to_string(),
                effort,
            },
            client::Target::Acp { agent, config } => Self::Acp {
                agent: agent.to_string(),
                config: config.into_iter().map(Into::into).collect(),
            },
            client::Target::LegacyClaudeAgent { model, effort } => Self::LegacyClaudeAgent {
                model: model.to_string(),
                effort,
            },
        }
    }
}

/// What a chat's turn is doing now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ChatActivity {
    /// No turn runs.
    Idle,
    /// A turn runs.
    Running,
    /// A turn runs and waits on a person: an answer to a permission request or to a blocking
    /// agent question, which the library reports alike as `waiting_permission`.
    WaitingPermission,
}

impl ChatActivity {
    /// From the library's live flags; a permission or a question waits only while its turn runs.
    fn new(running: bool, waiting_permission: bool) -> Self {
        match (running, waiting_permission) {
            (false, _) => Self::Idle,
            (true, false) => Self::Running,
            (true, true) => Self::WaitingPermission,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ChatSessionView {
    Conversation,
    Graph,
}

/// Where a session stands among the others: listed, pinned first in its project, or archived
/// out of the Pane's list, read-only until it is unarchived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ChatShelf {
    Listed,
    Pinned,
    Archived,
}

impl From<client::Shelf> for ChatShelf {
    fn from(shelf: client::Shelf) -> Self {
        match shelf {
            client::Shelf::Listed => Self::Listed,
            client::Shelf::Pinned => Self::Pinned,
            client::Shelf::Archived => Self::Archived,
        }
    }
}

impl From<ChatShelf> for client::Shelf {
    fn from(shelf: ChatShelf) -> Self {
        match shelf {
            ChatShelf::Listed => Self::Listed,
            ChatShelf::Pinned => Self::Pinned,
            ChatShelf::Archived => Self::Archived,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatSession {
    pub id: SessionKey,
    /// The name it is shown by: a person's, else the title its agent or first message gave it.
    pub title: String,
    /// The name a person gave it, if any.
    pub name: Option<String>,
    pub shelf: ChatShelf,
    pub worktree: PathKey,
    pub project: String,
    pub branch: String,
    pub branch_key: BranchKey,
    pub view: ChatSessionView,
    pub unavailable: Option<String>,
    pub target: Option<ChatTarget>,
    pub created_at: String,
    pub updated_at: String,
    pub activity: ChatActivity,
    pub legacy_migration_notice: bool,
    pub outcome: Option<ChatOutcome>,
    pub unseen: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp: Option<mcp::ChatSessionMcp>,
    /// The session this one is a side chat of (J-CHAT-SIDE).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub side_of: Option<SessionKey>,
}

impl From<client::Session> for ChatSession {
    fn from(session: client::Session) -> Self {
        let label = session.label;
        let branch_key = branch_key(&session.branch);
        let outcome = session.outcome.map(Into::into);
        let unseen = session.unseen;
        // A retired target stays readable; its session says how to go on.
        let legacy_migration_notice = matches!(
            session.target,
            Some(client::Target::LegacyClaudeAgent { .. })
        );
        Self {
            id: session_key(&session.id),
            title: session.title,
            name: session.name,
            shelf: session.shelf.into(),
            worktree: PathKey::new(&session.worktree),
            project: label.project,
            branch: label.branch,
            branch_key,
            view: match session.view {
                client::SessionView::Conversation => ChatSessionView::Conversation,
                client::SessionView::Graph => ChatSessionView::Graph,
            },
            unavailable: session.unavailable,
            target: session.target.map(Into::into),
            created_at: session.created_at,
            updated_at: session.updated_at,
            activity: ChatActivity::new(session.running, session.waiting_permission),
            legacy_migration_notice,
            outcome,
            unseen,
            mcp: session.mcp.map(Into::into),
            side_of: session.side_of.as_ref().map(session_key),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ChatOutcome {
    Running,
    Completed,
    Failed,
    Stopped,
    Interrupted,
}

impl From<client::Outcome> for ChatOutcome {
    fn from(outcome: client::Outcome) -> Self {
        match outcome {
            client::Outcome::Running => Self::Running,
            client::Outcome::Completed => Self::Completed,
            client::Outcome::Failed => Self::Failed,
            client::Outcome::Stopped => Self::Stopped,
            client::Outcome::Interrupted => Self::Interrupted,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ChatRunState {
    Preparing,
    Running,
    Waiting,
    WaitingHuman,
    Cancelling,
    Green,
    Red,
    Incomplete,
    Yellow,
    Error,
    Cancelled,
}

impl From<runs::State> for ChatRunState {
    fn from(state: runs::State) -> Self {
        match state {
            runs::State::Preparing => Self::Preparing,
            runs::State::Running => Self::Running,
            runs::State::Waiting => Self::Waiting,
            runs::State::WaitingHuman => Self::WaitingHuman,
            runs::State::Cancelling => Self::Cancelling,
            runs::State::Green => Self::Green,
            runs::State::Red => Self::Red,
            runs::State::Incomplete => Self::Incomplete,
            runs::State::Yellow => Self::Yellow,
            runs::State::Error => Self::Error,
            runs::State::Cancelled => Self::Cancelled,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatRun {
    pub id: RunKey,
    pub state: Option<ChatRunState>,
    pub failed: Vec<String>,
    pub waiting: Vec<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ChatToolKind {
    Read,
    Edit,
    Command,
    /// A tool of the Artifactize plugin: it starts, reads or cancels a Run.
    Verify,
    /// The agent asks to change its session mode, such as leaving plan mode (ACP `switch_mode`).
    SwitchMode,
    Other,
}

impl From<client::ToolKind> for ChatToolKind {
    fn from(kind: client::ToolKind) -> Self {
        match kind {
            client::ToolKind::Read => Self::Read,
            client::ToolKind::Edit => Self::Edit,
            client::ToolKind::Command => Self::Command,
            client::ToolKind::SwitchMode => Self::SwitchMode,
            client::ToolKind::Other => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ChatToolStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl From<client::ToolStatus> for ChatToolStatus {
    fn from(status: client::ToolStatus) -> Self {
        match status {
            client::ToolStatus::Pending => Self::Pending,
            client::ToolStatus::Running => Self::Running,
            client::ToolStatus::Completed => Self::Completed,
            client::ToolStatus::Failed => Self::Failed,
            client::ToolStatus::Cancelled => Self::Cancelled,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatToolLocation {
    pub path: String,
    pub line: Option<u32>,
}

impl From<client::ToolLocation> for ChatToolLocation {
    fn from(location: client::ToolLocation) -> Self {
        Self {
            path: location.path,
            line: location.line,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatToolDiff {
    pub path: String,
    pub old_text: Option<String>,
    pub new_text: String,
    pub truncated: bool,
}

impl From<client::ToolDiff> for ChatToolDiff {
    fn from(diff: client::ToolDiff) -> Self {
        Self {
            path: diff.path,
            old_text: diff.old_text,
            new_text: diff.new_text,
            truncated: diff.truncated,
        }
    }
}

/// One item of what an agent reported about a tool call, in its order, as the conversation shows
/// it. An image carries its data only for a raster type the window shows inline.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ChatToolContent {
    Text {
        text: String,
        truncated: bool,
    },
    Image {
        mime_type: String,
        data: Option<String>,
    },
    Audio {
        mime_type: String,
    },
    Resource {
        uri: String,
        mime_type: Option<String>,
        text: Option<String>,
        truncated: bool,
    },
    Link {
        uri: String,
        label: Option<String>,
    },
    Diff {
        diff: ChatToolDiff,
    },
    /// A command's output so far; `truncated` when earlier output was left out.
    Terminal {
        output: String,
        truncated: bool,
    },
    /// A file, folder, Artifact or Run the person named with `@` (J-CHAT-MENTION).
    Mention {
        mention: mention::ChatMention,
    },
    /// The summary of session `session`'s conversation a side chat's first message carried
    /// (J-CHAT-SIDE).
    Summary {
        session: SessionKey,
    },
}

/// Images the conversation shows inline; any other type is named, never rendered.
const INLINE_IMAGES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

impl From<client::ContentBlock> for ChatToolContent {
    fn from(content: client::ContentBlock) -> Self {
        match content {
            client::ContentBlock::Text { text, truncated } => Self::Text { text, truncated },
            client::ContentBlock::Image {
                mime_type, data, ..
            } => Self::Image {
                data: data.filter(|_| INLINE_IMAGES.contains(&mime_type.as_str())),
                mime_type,
            },
            client::ContentBlock::Audio { mime_type, .. } => Self::Audio { mime_type },
            client::ContentBlock::ResourceLink(link) => Self::Link {
                uri: link.uri,
                label: link.label,
            },
            client::ContentBlock::Resource {
                uri,
                mime_type,
                text,
                truncated,
                ..
            } => Self::Resource {
                uri,
                mime_type,
                text,
                truncated,
            },
        }
    }
}

/// Something the person attaches to a message, as the composer read it.
#[derive(Debug, Clone, Deserialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ChatAttachment {
    /// An image, its bytes base64.
    Image { mime_type: String, data: String },
    /// A text file, by its name, with its text.
    File {
        name: String,
        mime_type: Option<String>,
        text: String,
    },
    /// A link, sent as it was written and never opened by the app.
    Link { uri: String },
    /// A file, folder, Artifact or Run of the session's checkout, named with `@`; read in the
    /// checkout when the message is sent (J-CHAT-MENTION).
    Mention { mention: mention::ChatMention },
}

/// What the composer read goes as it is; a mention is read in the session's checkout first.
impl TryFrom<ChatAttachment> for client::ContentBlock {
    type Error = mention::ChatMention;

    fn try_from(attachment: ChatAttachment) -> Result<Self, Self::Error> {
        Ok(match attachment {
            ChatAttachment::Image { mime_type, data } => Self::Image {
                mime_type,
                data: Some(data),
                uri: None,
            },
            // The file is known by its name alone: the window never learns where it lies.
            ChatAttachment::File {
                name,
                mime_type,
                text,
            } => Self::Resource {
                uri: name,
                mime_type,
                text: Some(text),
                blob: None,
                truncated: false,
            },
            ChatAttachment::Link { uri } => Self::ResourceLink(client::Link { uri, label: None }),
            ChatAttachment::Mention { mention } => return Err(mention),
        })
    }
}

impl From<client::ToolContent> for ChatToolContent {
    fn from(item: client::ToolContent) -> Self {
        match item {
            client::ToolContent::Content { content } => content.into(),
            client::ToolContent::Diff(diff) => Self::Diff { diff: diff.into() },
            client::ToolContent::Terminal {
                output, truncated, ..
            } => Self::Terminal { output, truncated },
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ChatPlanStepStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
}

impl From<client::PlanStepStatus> for ChatPlanStepStatus {
    fn from(status: client::PlanStepStatus) -> Self {
        match status {
            client::PlanStepStatus::Pending => Self::Pending,
            client::PlanStepStatus::InProgress => Self::InProgress,
            client::PlanStepStatus::Completed => Self::Completed,
            client::PlanStepStatus::Failed => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatPlanStep {
    pub content: String,
    pub status: ChatPlanStepStatus,
    pub priority: Option<String>,
}

impl From<client::PlanStep> for ChatPlanStep {
    fn from(step: client::PlanStep) -> Self {
        Self {
            content: step.content,
            status: step.status.into(),
            priority: step.priority,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ChatPermissionOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

impl From<client::PermissionOptionKind> for ChatPermissionOptionKind {
    fn from(kind: client::PermissionOptionKind) -> Self {
        match kind {
            client::PermissionOptionKind::AllowOnce => Self::AllowOnce,
            client::PermissionOptionKind::AllowAlways => Self::AllowAlways,
            client::PermissionOptionKind::RejectOnce => Self::RejectOnce,
            client::PermissionOptionKind::RejectAlways => Self::RejectAlways,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatPermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: ChatPermissionOptionKind,
    pub persists_in_agent_settings: bool,
}

impl From<client::PermissionOption> for ChatPermissionOption {
    fn from(option: client::PermissionOption) -> Self {
        Self {
            option_id: option.option_id,
            name: option.name,
            kind: option.kind.into(),
            persists_in_agent_settings: option.persists_in_agent_settings,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ChatPermissionStatus {
    Pending,
    Selected,
    Delivering,
    Delivered,
    Cancelled,
    Expired,
}

impl From<client::PermissionStatus> for ChatPermissionStatus {
    fn from(status: client::PermissionStatus) -> Self {
        match status {
            client::PermissionStatus::Pending => Self::Pending,
            client::PermissionStatus::Selected => Self::Selected,
            client::PermissionStatus::Delivering => Self::Delivering,
            client::PermissionStatus::Delivered => Self::Delivered,
            client::PermissionStatus::Cancelled => Self::Cancelled,
            client::PermissionStatus::Expired => Self::Expired,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatQuestionField {
    pub header: String,
    pub question: String,
    pub options: Vec<ChatQuestionOption>,
    pub multiple: bool,
    pub allows_text: bool,
    pub secret: bool,
}

impl From<client::QuestionField> for ChatQuestionField {
    fn from(field: client::QuestionField) -> Self {
        Self {
            header: field.header,
            question: field.question,
            options: field
                .options
                .into_iter()
                .map(|option| ChatQuestionOption {
                    label: option.label,
                    description: option.description,
                })
                .collect(),
            multiple: field.multiple,
            allows_text: field.allows_text,
            secret: field.secret,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
pub struct ChatQuestionOption {
    pub label: String,
    pub description: String,
}

#[derive(Debug, Clone, Copy, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ChatQuestionStatus {
    Pending,
    Answered,
    Cancelled,
}

impl From<client::QuestionStatus> for ChatQuestionStatus {
    fn from(status: client::QuestionStatus) -> Self {
        match status {
            client::QuestionStatus::Pending => Self::Pending,
            client::QuestionStatus::Answered => Self::Answered,
            client::QuestionStatus::Cancelled => Self::Cancelled,
        }
    }
}

#[derive(Deserialize, Type)]
pub struct ChatQuestionAnswer {
    pub choices: Vec<u32>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ChatBlock {
    Text {
        text: String,
    },
    Thought {
        text: String,
    },
    Tool {
        call_id: Option<String>,
        name: String,
        title: Option<String>,
        arguments: String,
        output: Option<String>,
        failed: Option<bool>,
        tool_kind: ChatToolKind,
        status: ChatToolStatus,
        summary: String,
        exit_code: Option<i32>,
        omitted_lines: u32,
        output_truncated: bool,
        locations: Vec<ChatToolLocation>,
        /// What the agent reported, in its order (ACP agents).
        content: Vec<ChatToolContent>,
    },
    Plan {
        steps: Vec<ChatPlanStep>,
    },
    Question {
        question_id: String,
        fields: Vec<ChatQuestionField>,
        status: ChatQuestionStatus,
    },
    Permission {
        permission_id: String,
        title: String,
        tool_kind: ChatToolKind,
        summary: String,
        detail: Option<String>,
        options: Vec<ChatPermissionOption>,
        status: ChatPermissionStatus,
        selected_option_id: Option<String>,
        /// The tool call the request is about, and what it shows of it.
        call_id: Option<String>,
        content: Vec<ChatToolContent>,
    },
    Notice {
        text: String,
    },
    /// A Task the agent started, how it stands and its links (CC-TYPED).
    Task {
        task: ChatTask,
    },
    /// A message's image, audio, resource or link, in its place among the message's text.
    Content {
        content: ChatToolContent,
    },
    Handoff {
        from: String,
        to: String,
        summary: String,
    },
    /// A Run a tool of the conversation refers to (DS-RUN-REFERENCE).
    Run {
        card: ChatRun,
    },
}

/// A Task the agent started (CC-TYPED); one that refers to a Run shows as its Run reference
/// (DS-RUN-REFERENCE), and any other as a quiet line.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatTask {
    pub id: String,
    pub tool: String,
    pub status: ChatTaskStatus,
    pub message: Option<String>,
    pub result: Option<String>,
    pub links: Vec<ChatLink>,
    /// The Runs its links name, in order.
    pub runs: Vec<RunKey>,
}

#[derive(Debug, Clone, Copy, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ChatTaskStatus {
    Working,
    InputRequired,
    Completed,
    Failed,
    Cancelled,
}

impl From<client::TaskStatus> for ChatTaskStatus {
    fn from(status: client::TaskStatus) -> Self {
        match status {
            client::TaskStatus::Working => Self::Working,
            client::TaskStatus::InputRequired => Self::InputRequired,
            client::TaskStatus::Completed => Self::Completed,
            client::TaskStatus::Failed => Self::Failed,
            client::TaskStatus::Cancelled => Self::Cancelled,
        }
    }
}

/// A link as the agent's server gave it, not interpreted.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatLink {
    pub uri: String,
    pub label: Option<String>,
}

impl From<client::Task> for ChatTask {
    fn from(task: client::Task) -> Self {
        let runs = task
            .links
            .iter()
            .filter_map(|link| run_link::linked(&link.uri))
            .fold(Vec::new(), |mut runs, run| {
                if !runs.contains(&run) {
                    runs.push(run);
                }
                runs
            })
            .into_iter()
            .map(RunKey::from)
            .collect();
        Self {
            id: task.id,
            tool: task.tool,
            status: task.status.into(),
            message: task.message,
            result: task.result,
            links: task
                .links
                .into_iter()
                .map(|link| ChatLink {
                    uri: link.uri,
                    label: link.label,
                })
                .collect(),
            runs,
        }
    }
}

impl From<client::Block> for ChatBlock {
    fn from(block: client::Block) -> Self {
        match block {
            client::Block::Text { text } => Self::Text { text },
            client::Block::Thought { text } => Self::Thought { text },
            client::Block::Tool {
                call_id,
                name,
                plugin_name,
                tool_name,
                title,
                arguments,
                result,
                tool_kind,
                status,
                summary,
                locations,
                content,
            } => {
                let (output, failed, exit_code, omitted_lines, output_truncated) = result
                    .map(|result| {
                        (
                            Some(result.output),
                            result.failed,
                            result.exit_code,
                            u32::try_from(result.omitted_lines).unwrap_or(u32::MAX),
                            result.output_truncated,
                        )
                    })
                    .unwrap_or_default();
                let (name, tool_kind, summary) =
                    match verify_tool(plugin_name.as_deref(), tool_name.as_deref()) {
                        Some(verify) => (
                            verify.to_owned(),
                            ChatToolKind::Verify,
                            run_link::requested_run(&arguments)
                                .map_or_else(String::new, |run| run.to_string()),
                        ),
                        None => (name, tool_kind.into(), summary),
                    };
                Self::Tool {
                    call_id,
                    name,
                    title,
                    arguments,
                    output,
                    failed,
                    tool_kind,
                    status: status.into(),
                    summary,
                    exit_code,
                    omitted_lines,
                    output_truncated,
                    locations: locations.into_iter().map(Into::into).collect(),
                    content: content.into_iter().map(Into::into).collect(),
                }
            }
            client::Block::Plan { steps } => Self::Plan {
                steps: steps.into_iter().map(Into::into).collect(),
            },
            client::Block::Question {
                question_id,
                fields,
                status,
                ..
            } => Self::Question {
                question_id,
                fields: fields.into_iter().map(Into::into).collect(),
                status: status.into(),
            },
            client::Block::Permission {
                permission_id,
                title,
                tool_kind,
                summary,
                detail,
                options,
                status,
                selected_option_id,
                call_id,
                content,
            } => Self::Permission {
                permission_id,
                title,
                tool_kind: tool_kind.into(),
                summary,
                detail,
                options: options.into_iter().map(Into::into).collect(),
                status: status.into(),
                selected_option_id,
                call_id,
                content: content.into_iter().map(Into::into).collect(),
            },
            client::Block::Notice { text } => Self::Notice { text },
            client::Block::Content { content } => Self::Content {
                content: content.into(),
            },
            client::Block::Task { task } => Self::Task { task: task.into() },
            client::Block::Links { links } => Self::Notice {
                text: links
                    .into_iter()
                    .map(|link| link.uri)
                    .collect::<Vec<_>>()
                    .join("\n"),
            },
            client::Block::Handoff { from, to, summary } => Self::Handoff { from, to, summary },
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ChatTurnState {
    Running,
    WaitingPermission,
    Completed,
    Stopped,
    Interrupted,
    Failed { message: String },
}

impl From<client::TurnState> for ChatTurnState {
    fn from(state: client::TurnState) -> Self {
        match state {
            client::TurnState::Running => Self::Running,
            client::TurnState::WaitingPermission => Self::WaitingPermission,
            client::TurnState::Completed => Self::Completed,
            client::TurnState::Stopped => Self::Stopped,
            client::TurnState::Interrupted => Self::Interrupted,
            client::TurnState::Failed { message } => Self::Failed { message },
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatTurn {
    pub user: String,
    /// What the person attached to the message, in order.
    pub attachments: Vec<ChatToolContent>,
    pub blocks: Vec<ChatBlock>,
    pub state: ChatTurnState,
    /// What the agent reported it changed in the turn, when it changed a file (J-CHAT-CHANGES).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changes: Option<changes::ChatChangeSummary>,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatView {
    pub session: ChatSession,
    pub activity: ChatActivity,
    pub turns: Vec<ChatTurn>,
    pub live_config_options: Vec<ChatConfigOption>,
    /// The commands and context usage the session's agent reported.
    pub agent: ChatAgentState,
    /// The engine or agent the conversation last ran on, when the session's target is another:
    /// the next message continues there with a Handoff.
    pub handoff_from: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ChatTrustScope {
    GitRepo { common_dir: PathKey },
    Directory { canonical_path: PathKey },
}

impl From<client::settings::TrustScope> for ChatTrustScope {
    fn from(scope: client::settings::TrustScope) -> Self {
        match scope {
            client::settings::TrustScope::GitRepo { common_dir } => Self::GitRepo {
                common_dir: PathKey::new(&common_dir),
            },
            client::settings::TrustScope::Directory { canonical_path } => Self::Directory {
                canonical_path: PathKey::new(&canonical_path),
            },
        }
    }
}

impl From<ChatTrustScope> for client::settings::TrustScope {
    fn from(scope: ChatTrustScope) -> Self {
        match scope {
            ChatTrustScope::GitRepo { common_dir } => Self::GitRepo {
                common_dir: common_dir.to_path(),
            },
            ChatTrustScope::Directory { canonical_path } => Self::Directory {
                canonical_path: canonical_path.to_path(),
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatLauncherFingerprint {
    pub resolved_executable: PathKey,
    pub executable_sha256: String,
    pub args_hash: String,
}

impl From<ChatLauncherFingerprint> for client::settings::LauncherFingerprint {
    fn from(fp: ChatLauncherFingerprint) -> Self {
        Self {
            resolved_executable: fp.resolved_executable.to_path(),
            executable_sha256: fp.executable_sha256,
            args_hash: fp.args_hash,
        }
    }
}

impl From<client::settings::LauncherFingerprint> for ChatLauncherFingerprint {
    fn from(fp: client::settings::LauncherFingerprint) -> Self {
        Self {
            resolved_executable: PathKey::new(&fp.resolved_executable),
            executable_sha256: fp.executable_sha256,
            args_hash: fp.args_hash,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatTrustRequirement {
    pub agent_id: String,
    pub agent_name: String,
    pub scope: ChatTrustScope,
    pub scope_label: String,
    pub fingerprint: ChatLauncherFingerprint,
    pub disclosure: String,
    pub reason: String,
    pub covers_all_worktrees: bool,
}

impl From<client::settings::TrustRequirement> for ChatTrustRequirement {
    fn from(req: client::settings::TrustRequirement) -> Self {
        let covers_all_worktrees =
            matches!(req.scope, client::settings::TrustScope::GitRepo { .. });
        let scope_label = scope_label(&req.scope);
        Self {
            agent_id: req.agent_id.to_string(),
            agent_name: req.agent_name,
            scope: req.scope.into(),
            scope_label,
            fingerprint: req.fingerprint.into(),
            disclosure: req.disclosure,
            reason: req.reason,
            covers_all_worktrees,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatTrustRecord {
    pub agent_id: String,
    pub scope: ChatTrustScope,
    pub scope_label: String,
    pub fingerprint: ChatLauncherFingerprint,
    pub trusted_at: String,
}

impl From<client::settings::TrustRecord> for ChatTrustRecord {
    fn from(record: client::settings::TrustRecord) -> Self {
        let scope_label = scope_label(&record.scope);
        Self {
            agent_id: record.agent_id.to_string(),
            scope: record.scope.into(),
            scope_label,
            fingerprint: record.fingerprint.into(),
            trusted_at: record.granted_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ChatSendResult {
    Accepted,
    TrustRequired {
        requirement: Box<ChatTrustRequirement>,
    },
}

/// A live branch and the checkout a new Chat on it can use.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatBranch {
    pub key: BranchKey,
    pub project: String,
    pub name: String,
    pub workspace: PathKey,
}

/// The Run tool a call names, by the plugin and tool Chat recorded for it: one of the default
/// plugin's Verify tools. A call without a recorded plugin is no plugin's tool.
fn verify_tool(plugin: Option<&str>, tool: Option<&str>) -> Option<&'static str> {
    if plugin != Some(plugin::NAME) {
        return None;
    }
    ["verify", "run_show", "run_cancel"]
        .into_iter()
        .find(|known| Some(*known) == tool)
}

/// How a trust scope reads in the trust prompt and in Settings.
fn scope_label(scope: &client::settings::TrustScope) -> String {
    use artifactize_tools::files::path_text;
    match scope {
        client::settings::TrustScope::GitRepo { common_dir } => {
            format!("Git repository ({})", path_text(common_dir))
        }
        client::settings::TrustScope::Directory { canonical_path } => path_text(canonical_path),
    }
}

/// Live branches known through Runs, launch, or saved Chat sessions; ignores Verify search.
#[tauri::command]
#[specta::specta]
pub async fn chat_branches(app: tauri::State<'_, App>) -> Result<Vec<ChatBranch>, Failure> {
    let Reply::Projects(listing) = app
        .chat
        .call(Request::Projects {
            launch: app.launch.repo.clone(),
        })
        .await
        .map_err(Failure::Read)?
    else {
        return Err(Failure::Read(service::unexpected()));
    };
    app.chat_worktrees.watch(&listing.sessions);
    let mut branches: Vec<_> = listing
        .branches
        .into_iter()
        .map(|branch| ChatBranch {
            key: branch_key(&branch.place),
            project: branch.project,
            name: branch.name,
            workspace: PathKey::new(&branch.workspace),
        })
        .collect();
    // Chat knows the launch and its sessions' checkouts; the branches with Runs are Verify's.
    for branch in app.browse.live() {
        let key = BranchKey::new(&branch.place);
        if !branches.iter().any(|listed| listed.key == key) {
            branches.push(ChatBranch {
                key,
                project: branch.project,
                name: branch.name,
                workspace: PathKey::new(&branch.workspace),
            });
        }
    }
    Ok(branches)
}

/// Read the starting target for a new session. `null` means no agent or provider is ready and
/// the worktree has no previous usable session.
#[tauri::command]
#[specta::specta]
pub async fn chat_default_target(
    app: tauri::State<'_, App>,
    worktree: PathKey,
    branch: Option<BranchKey>,
) -> Result<Option<ChatTarget>, Failure> {
    match app
        .chat
        .call(Request::DefaultTarget {
            workspace: worktree.to_path(),
            branch: branch.as_ref().map(chat_place),
        })
        .await
        .map_err(Failure::Read)?
    {
        Reply::DefaultTarget(target) => Ok(target.map(Into::into)),
        _ => Err(Failure::Read(service::unexpected())),
    }
}

/// Create an empty Chat session. Without an explicit selection, the daemon uses its cached default.
#[tauri::command]
#[specta::specta]
pub async fn chat_create(
    app: tauri::State<'_, App>,
    worktree: PathKey,
    branch: Option<BranchKey>,
    selection: Option<ChatTarget>,
) -> Result<ChatSession, Failure> {
    let workspace = worktree.to_path();
    let branch = branch.as_ref().map(chat_place);
    let request = match selection {
        Some(selection) => Request::Create {
            workspace,
            branch,
            target: Some(selection.try_into()?),
        },
        None => Request::CreateDefault { workspace, branch },
    };
    session_reply(&app, request, Failure::Action).await
}

/// Move a saved Chat to one of the live choices without adding a message.
#[tauri::command]
#[specta::specta]
pub async fn chat_set_worktree(
    app: tauri::State<'_, App>,
    id: SessionKey,
    worktree: String,
) -> Result<ChatSession, Failure> {
    let path = artifactize_tools::files::path_from_text(&worktree)
        .ok()
        .filter(|path| path.is_absolute())
        .ok_or_else(|| Failure::Invalid(format!("{worktree:?} is not a checkout to move to.")))?;
    let request = Request::Move {
        id: session_id(id),
        workspace: path,
    };
    session_reply(&app, request, Failure::Action).await
}

/// Name a session; `null` or a blank name gives it back the title its agent or first message
/// gave it.
#[tauri::command]
#[specta::specta]
pub async fn chat_rename(
    app: tauri::State<'_, App>,
    id: SessionKey,
    name: Option<String>,
) -> Result<ChatSession, Failure> {
    let request = Request::Rename {
        id: session_id(id),
        name,
    };
    session_reply(&app, request, Failure::Action).await
}

/// Pin, unpin, archive or unarchive a session. Archiving closes its agent's session; the
/// library refuses it while a turn runs.
#[tauri::command]
#[specta::specta]
pub async fn chat_shelve(
    app: tauri::State<'_, App>,
    id: SessionKey,
    shelf: ChatShelf,
) -> Result<ChatSession, Failure> {
    let request = Request::Shelve {
        id: session_id(id),
        shelf: shelf.into(),
    };
    session_reply(&app, request, Failure::Action).await
}

/// Remove a session and its conversation from Artifactize for good. The agent's own record of
/// its session stays: ACP has no way to delete it. `false` when it was already gone.
#[tauri::command]
#[specta::specta]
pub async fn chat_remove(app: tauri::State<'_, App>, id: SessionKey) -> Result<bool, Failure> {
    flag(&app, Request::Remove { id: session_id(id) }).await
}

/// Save the selected Chat target (ACP agent + config, or direct HTTP model + effort) for the
/// next turn without sending a message.
#[tauri::command]
#[specta::specta]
pub async fn chat_set_target(
    app: tauri::State<'_, App>,
    id: SessionKey,
    selection: ChatTarget,
) -> Result<ChatSession, Failure> {
    let request = Request::Choose {
        id: session_id(id),
        target: selection.try_into()?,
    };
    session_reply(&app, request, Failure::Action).await
}

/// List saved sessions newest first, each project's pinned ones first. `null` applies no
/// worktree or query filter; archived sessions are listed only for `is:archived`.
#[tauri::command]
#[specta::specta]
pub async fn chat_list(
    app: tauri::State<'_, App>,
    worktree: Option<PathKey>,
    query: Option<String>,
) -> Result<Vec<ChatSession>, Failure> {
    let whole = worktree.is_none() && query.is_none();
    let Reply::Sessions(sessions) = app
        .chat
        .call(Request::Sessions {
            worktree: worktree.map(|key| key.to_path()),
            query,
            with_archived: false,
        })
        .await
        .map_err(Failure::Read)?
    else {
        return Err(Failure::Read(service::unexpected()));
    };
    app.chat_worktrees.watch(&sessions);
    app.chat.observe(&sessions, whole);
    Ok(sessions.into_iter().map(Into::into).collect())
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatAgentSession {
    pub id: String,
    pub agent: String,
    pub agent_name: String,
    pub title: String,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatAgentSessions {
    pub sessions: Vec<ChatAgentSession>,
    pub trust_required: Vec<ChatTrustRequirement>,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(tag = "kind", content = "data", rename_all = "camelCase")]
pub enum OpenAgentChat {
    Opened(String),
    TrustRequired(Box<ChatTrustRequirement>),
}

/// List agent-owned sessions for one folder, subject to Workspace Trust.
#[tauri::command]
#[specta::specta]
pub async fn chat_agent_sessions(
    app: tauri::State<'_, App>,
    workspace: PathKey,
) -> Result<ChatAgentSessions, Failure> {
    let Reply::AgentSessions(listed) = app
        .chat
        .call(Request::AgentSessions {
            workspace: workspace.to_path(),
        })
        .await
        .map_err(Failure::Read)?
    else {
        return Err(Failure::Read(service::unexpected()));
    };
    Ok(ChatAgentSessions {
        sessions: listed
            .sessions
            .into_iter()
            .map(|session| ChatAgentSession {
                id: session.id.to_string(),
                agent: session.agent.to_string(),
                agent_name: session.agent_name,
                title: session.title,
                updated_at: session.updated_at,
            })
            .collect(),
        trust_required: listed.trust_required.into_iter().map(Into::into).collect(),
    })
}

/// Open and save one agent-owned session before the common conversation view attaches.
#[tauri::command]
#[specta::specta]
pub async fn chat_open_agent_session(
    app: tauri::State<'_, App>,
    workspace: PathKey,
    agent: String,
    id: SessionKey,
) -> Result<OpenAgentChat, Failure> {
    let reply = app
        .chat
        .call(Request::OpenAgentSession {
            workspace: workspace.to_path(),
            agent: agent.parse().map_err(Failure::Invalid)?,
            id: session_id(id),
        })
        .await
        .map_err(Failure::Action)?;
    match reply {
        Reply::Session(session) => {
            app.chat_worktrees
                .watch(std::slice::from_ref(session.as_ref()));
            Ok(OpenAgentChat::Opened(session.id.to_string()))
        }
        Reply::TrustRequired(requirement) => Ok(OpenAgentChat::TrustRequired(Box::new(
            (*requirement).into(),
        ))),
        _ => Err(Failure::Action(service::unexpected())),
    }
}

/// Navigate to the newest usable Chat of a branch, or its newest saved Chat if none can work.
#[tauri::command]
#[specta::specta]
pub async fn chat_latest_for_branch(
    app: tauri::State<'_, App>,
    branch: BranchKey,
) -> Result<Option<ChatSession>, Failure> {
    latest(
        &app,
        Request::Latest {
            branch: chat_place(&branch),
        },
    )
    .await
}

/// The newest session a `Latest` or `UnavailableCheckout` request finds.
pub(crate) async fn latest(app: &App, request: Request) -> Result<Option<ChatSession>, Failure> {
    match app.chat.call(request).await.map_err(Failure::Read)? {
        Reply::Latest(session) => Ok(session.map(|session| (*session).into())),
        _ => Err(Failure::Read(service::unexpected())),
    }
}

/// Keep the chosen view for this session without sending a message or reordering Chat.
#[tauri::command]
#[specta::specta]
pub async fn chat_set_view(
    app: tauri::State<'_, App>,
    id: SessionKey,
    view: ChatSessionView,
) -> Result<ChatSession, Failure> {
    let view = match view {
        ChatSessionView::Conversation => client::SessionView::Conversation,
        ChatSessionView::Graph => client::SessionView::Graph,
    };
    let request = Request::SetView {
        id: session_id(id),
        view,
    };
    session_reply(&app, request, Failure::Action).await
}

/// Acknowledge the latest settled outcome for this machine user.
#[tauri::command]
#[specta::specta]
pub async fn chat_mark_seen(app: tauri::State<'_, App>, id: SessionKey) -> Result<(), Failure> {
    let id = session_id(id);
    app.chat
        .call(Request::MarkSeen { id: id.clone() })
        .await
        .map_err(Failure::Action)?;
    app.chat.seen(&id);
    Ok(())
}

/// The session the person looks at: Chat shown with it open, or `null` while Chat is not
/// shown. It leaves the bar's Chat count, which is told again and returned (J-CHAT-ATTENTION).
#[tauri::command]
#[specta::specta]
pub fn chat_look(app: tauri::State<'_, App>, id: Option<SessionKey>) -> ChatAttention {
    app.chat.look(id.map(session_id))
}

/// Read a session, its conversation with its Run references, and live ACP configOptions,
/// then follow it while it is shown.
#[tauri::command]
#[specta::specta]
pub async fn chat_open(app: tauri::State<'_, App>, id: SessionKey) -> Result<ChatView, Failure> {
    let view = app.chat.open(session_id(id)).await.map_err(Failure::Read)?;
    Ok(chat_view(&app, view).await)
}

/// A session as the library read it, as this app shows it.
async fn chat_view(app: &App, view: client::View) -> ChatView {
    let client::View {
        session,
        turns,
        live_config_options,
        agent,
        handoff_from,
    } = view;
    app.chat_worktrees.watch(std::slice::from_ref(&session));
    let activity = ChatActivity::new(session.running, session.waiting_permission);
    let root = artifactize_tools::files::path_text(&session.worktree);
    ChatView {
        session: session.into(),
        activity,
        turns: conversation(app.chat.verify_state(), &root, turns).await,
        live_config_options: live_config_options.into_iter().map(Into::into).collect(),
        agent: agent.into(),
        handoff_from,
    }
}

/// The turns as this app shows them. A Run a block refers to becomes one Run reference where
/// the conversation first refers to it, read through the Verify library; later references to
/// the same Run add nothing, and a Task or links with no Run read as a quiet line.
async fn conversation(
    state: &std::path::Path,
    root: &str,
    turns: Vec<client::Turn>,
) -> Vec<ChatTurn> {
    let mut referred = std::collections::BTreeSet::new();
    let mut shown = Vec::with_capacity(turns.len());
    for turn in turns {
        let changed = changes::changes(&turn.blocks, root);
        let mut blocks = Vec::with_capacity(turn.blocks.len());
        for block in turn.blocks {
            let refers = run_link::runs(&block);
            let new: Vec<_> = refers
                .iter()
                .filter(|run| referred.insert((*run).clone()))
                .cloned()
                .collect();
            match block {
                client::Block::Links { links } => {
                    let others: Vec<_> = links
                        .into_iter()
                        .filter(|link| run_link::linked(&link.uri).is_none())
                        .collect();
                    if !others.is_empty() {
                        blocks.push(client::Block::Links { links: others }.into());
                    }
                }
                block => blocks.push(block.into()),
            }
            for run in new {
                blocks.push(ChatBlock::Run {
                    card: run_link::card(state, run).await,
                });
            }
        }
        shown.push(ChatTurn {
            user: turn.user,
            attachments: turn
                .attachments
                .into_iter()
                .map(|content| match mention::sent(&content) {
                    Some(mention) => ChatToolContent::Mention { mention },
                    None => side::summary(&content).unwrap_or_else(|| content.into()),
                })
                .collect(),
            blocks,
            state: turn.state.into(),
            changes: (!changed.is_empty()).then(|| changes::summary(&changed)),
        });
    }
    shown
}

/// Accept a user message and start its streaming turn, or return `TrustRequired` before
/// recording anything if the ACP agent has not been trusted for this workspace yet.
#[tauri::command]
#[specta::specta]
pub async fn chat_send(
    app: tauri::State<'_, App>,
    id: SessionKey,
    text: String,
    attachments: Vec<ChatAttachment>,
    selection: Option<ChatTarget>,
) -> Result<ChatSendResult, Failure> {
    let id = session_id(id);
    let attachments = mention::contents(&app, &id, attachments).await?;
    let request = Request::Send {
        id,
        text,
        target: selection.map(TryInto::try_into).transpose()?,
        attachments,
    };
    match app.chat.call(request).await.map_err(Failure::Action)? {
        Reply::Accepted => Ok(ChatSendResult::Accepted),
        Reply::TrustRequired(requirement) => Ok(ChatSendResult::TrustRequired {
            requirement: Box::new((*requirement).into()),
        }),
        _ => Err(Failure::Action(service::unexpected())),
    }
}

/// Prepare an unused ACP session in the background, only if Workspace Trust already allows it.
#[tauri::command]
#[specta::specta]
pub async fn chat_prespawn(app: tauri::State<'_, App>, id: SessionKey) -> Result<(), Failure> {
    match app
        .chat
        .call(Request::Prespawn { id: session_id(id) })
        .await
        .map_err(Failure::Action)?
    {
        Reply::Accepted => Ok(()),
        _ => Err(Failure::Action(service::unexpected())),
    }
}

/// Submit a user choice for a pending ACP permission request (`PENDING -> SELECTED`).
#[tauri::command]
#[specta::specta]
pub async fn chat_permission_respond(
    app: tauri::State<'_, App>,
    id: SessionKey,
    permission_id: String,
    option_id: String,
) -> Result<bool, Failure> {
    let request = Request::Permission {
        id: session_id(id),
        request: permission_id,
        choice: option_id,
    };
    flag(&app, request).await
}

/// Answer or dismiss an agent question in the active Chat turn.
#[tauri::command]
#[specta::specta]
pub async fn chat_question_respond(
    app: tauri::State<'_, App>,
    id: SessionKey,
    question_id: String,
    answers: Option<Vec<ChatQuestionAnswer>>,
) -> Result<bool, Failure> {
    flag(
        &app,
        Request::AnswerQuestion {
            id: session_id(id),
            request: question_id,
            answers: answers.map(|answers| {
                answers
                    .into_iter()
                    .map(|answer| client::QuestionAnswer {
                        choices: answer
                            .choices
                            .into_iter()
                            .map(|choice| choice as usize)
                            .collect(),
                        text: answer.text,
                    })
                    .collect()
            }),
        },
    )
    .await
}

/// Record explicit machine-local Workspace Trust for an ACP agent on the `scope` and launcher
/// `fingerprint` the trust prompt showed.
#[tauri::command]
#[specta::specta]
pub async fn chat_trust_grant(
    app: tauri::State<'_, App>,
    worktree: PathKey,
    agent: String,
    scope: ChatTrustScope,
    fingerprint: ChatLauncherFingerprint,
) -> Result<ChatTrustRecord, Failure> {
    let request = Request::TrustGrant {
        agent: agent.parse().map_err(Failure::Invalid)?,
        workspace: worktree.to_path(),
        scope: scope.into(),
        fingerprint: fingerprint.into(),
    };
    match app.chat.call(request).await.map_err(Failure::Action)? {
        Reply::Trusted(record) => Ok((*record).into()),
        _ => Err(Failure::Action(service::unexpected())),
    }
}

/// List all saved machine-local ACP Workspace Trust records.
#[tauri::command]
#[specta::specta]
pub async fn chat_trust_list(app: tauri::State<'_, App>) -> Result<Vec<ChatTrustRecord>, Failure> {
    match app
        .chat
        .call(Request::TrustList)
        .await
        .map_err(Failure::Read)?
    {
        Reply::TrustList(rows) => Ok(rows.into_iter().map(Into::into).collect()),
        _ => Err(Failure::Read(service::unexpected())),
    }
}

/// Revoke a saved Workspace Trust record and terminate any matching warm ACP children.
#[tauri::command]
#[specta::specta]
pub async fn chat_trust_revoke(
    app: tauri::State<'_, App>,
    agent: String,
    scope: ChatTrustScope,
) -> Result<bool, Failure> {
    let request = Request::TrustRevoke {
        agent: agent.parse().map_err(Failure::Invalid)?,
        scope: scope.into(),
    };
    flag(&app, request).await
}

/// Ask Chat to stop the turn, whichever client started it.
#[tauri::command]
#[specta::specta]
pub async fn chat_stop(app: tauri::State<'_, App>, id: SessionKey) -> Result<bool, Failure> {
    flag(&app, Request::Stop { id: session_id(id) }).await
}

/// A request Chat answers with a session.
async fn session_reply(
    app: &App,
    request: Request,
    failure: fn(String) -> Failure,
) -> Result<ChatSession, Failure> {
    match app.chat.call(request).await.map_err(failure)? {
        Reply::Session(session) => {
            app.chat_worktrees.watch(std::slice::from_ref(&session));
            // An archived session leaves the bar's count at once (J-CHAT-ATTENTION).
            app.chat.observe(std::slice::from_ref(&session), false);
            Ok((*session).into())
        }
        _ => Err(failure(service::unexpected())),
    }
}

/// A request Chat answers with whether it changed something.
async fn flag(app: &App, request: Request) -> Result<bool, Failure> {
    match app.chat.call(request).await.map_err(Failure::Action)? {
        Reply::Flag(changed) => Ok(changed),
        _ => Err(Failure::Action(service::unexpected())),
    }
}

/// Open an HTTP(S) link from a conversation in the system browser.
#[tauri::command]
#[specta::specta]
pub async fn chat_open_link(url: String) -> Result<(), Failure> {
    open_web_link(&url, |url| async move {
        artifactize_tools::opener::open(std::ffi::OsStr::new(url.as_str())).await
    })
    .await
}

async fn open_web_link<O: Future<Output = std::io::Result<()>>>(
    input: &str,
    open: impl FnOnce(tauri::Url) -> O,
) -> Result<(), Failure> {
    let url = tauri::Url::parse(input).map_err(|error| Failure::Invalid(error.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(Failure::Invalid(
            "Chat links must be HTTP or HTTPS URLs.".into(),
        ));
    }
    open(url)
        .await
        .map_err(|error| Failure::Action(format!("Cannot open link: {error}")))
}

pub(crate) fn session_id(key: SessionKey) -> SessionId {
    key.into_inner()
        .as_str()
        .parse()
        .expect("a desktop session key is a Chat ID")
}
pub(crate) fn session_key(id: &SessionId) -> SessionKey {
    id.as_str()
        .parse::<artifactize_core::types::SessionId>()
        .expect("a Chat ID is a desktop session key")
        .into()
}

pub(crate) fn chat_place(key: &BranchKey) -> Place {
    match key {
        BranchKey::Branch { common, branch } => Place::Git {
            common: common.to_path(),
            head: Head::Branch(branch.to_string()),
        },
        BranchKey::Detached { common, path } => Place::Git {
            common: common.to_path(),
            head: Head::Detached(path.to_path()),
        },
        BranchKey::Folder { path } => Place::Folder(path.to_path()),
    }
}

pub(crate) fn branch_key(place: &Place) -> BranchKey {
    match place {
        Place::Git {
            common,
            head: Head::Branch(branch),
        } => match branch.clone().try_into() {
            Ok(branch) => BranchKey::Branch {
                common: PathKey::new(common),
                branch,
            },
            Err(_) => BranchKey::Folder {
                path: PathKey::new(common),
            },
        },
        Place::Git {
            common,
            head: Head::Detached(path),
        } => BranchKey::Detached {
            common: PathKey::new(common),
            path: PathKey::new(path),
        },
        Place::Folder(path) => BranchKey::Folder {
            path: PathKey::new(path),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn chat_opens_only_a_web_url_in_the_system_browser() {
        let url = "https://example.test/path?topic=a%20b#section";
        open_web_link(url, |target| async move {
            assert_eq!(target.as_str(), url);
            Ok(())
        })
        .await
        .unwrap();
        for invalid in [
            "file:///private/report",
            "javascript:void(0)",
            "../relative",
        ] {
            assert!(matches!(
                open_web_link(invalid, |_| async { panic!("not a web link") }).await,
                Err(Failure::Invalid(_))
            ));
        }
    }

    #[test]
    fn the_default_plugins_run_tools_read_as_verify_tools() {
        let artifactize = Some(plugin::NAME);
        assert_eq!(verify_tool(artifactize, Some("verify")), Some("verify"));
        assert_eq!(verify_tool(artifactize, Some("run_show")), Some("run_show"));
        assert_eq!(verify_tool(artifactize, Some("status")), None);
        assert_eq!(verify_tool(Some("other"), Some("verify")), None);
        // A name alone, even one that looks like the plugin's, identifies no plugin tool.
        assert_eq!(verify_tool(None, Some("artifactize__verify")), None);
    }

    #[test]
    fn verify_activity_gives_the_ui_a_typed_run_summary() {
        let card = ChatBlock::from(client::Block::Tool {
            call_id: None,
            name: "artifactize__run_show".into(),
            plugin_name: Some(plugin::NAME.into()),
            tool_name: Some("run_show".into()),
            title: None,
            arguments: r#"{"run":"run-fixture"}"#.into(),
            result: None,
            tool_kind: client::ToolKind::Other,
            status: client::ToolStatus::Running,
            summary: "a native tool summary".into(),
            locations: Vec::new(),
            content: Vec::new(),
        });
        assert!(
            matches!(card, ChatBlock::Tool { summary, tool_kind: ChatToolKind::Verify, .. }
            if summary == "run-fixture")
        );
    }

    #[tokio::test]
    async fn each_run_shows_once_where_it_is_first_referred_to() {
        use client::{Block, Link, Task, TaskStatus, Turn, TurnState};
        let state = tempfile::tempdir().unwrap();
        let link = |run: &str| Link {
            uri: format!("artifactize:run/{run}"),
            label: None,
        };
        let task = Block::Task {
            task: Task {
                id: "task".into(),
                tool: "artifactize__verify".into(),
                status: TaskStatus::Working,
                message: None,
                links: vec![link("run-one")],
                result: None,
            },
        };
        let other = Block::Task {
            task: Task {
                id: "other".into(),
                tool: "other__work".into(),
                status: TaskStatus::Working,
                message: Some("Working elsewhere".into()),
                links: Vec::new(),
                result: None,
            },
        };
        let links = Block::Links {
            links: vec![
                link("run-one"),
                Link {
                    uri: "https://example.test/report".into(),
                    label: None,
                },
            ],
        };
        let turn = |blocks| Turn {
            user: "verify".into(),
            attachments: Vec::new(),
            blocks,
            state: TurnState::Completed,
        };
        let shown = conversation(
            state.path(),
            "/repo",
            vec![
                turn(vec![task, other, links]),
                turn(vec![Block::Links {
                    links: vec![link("run-one"), link("run-two")],
                }]),
            ],
        )
        .await;
        let kinds = |turn: &ChatTurn| {
            turn.blocks
                .iter()
                .map(|block| match block {
                    ChatBlock::Run { card } => format!("run {}", card.id.clone().into_inner()),
                    ChatBlock::Notice { text } => format!("notice {text}"),
                    ChatBlock::Task { task } => format!(
                        "task {} {}",
                        task.id,
                        task.runs
                            .iter()
                            .map(|run| run.clone().into_inner().to_string())
                            .collect::<Vec<_>>()
                            .join(",")
                    ),
                    _ => "other".into(),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            kinds(&shown[0]),
            [
                "task task run-one",
                "run run-one",
                "task other ",
                "notice https://example.test/report"
            ]
        );
        assert_eq!(kinds(&shown[1]), ["run run-two"]);
        let ChatBlock::Run { card } = &shown[1].blocks[0] else {
            unreachable!()
        };
        assert!(
            card.state.is_none(),
            "a Run this state cannot read shows its ID alone"
        );
    }
}
