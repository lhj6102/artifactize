//! Persisted permission decisions and warm process ownership belong to Chat.
use crate::acp::PermissionOption;
use crate::repository;
use artifactize_acp::AgentId;
use serde::{Deserialize, Serialize};
use std::{fmt, path::PathBuf};

/// SQLite CAS status for `chat_pending_permissions`.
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

impl PermissionStatus {
    pub fn from_db(value: &str) -> Result<Self, String> {
        match value {
            "PENDING" => Ok(Self::Pending),
            "SELECTED" => Ok(Self::Selected),
            "DELIVERING" => Ok(Self::Delivering),
            "DELIVERED" => Ok(Self::Delivered),
            "CANCELLED" => Ok(Self::Cancelled),
            "EXPIRED" => Ok(Self::Expired),
            other => Err(format!("Unknown chat permission status {other:?}.")),
        }
    }
}

/// One permission prompt persisted in SQLite (`chat_pending_permissions`) and surfaced to UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRecord {
    pub session_id: crate::types::SessionId,
    pub owner_token: String,
    pub permission_id: String,
    pub rpc_request_id: String,
    pub title: String,
    pub tool_kind: crate::chat::ToolKind,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub options: Vec<PermissionOption>,
    pub status: PermissionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_option_id: Option<String>,
    pub created_at: crate::types::Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<crate::types::Timestamp>,
}

/// Process identity of the Artifactize host currently holding a warm ACP child for a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WarmOwner {
    pub pid: u32,
    pub start_time: u64,
}

impl WarmOwner {
    pub(crate) fn current() -> Result<Self, String> {
        let identity = crate::process::child_identity(std::process::id())
            .map_err(|error| error.to_string())?;
        Ok(Self {
            pid: identity.pid.get(),
            start_time: identity.start_time,
        })
    }
}

/// Persisted ACP session binding stored inside `chat_sessions.data` and guarded by atomic
/// `generation` CAS across worktree moves, agent switches, warm pool reuse, and `session/load`.
/// Confined to Chat so raw ACP `remote_session_id` never crosses the public Chat API
/// (`C-ACP-EDGE-ISOLATION`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AcpBinding {
    pub(crate) agent_id: AgentId,
    #[serde(with = "crate::platform::path_serde")]
    pub(crate) worktree: PathBuf,
    pub(crate) checkout: repository::Identity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) remote_session_id: Option<String>,
    /// A fork replayed before the CLI has written a turn to that ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pending_fork: Option<String>,
    pub(crate) generation: u64,
    /// Last send confirmed durably saved with `Kind::Answer(Completed(_))`.
    #[serde(default)]
    pub(crate) settled_send: usize,
    /// `(resolved_executable, executable_sha256, args_hash, auth_generation)`.
    #[serde(default)]
    pub(crate) runtime_fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) warm_owner: Option<WarmOwner>,
    /// The remote session opened on a slash command, which reaches the agent unwrapped: the
    /// handoff and preamble a fresh session starts with go with its next ordinary prompt.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) handoff_owed: bool,
    /// Non-secret snapshot of what the last ACP open offered or skipped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) mcp: Option<artifactize_chat_client::mcp::Session>,
}

/// What a session's agent last reported about it besides the conversation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentState {
    /// The slash commands the agent offers for the session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<artifactize_acp::AgentCommand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<artifactize_acp::ContextUsage>,
    /// The session's running cost as last counted into the usage sums, kept while a report
    /// without a cost comes between two that name one, so each rise is counted once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counted: Option<artifactize_acp::UsageCost>,
}

impl AgentState {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl fmt::Debug for AcpBinding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AcpBinding")
            .field("agent_id", &self.agent_id)
            .field("worktree", &self.worktree)
            .field("checkout", &self.checkout)
            .field(
                "remote_session_id",
                &self.remote_session_id.as_ref().map(|_| "<redacted>"),
            )
            .field("generation", &self.generation)
            .field("settled_send", &self.settled_send)
            .field("runtime_fingerprint", &self.runtime_fingerprint)
            .field("warm_owner", &self.warm_owner)
            .finish()
    }
}
