//! Artifactize's worktree-bound coding conversation.
//!
//! Unifies agentic CLI backends on ACP (`ChatTarget::Acp`) alongside direct HTTP API providers
//! (`ChatTarget::Direct`), while preserving read-only historical access for retired
//! `LegacyClaudeAgent` sessions (`C-CHAT-ACP-UNIFIED`, `C-TRUST-BEFORE-WORKTREE`,
//! `C-ONE-TURN-OWNERSHIP`, `C-ACP-EDGE-ISOLATION`).

mod details;
mod prespawn;
pub(crate) mod questions;
mod saved;
mod shelf;
pub(crate) mod tools;
mod transcript;
mod updating;

use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry as Slot},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use artifactize_chat_client::{
    ContentBlock,
    platform::{Caller, Owner as StateOwner},
};
use artifactize_provider::auth::providers;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::{
    acp::{
        self, AcpBinding, AgentId, AgentState, ConfigCategory, ConfigOption, ConfigSelection,
        WarmOwner,
        catalog::{self, AgentAvailability},
        engine::AcpTurnInput,
        pool::{IDLE_TTL, Pool, WarmChild},
        transport::{VerifiedAcpLaunch, verify_launch},
        trust::{TrustRecord, TrustRequirement, TrustScope},
    },
    agent::{
        self,
        session::{Answer, Conversation, Kind, Recorder, Send},
    },
    branches::{Branch, Place},
    config::{CustomBackendName, DirectBackend, HttpProvider, ModelId},
    llm, repository,
    store::{self, Receipts},
    types::{SessionId, Timestamp},
};

pub use details::ToolKind;
pub use shelf::Shelf;
pub use transcript::{Block, Turn};
#[cfg(test)]
pub(crate) use transcript::{ToolResult, TurnState};

pub(crate) fn recorded_outcome(owner: &StateOwner, id: &SessionId) -> Option<Outcome> {
    Conversation::load(owner, id)
        .ok()
        .flatten()
        .as_ref()
        .and_then(transcript::last_outcome)
}

/// The Chat branch choices and the sessions observed while discovering them.
pub struct BranchListing {
    pub branches: Vec<Branch>,
    pub sessions: Vec<Session>,
}

/// A description comes from the first nonempty prompt line, not another provider call.
pub(crate) const TITLE_CHARS: usize = 72;
/// Why a session cannot be archived now: its agent's session would close under a running turn.
pub(crate) const ARCHIVE_DURING_TURN: &str = "Stop the running turn to archive the chat.";
/// Why an archived session takes no message, until it is unarchived.
pub(crate) const ARCHIVED: &str = "This chat is archived. Unarchive it to continue.";
/// Limit one prompt so a caller cannot overwhelm the transcript and model request at once.
const PROMPT_BYTES: usize = 256 * 1024;
/// A turn checks for a durable stop from another app even when the provider sends no data.
const STOP_CHECK: Duration = Duration::from_millis(250);
/// Extra slack after `IDLE_TTL` before the background warm-pool timer reaps an idle child.
const IDLE_REAP_MARGIN: Duration = Duration::from_secs(1);

/// Direct HTTP provider selection used by `ChatTarget::Direct` and `agent::chat::turn`.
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
pub enum ChatTarget {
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

impl ChatTarget {
    /// The target as this version runs it: a retired ACP preset ID becomes its agent's ID, and
    /// a direct Codex target becomes the Codex agent, whose Chat runs over ACP.
    fn current(self) -> Self {
        match self {
            Self::Acp { agent, config } => Self::Acp {
                agent: artifactize_provider::agents::agent(agent.as_str())
                    .and_then(|known| known.id.parse().ok())
                    .unwrap_or(agent),
                config,
            },
            Self::Direct {
                backend:
                    DirectBackend::Builtin {
                        provider: HttpProvider::Codex,
                    },
                ..
            } => Self::Acp {
                agent: "codex".parse().expect("codex is a valid AgentId"),
                config: Vec::new(),
            },
            other => other,
        }
    }

    pub(crate) fn agent_id(&self) -> Option<&AgentId> {
        match self {
            Self::Acp { agent, .. } => Some(agent),
            _ => None,
        }
    }

    pub fn direct(selection: DirectSelection) -> Self {
        Self::Direct {
            backend: selection.backend,
            model: selection.model,
            effort: selection.effort,
        }
    }

    pub fn is_legacy_claude_agent(&self) -> bool {
        matches!(self, Self::LegacyClaudeAgent { .. })
    }

    pub fn engine_label(&self) -> String {
        match self {
            Self::Direct { backend, model, .. } => format!("Direct ({backend} / {model})"),
            Self::Acp { agent, .. } => format!("ACP ({agent})"),
            Self::LegacyClaudeAgent { model, .. } => format!("Legacy Claude Agent ({model})"),
        }
    }
}

/// The configuration lookup is kept separate from formatting the label itself.
pub(crate) fn configured_engine_label(target: &ChatTarget, state: &Path) -> String {
    let custom = match target {
        ChatTarget::Direct {
            backend: DirectBackend::Custom { name },
            ..
        } => crate::credentials(state)
            .and_then(|location| providers::list(&location))
            .ok()
            .and_then(|mut listed| listed.custom.remove(name)),
        _ => None,
    };
    engine_label(target, custom.as_ref())
}

fn engine_label(target: &ChatTarget, custom: Option<&providers::CustomView>) -> String {
    let ChatTarget::Direct {
        backend: DirectBackend::Custom { name },
        model,
        ..
    } = target
    else {
        return target.engine_label();
    };
    // Summarize the alias or endpoint without displaying any API key.
    let detail = match custom {
        Some(providers::CustomView::Alias { provider }) => format!("{name} -> {provider}"),
        Some(providers::CustomView::Endpoint { api, url, .. }) => {
            let api_name = match api {
                llm::EndpointApi::OpenaiResponses => "openai-responses",
                llm::EndpointApi::OpenaiChat => "openai-chat",
                llm::EndpointApi::Anthropic => "anthropic",
                llm::EndpointApi::Gemini => "gemini",
            };
            format!("{name} [{api_name} @ {}]", url.as_str())
        }
        None => name.to_string(),
    };
    format!("Direct ({detail} / {model})")
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    #[error("Choose a Chat agent or model before sending a Chat message.")]
    NoModel,
    #[error("Workspace trust is required before launching {}.", .0.agent_name)]
    TrustRequired(Box<TrustRequirement>),
    #[error("{0}")]
    LegacyRetired(String),
    #[error("{0}")]
    Failed(String),
}

impl From<String> for SendError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum MoveError {
    #[error("Not an available Chat worktree: {0}")]
    Invalid(String),
    #[error("{0}")]
    Failed(String),
}

/// Whether an accepted quit could read active ownership and deliver Stop to those turns.
#[derive(Debug)]
pub enum StopRunningError {
    Unreadable(String),
    Turns(Vec<String>),
}

/// The state of the latest accepted turn.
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

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Activity {
    outcome: Outcome,
    unseen: bool,
}

/// Edge deserialization wire representation for `Session` (`T-PARSE-AT-EDGE`).
///
/// Decodes legacy `model` / `selection` fields as raw strings bypassing `Backend::from_str`
/// so historical sessions pointing at `"antigravity"` or `"claude-agent"` always open cleanly.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NextWorkspace {
    #[serde(with = "crate::platform::path_serde")]
    pub path: PathBuf,
    pub repository: repository::Identity,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionWire {
    id: SessionId,
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Shelf::is_listed")]
    shelf: Shelf,
    #[serde(with = "crate::platform::path_serde")]
    worktree: PathBuf,
    #[serde(default)]
    repository: Option<repository::Identity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<ChatTarget>,
    #[serde(default, alias = "selection", skip_serializing)]
    model: Option<LegacyModelWire>,
    #[serde(default)]
    view: SessionView,
    created_at: Timestamp,
    updated_at: Timestamp,
    #[serde(default)]
    activity: Option<Activity>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::platform::path_serde::option"
    )]
    moved_from: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next_workspace: Option<NextWorkspace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    acp_binding: Option<AcpBinding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    cached_config_options: Vec<ConfigOption>,
    #[serde(default, skip_serializing_if = "AgentState::is_empty")]
    agent_state: AgentState,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    legacy_migration_notice: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_engine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    side_of: Option<SessionId>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyModelWire {
    backend: String,
    model: String,
    #[serde(default)]
    effort: Option<String>,
}

impl LegacyModelWire {
    fn migrate(self) -> Option<ChatTarget> {
        let backend = self.backend.trim();
        let effort = self
            .effort
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        if backend == "antigravity" {
            let mut config = Vec::new();
            let model = self.model.trim();
            if !model.is_empty() {
                config.push(ConfigSelection {
                    id: "model".into(),
                    value: model.to_owned(),
                    category: Some(ConfigCategory::Model),
                });
            }
            if let Some(level) = effort {
                config.push(ConfigSelection {
                    id: "thought_level".into(),
                    value: level,
                    category: Some(ConfigCategory::ThoughtLevel),
                });
            }
            return Some(ChatTarget::Acp {
                agent: "antigravity"
                    .parse()
                    .expect("antigravity is a valid AgentId"),
                config,
            });
        }
        if backend == "claude-agent" {
            let model: ModelId = self.model.parse().ok()?;
            return Some(ChatTarget::LegacyClaudeAgent { model, effort });
        }
        if let Some(provider) = HttpProvider::named(backend) {
            let model: ModelId = self.model.parse().ok()?;
            return Some(ChatTarget::Direct {
                backend: DirectBackend::Builtin { provider },
                model,
                effort,
            });
        }
        if let Ok(name) = backend.parse::<CustomBackendName>() {
            let model: ModelId = self.model.parse().ok()?;
            return Some(ChatTarget::Direct {
                backend: DirectBackend::Custom { name },
                model,
                effort,
            });
        }
        None
    }
}

#[derive(Debug, Clone)]
pub struct Session {
    pub id: SessionId,
    /// The title its agent or its first message gave it.
    pub title: String,
    /// The name a person gave it, shown instead of `title` until it is cleared.
    pub name: Option<String>,
    pub shelf: Shelf,
    pub worktree: PathBuf,
    pub repository: Option<repository::Identity>,
    pub target: Option<ChatTarget>,
    pub view: SessionView,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    activity: Option<Activity>,
    pub(crate) moved_from: Option<PathBuf>,
    pub(crate) next_workspace: Option<NextWorkspace>,
    pub(crate) acp_binding: Option<AcpBinding>,
    /// Live ownership of a turn, read separately from the saved session.
    pub running: bool,
    /// Derived live while a turn runs and waits on a person: a pending permission request or a
    /// blocking agent question (CC-TYPED); never persisted in `Activity`.
    pub waiting_permission: bool,
    /// Live ACP `configOptions` snapshot while a turn is running.
    pub live_config_options: Vec<ConfigOption>,
    /// Last observed options for this target and checkout; never used to authorize a turn.
    pub(crate) cached_config_options: Vec<ConfigOption>,
    /// The commands and context usage the session's agent last reported.
    pub agent_state: AgentState,
    /// True when this historical session was saved on a legacy engine (`claude-agent` or legacy
    /// `antigravity`) so the UI and handoff surface the transition explicitly (`C-NO-SILENT-REGRESSION`).
    pub legacy_migration_notice: bool,
    /// Engine label the conversation ran on before a picker switch, for legacy transcripts whose
    /// `Kind::Send` events predate `Send.engine` (`C-NO-SILENT-REGRESSION`).
    pub(crate) previous_engine: Option<String>,
    pub unavailable: Option<String>,
    /// The session this one is a side chat of: left out of the list, its first message
    /// carrying a summary of that session's conversation.
    pub side_of: Option<SessionId>,
}

impl From<SessionWire> for Session {
    fn from(wire: SessionWire) -> Self {
        let migrated_from_legacy_antigravity = wire.target.is_none()
            && wire
                .model
                .as_ref()
                .is_some_and(|legacy| legacy.backend.trim() == "antigravity");
        let target = wire
            .target
            .or_else(|| wire.model.and_then(LegacyModelWire::migrate))
            .map(ChatTarget::current);
        let legacy_migration_notice = wire.legacy_migration_notice
            || target
                .as_ref()
                .is_some_and(ChatTarget::is_legacy_claude_agent)
            || migrated_from_legacy_antigravity;
        let previous_engine = wire
            .previous_engine
            .or_else(|| migrated_from_legacy_antigravity.then(|| "Legacy Antigravity".to_owned()));
        Self {
            id: wire.id,
            title: wire.title,
            name: wire.name,
            shelf: wire.shelf,
            worktree: wire.worktree,
            repository: wire.repository,
            target,
            view: wire.view,
            created_at: wire.created_at,
            updated_at: wire.updated_at,
            activity: wire.activity,
            moved_from: wire.moved_from,
            next_workspace: wire.next_workspace,
            acp_binding: wire.acp_binding,
            running: false,
            waiting_permission: false,
            live_config_options: Vec::new(),
            cached_config_options: wire.cached_config_options,
            agent_state: wire.agent_state,
            legacy_migration_notice,
            previous_engine,
            unavailable: None,
            side_of: wire.side_of,
        }
    }
}

impl From<Session> for SessionWire {
    fn from(session: Session) -> Self {
        Self {
            id: session.id,
            title: session.title,
            name: session.name,
            shelf: session.shelf,
            worktree: session.worktree,
            repository: session.repository,
            target: session.target,
            model: None,
            view: session.view,
            created_at: session.created_at,
            updated_at: session.updated_at,
            activity: session.activity,
            moved_from: session.moved_from,
            next_workspace: session.next_workspace,
            acp_binding: session.acp_binding,
            cached_config_options: session.cached_config_options,
            agent_state: session.agent_state,
            legacy_migration_notice: session.legacy_migration_notice,
            previous_engine: session.previous_engine,
            side_of: session.side_of,
        }
    }
}

impl Session {
    /// Persist into SQLite `chat_sessions.data` via crate-private `SessionWire` so internal
    /// ACP binding state (`remote_session_id`) never crosses the public Chat API
    /// (`C-ACP-EDGE-ISOLATION`).
    pub(crate) fn to_storage_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(&SessionWire::from(self.clone()))
    }

    /// Decode from SQLite `chat_sessions.data` via edge-migrating `SessionWire`.
    pub(crate) fn from_storage_json(data: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str::<SessionWire>(data).map(Self::from)
    }

    /// Stable across branch switches or removal of the saved checkout.
    pub fn branch(&self) -> Place {
        Place::for_checkout(
            &self.worktree,
            self.repository
                .as_ref()
                .unwrap_or(&repository::Identity::default()),
        )
    }

    pub fn label(&self) -> crate::branches::Label {
        crate::branches::Label::for_identity(
            &self.worktree,
            &self.repository.clone().unwrap_or_default(),
        )
    }

    /// The name it is shown by: a person's, else the title its agent or first message gave it.
    pub fn shown_title(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.title)
    }

    pub fn outcome(&self) -> Option<Outcome> {
        self.activity.map(|activity| activity.outcome)
    }

    pub fn unseen(&self) -> bool {
        self.activity.is_some_and(|activity| activity.unseen)
    }

    pub(crate) fn needs_activity(&self) -> bool {
        self.activity.is_none() || (self.outcome() == Some(Outcome::Running) && !self.running)
    }

    pub(crate) fn refresh_activity(&mut self, outcome: Option<Outcome>) {
        let owner_gone = self.outcome() == Some(Outcome::Running) && !self.running;
        if !self.needs_activity() {
            return;
        }
        // Do not present legacy history as new. If an owner died after flushing its
        // answer and before updating the catalog, prefer that answer over Interrupted.
        self.activity = if owner_gone {
            Some(Activity {
                outcome: outcome.unwrap_or(Outcome::Interrupted),
                unseen: true,
            })
        } else {
            outcome.map(|outcome| Activity {
                outcome: if self.running {
                    Outcome::Running
                } else {
                    outcome
                },
                unseen: false,
            })
        };
    }

    pub(crate) fn use_workspace(&mut self, workspace: NextWorkspace) -> bool {
        if self.worktree == workspace.path {
            return false;
        }
        self.moved_from = Some(std::mem::replace(&mut self.worktree, workspace.path));
        self.repository = Some(workspace.repository);
        self.cached_config_options.clear();
        self.agent_state = AgentState::default();
        if let Some(binding) = self.acp_binding.as_mut() {
            binding.generation = binding.generation.saturating_add(1);
            binding.remote_session_id = None;
            binding.warm_owner = None;
        }
        self.updated_at = crate::broker::now().max(self.updated_at);
        true
    }

    pub(crate) fn settle_from(&mut self, turn: &Self) {
        self.activity = turn.activity;
        self.updated_at = self.updated_at.max(turn.updated_at);
    }

    pub(crate) fn mark_seen(&mut self) -> bool {
        self.activity
            .as_mut()
            .is_some_and(|activity| std::mem::take(&mut activity.unseen))
    }

    /// A side chat is listed only in a lookup across every session (`with_archived`).
    fn listed_by(&self, query: &shelf::Query, with_archived: bool) -> bool {
        if self.side_of.is_some() && !with_archived {
            return false;
        }
        let label = self.label();
        query.admits(
            self.shelf,
            &[self.shown_title(), &label.project, &label.branch],
            with_archived,
        )
    }

    fn check_checkout(&self) -> Result<(), String> {
        if !artifactize_chat_client::platform::is_directory(&self.worktree) {
            return Err("This Chat's worktree no longer exists.".into());
        }
        verify_checkout(&self.worktree, self.repository.as_ref())
    }

    fn with_checkout(mut self) -> Self {
        self.unavailable = self.check_checkout().err();
        self.legacy_migration_notice = self.legacy_migration_notice
            || self
                .target
                .as_ref()
                .is_some_and(ChatTarget::is_legacy_claude_agent);
        self
    }
}

async fn checkout_for(
    worktree: &Path,
    expected: Option<&Place>,
) -> Result<(PathBuf, repository::Identity), String> {
    let worktree =
        crate::workspace::canonical_target(worktree).map_err(|error| error.to_string())?;
    let expected = expected.cloned();
    crate::task::blocking(move || {
        let identity = repository::identify(&worktree);
        if expected.is_some_and(|expected| expected != Place::for_checkout(&worktree, &identity)) {
            return Err("This branch is no longer checked out in the worktree.".into());
        }
        Ok((worktree, identity))
    })
    .await?
}

fn verify_checkout(worktree: &Path, saved: Option<&repository::Identity>) -> Result<(), String> {
    checkout_refusal(saved, &repository::identify(worktree)).map_or(Ok(()), Err)
}

fn checkout_refusal(
    saved: Option<&repository::Identity>,
    current: &repository::Identity,
) -> Option<String> {
    match saved {
        Some(saved) if saved == current => None,
        Some(saved) => Some(match &saved.branch {
            Some(branch) => format!("Check out {branch} in this worktree to continue this Chat."),
            None => "Restore this Chat's original checkout to continue.".into(),
        }),
        None if *current == repository::Identity::default() => None,
        None => {
            Some("This Chat was saved without a branch. Start a new Chat for this checkout.".into())
        }
    }
}

#[derive(Debug, Clone)]
pub struct View {
    pub session: Session,
    pub turns: Vec<Turn>,
    pub live_config_options: Vec<ConfigOption>,
    /// The engine or agent the conversation last ran on, when the session's target is another:
    /// the next message continues there with a Handoff.
    pub handoff_from: Option<String>,
}

#[derive(Clone)]
pub struct Chat {
    state: PathBuf,
    receipts: Receipts,
    acp_state: acp::State,
    active: Arc<ActiveTurns>,
    agent_access: Arc<updating::AgentAccess>,
    discovery: Arc<saved::DiscoveryCache>,
    importing: Arc<tokio::sync::Mutex<()>>,
    pool: Arc<Pool>,
    permission_notify: Arc<Notify>,
    questions: Arc<questions::Questions>,
    pub(crate) changed: Arc<Notify>,
    // Turns (including their pending permissions), MCP Tasks, warm reapers, and sign-ins.
    pub(crate) work: tokio_util::task::TaskTracker,
    pub(crate) shutdown: CancellationToken,
}

#[derive(Default)]
struct ActiveTurns {
    state: Mutex<Turns>,
}

#[derive(Default)]
struct Turns {
    closed: bool,
    turns: BTreeMap<SessionId, ActiveEntry>,
    warming: BTreeMap<SessionId, prespawn::Warming>,
    closing_agent: BTreeSet<SessionId>,
}

#[derive(Clone)]
struct ActiveEntry {
    cancel: CancellationToken,
    owner_token: Option<String>,
    /// A Stop came before the turn published its ownership: the turn commits the durable Stop
    /// itself once it does (`record_owner`).
    stopped: bool,
}

/// Resolved execution engine for a single accepted Chat turn (`T-ILLEGAL-STATES`).
enum ChatEngine {
    Direct {
        selection: DirectSelection,
        engine_label: String,
        previous_engine_label: Option<String>,
        prior_turns_count: usize,
    },
    Acp {
        config: Vec<ConfigSelection>,
        launch: Box<VerifiedAcpLaunch>,
        previous_engine_label: Option<String>,
        prior_turns: Vec<Turn>,
        last_outcome: Option<Outcome>,
    },
}

impl Chat {
    pub fn state(&self) -> &Path {
        &self.state
    }

    pub(crate) fn take_owner(state: &Path, profile: Option<&Path>) -> Result<StateOwner, String> {
        let state = crate::platform::paths::resolve_target(state).map_err(|e| e.to_string())?;
        for ancestor in state.ancestors() {
            if crate::platform::entry_exists(&ancestor.join(".git")).map_err(|e| e.to_string())? {
                return Err("Chat state cannot be placed inside a repository.".into());
            }
        }
        StateOwner::take(&state, profile).map_err(|e| e.to_string())
    }

    pub(crate) fn receipts(&self) -> &Receipts {
        &self.receipts
    }

    pub(crate) fn owner(&self) -> &StateOwner {
        &self.receipts.owner
    }

    pub(crate) fn acp_state(&self) -> &acp::State {
        &self.acp_state
    }

    /// What Chat's agents reported they cost (CC-USAGE); `name` gives an agent's display name.
    pub(crate) async fn usage(
        &self,
        name: impl Fn(&str) -> String,
    ) -> Result<artifactize_chat_client::UsageReport, String> {
        let rows = self.receipts.usage_rows().await?;
        Ok(crate::store::usage::report(
            &rows,
            crate::store::usage::Day::today(),
            name,
        ))
    }

    /// What session `id`, today and the session's project cost, as its popover sums them.
    pub(crate) async fn session_usage(
        &self,
        id: &SessionId,
    ) -> Result<artifactize_chat_client::SessionUsage, String> {
        let session = crate::store::chat::load(&self.receipts, id).await?;
        let project =
            crate::store::usage::Project::of(&session).map_err(|error| error.to_string())?;
        let rows = self.receipts.usage_rows().await?;
        Ok(crate::store::usage::session_usage(
            &rows,
            id,
            &project,
            crate::store::usage::Day::today(),
        ))
    }

    pub(crate) fn authorize(&self, caller: &Caller) -> std::io::Result<()> {
        self.owner().authorize(caller)
    }

    pub(crate) fn at(owner: StateOwner) -> Self {
        let work = tokio_util::task::TaskTracker::new();
        // Closing only enables wait-for-empty; admission is owned by the daemon listener.
        work.close();
        Self {
            state: owner.state().to_owned(),
            acp_state: acp::State::pinned(owner.state(), owner.directory())
                .with_credentials(crate::credentials(owner.state()).ok()),
            receipts: Receipts::new(owner),
            active: Arc::default(),
            agent_access: Arc::default(),
            discovery: Arc::default(),
            importing: Arc::default(),
            pool: Arc::new(Pool::default()),
            permission_notify: Arc::new(Notify::new()),
            questions: Arc::new(questions::Questions::default()),
            changed: Arc::new(Notify::new()),
            work,
            shutdown: CancellationToken::new(),
        }
    }

    /// Stop accepting work, commit durable Stop in SQLite before cancelling owned turns, wait for
    /// their saved outcomes and ownership release, and drain all warm ACP children.
    pub(crate) async fn close(&self) -> Result<(), String> {
        let entries: Vec<(SessionId, ActiveEntry)> = {
            let mut active = self.active.state.lock().expect("Chat active turns lock");
            active.closed = true;
            active
                .turns
                .iter_mut()
                .map(|(id, entry)| {
                    entry.stopped |= entry.owner_token.is_none();
                    (id.clone(), entry.clone())
                })
                .collect()
        };
        self.shutdown.cancel();
        for (id, entry) in &entries {
            // Prefer the durable Stop before cancellation. On an I/O failure we still
            // cancel and join: the closing owner must not strand a live writer.
            if let Some(token) = &entry.owner_token {
                let _ = self.receipts.stop_chat_by_token(id, token).await;
            }
            entry.cancel.cancel();
        }
        self.permission_notify.notify_waiters();
        self.work.wait().await;
        for child in self.pool.drain_all() {
            self.retire_warm(child).await;
        }
        self.receipts.close().await
    }

    /// Reconcile exact turn ownership after a process dies without a final change hint.
    /// Returns only sessions this observer actually reconciled.
    pub async fn reconcile_interrupted(&self) -> Result<Vec<SessionId>, String> {
        let mut changed = Vec::new();
        for (session, owner) in store::chat::active_turns(&self.receipts, false).await? {
            if let Some(saved) = Conversation::load(self.owner(), &session.id)?
                && saved.sends() > 0
                && transcript::last_outcome(&saved) == Some(Outcome::Interrupted)
            {
                let mut recorder = Recorder::chat(self.owner(), &session.id, saved.sends())?;
                recorder.event(Kind::Answer(Answer::Empty));
                recorder.check_saved()?;
            }
            let receipts = self.receipts.clone();
            let settled = receipts
                .finish_chat(&session.id, &owner, Some(&session), None)
                .await;
            if settled? {
                changed.push(session.id);
            }
        }

        Ok(changed)
    }

    pub async fn default_target_for(
        &self,
        worktree: &Path,
        branch: Option<&Place>,
    ) -> Result<Option<ChatTarget>, String> {
        let (worktree, identity) = checkout_for(worktree, branch).await?;
        self.starting_target(&worktree, &identity).await
    }

    /// Read the cached target before doing any discovery. The reply is for the dialog only;
    /// CreateDefault uses the same cache, without waiting for discovery to finish.
    async fn starting_target(
        &self,
        worktree: &Path,
        identity: &repository::Identity,
    ) -> Result<Option<ChatTarget>, String> {
        if let Some(target) = self.cached_target(worktree, identity).await? {
            return Ok(Some(target));
        }
        let agents = self.worktree_catalog(worktree).await?;
        let backends = self.direct_backends()?;
        // Persist each group as it arrives. Create can use a ready group even while this first
        // discovery is waiting for other agents/providers.
        let (agents, direct) = tokio::join!(
            futures_util::future::join_all(agents.into_iter().map(|entry| async move {
                let availability = self.probe_agent(&entry.id, Some(worktree), false).await;
                catalog_target(entry.id, &availability)
            })),
            futures_util::future::join_all(backends.into_iter().map(|backend| async move {
                let model = llm::models(&backend, &self.state)
                    .await
                    .ok()?
                    .into_iter()
                    .next()?;
                let target = ChatTarget::Direct {
                    backend,
                    model: model.slug,
                    effort: model.default_effort,
                };
                let _ = self.receipts.save_direct_default(target.clone()).await;
                Some(target)
            })),
        );
        Ok(agents.into_iter().chain(direct).flatten().next())
    }

    // Listing custom agents validates their sources against Git. Like checkout_for, that
    // must leave the daemon free to admit pending child launches and answer other clients.
    async fn worktree_catalog(
        &self,
        worktree: &Path,
    ) -> Result<Vec<catalog::CatalogEntry>, String> {
        let state = self.acp_state().clone();
        let worktree = worktree.to_owned();
        crate::task::blocking(move || {
            catalog::list_catalog(&state, Some(&worktree)).unwrap_or_default()
        })
        .await
    }

    async fn cached_target(
        &self,
        worktree: &Path,
        identity: &repository::Identity,
    ) -> Result<Option<ChatTarget>, String> {
        if let Some(target) = self.last_target(worktree, identity).await? {
            return Ok(Some(target));
        }
        let cached = self.agent_catalogues().await?;
        // On a cold start there's nothing to select from the agent catalogue. In particular,
        // Create must not repeat discovery's Git worktree scan while the dialog awaits it.
        if cached
            .values()
            .any(|agent| matches!(agent, AgentAvailability::Ready { .. }))
            && let Some(target) = self
                .worktree_catalog(worktree)
                .await?
                .into_iter()
                .find_map(|entry| catalog_target(entry.id.clone(), cached.get(&entry.id)?))
        {
            return Ok(Some(target));
        }
        for backend in self.direct_backends()? {
            if let Some(target) = self.receipts.direct_default(backend).await? {
                return Ok(Some(target));
            }
        }
        Ok(None)
    }

    fn direct_backends(&self) -> Result<Vec<DirectBackend>, String> {
        let listed = providers::list(&crate::credentials(&self.state)?)?;
        Ok(listed
            .keys
            .into_iter()
            .filter(|status| status.source() != providers::KeySource::Absent)
            .map(|status| status.provider())
            .filter(|provider| *provider != HttpProvider::Codex)
            .map(|provider| DirectBackend::Builtin { provider })
            .chain(
                listed
                    .custom
                    .into_keys()
                    .map(|name| DirectBackend::Custom { name }),
            )
            .collect())
    }

    pub(crate) async fn agent_catalogues(
        &self,
    ) -> Result<BTreeMap<AgentId, AgentAvailability>, String> {
        self.receipts.agent_catalogues().await
    }

    pub(crate) async fn probe_agent(
        &self,
        agent: &AgentId,
        worktree: Option<&Path>,
        refresh: bool,
    ) -> AgentAvailability {
        let _access = self.agent_read(agent).await;
        let availability = catalog::probe_agent(agent, self.acp_state(), worktree, refresh).await;
        let _ = self
            .receipts
            .save_agent_catalogue(agent.clone(), availability.clone())
            .await;
        availability
    }

    async fn last_target(
        &self,
        workspace: &Path,
        checkout: &repository::Identity,
    ) -> Result<Option<ChatTarget>, String> {
        let branch = Place::for_checkout(workspace, checkout);
        self.receipts.last_target(branch).await
    }

    /// Create only on the checkout the person selected, not a branch switched in meanwhile.
    pub async fn create_for_branch(
        &self,
        workspace: &Path,
        branch: Option<&Place>,
        selection: Option<ChatTarget>,
    ) -> Result<Session, String> {
        let (workspace, repository) = checkout_for(workspace, branch).await?;
        let worktree = workspace.as_path();
        crate::workspace::check_state(&self.state, worktree)?;
        let target = if let Some(selection) = selection {
            let previous = self.last_target(worktree, &repository).await?;
            Some(
                self.resolve_target(worktree, selection, previous.as_ref())
                    .await?,
            )
        } else {
            None
        };
        self.save_new_chat(workspace, repository, target, None)
            .await
    }

    /// Create with the branch's previously chosen target or a cached default, with no probes or
    /// network model validation on the Create path. Send still validates the launch each time.
    pub(crate) async fn create_default(
        &self,
        workspace: &Path,
        branch: Option<&Place>,
    ) -> Result<Session, String> {
        let (workspace, repository) = checkout_for(workspace, branch).await?;
        crate::workspace::check_state(&self.state, &workspace)?;
        let target = self.cached_target(&workspace, &repository).await?;
        self.save_new_chat(workspace, repository, target, None)
            .await
    }

    /// Start a side chat of session `id`: a session of its own on `id`'s checkout with its
    /// agent, linked to it and left out of the list. Its first message carries a summary of
    /// `id`'s conversation, and its turns stay its own, so it can start while `id` runs a turn.
    pub async fn create_side(&self, id: &SessionId) -> Result<Session, String> {
        let main = self.available(id).await?;
        if main.side_of.is_some() {
            return Err("A side chat has no side chat of its own.".into());
        }
        if main.shelf == Shelf::Archived {
            return Err("Unarchive this chat to open a side chat.".into());
        }
        let target = match &main.target {
            Some(target @ ChatTarget::Acp { .. }) => target.clone(),
            Some(_) => {
                return Err(
                    "A side chat runs on an agent; this chat uses an API provider's model.".into(),
                );
            }
            None => return Err("Choose an agent for this chat to open a side chat.".into()),
        };
        let repository = main.repository.unwrap_or_default();
        self.save_new_chat(main.worktree, repository, Some(target), Some(main.id))
            .await
    }

    /// Session `id`'s side chats, newest first.
    pub async fn side_chats(&self, id: &SessionId) -> Result<Vec<Session>, String> {
        let sessions = store::chat::list(&self.receipts, None).await?;
        let id = id.clone();
        crate::task::blocking(move || {
            sessions
                .into_iter()
                .filter(|session| session.side_of.as_ref() == Some(&id))
                .map(Session::with_checkout)
                .collect()
        })
        .await
    }

    async fn save_new_chat(
        &self,
        workspace: PathBuf,
        repository: repository::Identity,
        target: Option<ChatTarget>,
        side_of: Option<SessionId>,
    ) -> Result<Session, String> {
        let now = crate::broker::now();
        let legacy_migration_notice = target
            .as_ref()
            .is_some_and(ChatTarget::is_legacy_claude_agent);
        let session = Session {
            id: format!("chat-{}", agent::uuid()?).parse()?,
            title: "New chat".into(),
            name: None,
            shelf: Shelf::Listed,
            worktree: workspace,
            repository: Some(repository),
            target,
            view: SessionView::default(),
            created_at: now,
            updated_at: now,
            activity: None,
            moved_from: None,
            next_workspace: None,
            acp_binding: None,
            running: false,
            waiting_permission: false,
            live_config_options: Vec::new(),
            cached_config_options: Vec::new(),
            agent_state: AgentState::default(),
            legacy_migration_notice,
            previous_engine: None,
            unavailable: None,
            side_of,
        };
        let session = crate::task::blocking(move || session.with_checkout()).await?;
        if let Some(reason) = &session.unavailable {
            return Err(reason.clone());
        }
        self.receipts.create_chat(&session).await?;
        Ok(session)
    }

    /// Keep `folder` as a project from now on, and return the branch a new Chat in it uses. A
    /// folder inside a Git checkout opens that checkout; any other folder is a project of its own.
    pub async fn open_project(&self, folder: &Path) -> Result<Branch, String> {
        let unreadable = || {
            format!(
                "{} is not a folder this computer can open.",
                crate::platform::path_text(folder)
            )
        };
        let folder = crate::workspace::canonical_target(folder).map_err(|_| unreadable())?;
        if !artifactize_chat_client::platform::is_directory(&folder) {
            return Err(unreadable());
        }
        let branch = crate::task::blocking(move || {
            let identity = repository::identify(&folder);
            let checkout = identity.worktree_path.clone().unwrap_or(folder);
            Branch::at(checkout, &identity)
        })
        .await?;
        crate::workspace::check_state(&self.state, &branch.workspace)?;
        self.receipts.open_project(branch.workspace.clone()).await?;
        Ok(branch)
    }

    /// Discover the live choices used by the Chat branch picker, from the launch workspace, the
    /// folders opened as projects and saved sessions.
    pub async fn branches(&self, launch: Option<&Path>) -> Result<BranchListing, String> {
        // An archived session's checkout is still one of Chat's branches.
        let sessions = self.list(None, None, true).await?;
        let opened = self.receipts.projects().await?;
        let launch = launch.map(Path::to_owned);
        crate::task::blocking(move || {
            let mut branches = Vec::new();
            for path in launch
                .into_iter()
                .chain(opened)
                .chain(sessions.iter().map(|s| s.worktree.clone()))
            {
                if !artifactize_chat_client::platform::is_directory(&path) {
                    continue;
                }
                let identity = repository::identify(&path);
                let mut candidates = vec![Branch::at(path, &identity)];
                if let Some(common) = &identity.common_dir {
                    candidates.extend(repository::worktrees(common).into_iter().map(|tree| {
                        Branch::at(tree.path.clone(), &repository::identify(&tree.path))
                    }));
                }
                for branch in candidates {
                    if !branches
                        .iter()
                        .any(|existing: &Branch| existing.place == branch.place)
                    {
                        branches.push(branch);
                    }
                }
            }
            for session in sessions
                .iter()
                .filter(|session| session.unavailable.is_none())
            {
                let place = session.branch();
                if !branches.iter().any(|branch| branch.place == place) {
                    let label = session.label();
                    branches.push(Branch {
                        place,
                        project: label.project,
                        name: label.branch,
                        workspace: session.worktree.clone(),
                    });
                }
            }
            BranchListing { branches, sessions }
        })
        .await
    }

    /// A live choice takes effect now when idle, or when this session next claims a turn.
    /// Evicts any warm ACP child owned by this process for the moved session.
    pub async fn set_worktree(
        &self,
        id: &SessionId,
        worktree: &Path,
        launch: Option<&Path>,
    ) -> Result<Session, MoveError> {
        let path = crate::platform::path_text(worktree);
        let invalid = || MoveError::Invalid(path.clone());
        let branch = self
            .branches(launch)
            .await
            .map_err(MoveError::Failed)?
            .branches
            .into_iter()
            .find(|branch| crate::platform::path_text(&branch.workspace) == path)
            .ok_or_else(invalid)?;
        let (workspace, repository) = checkout_for(&branch.workspace, Some(&branch.place))
            .await
            .map_err(|_| invalid())?;
        crate::workspace::check_state(&self.state, &workspace).map_err(MoveError::Failed)?;
        let receipts = self.receipts.clone();
        let (saved, changed) = receipts
            .set_chat_worktree(id, workspace, repository)
            .await
            .map_err(MoveError::Failed)?;
        if changed && let Some(child) = self.pool.take_any(id) {
            let _ = child.terminate().await;
        }
        crate::task::blocking(move || saved.with_checkout())
            .await
            .map_err(MoveError::Failed)
    }

    /// Keep the catalog's activity order, each project's pinned sessions first, while matching
    /// every word across its displayed labels. Archived sessions are listed only for
    /// `is:archived`, or with the others for `with_archived`.
    pub async fn list(
        &self,
        worktree: Option<&Path>,
        query: Option<&str>,
        with_archived: bool,
    ) -> Result<Vec<Session>, String> {
        let query: shelf::Query = query.unwrap_or_default().parse()?;
        let sessions = store::chat::list(&self.receipts, worktree).await?;
        let waiting = self.questions.waiting_sessions();
        crate::task::blocking(move || {
            let mut identities = BTreeMap::new();
            let listed = sessions
                .into_iter()
                .filter(|session| session.listed_by(&query, with_archived))
                .map(|mut session| {
                    session.waiting_permission |= session.running && waiting.contains(&session.id);
                    let checkout =
                        identities
                            .entry(session.worktree.clone())
                            .or_insert_with(|| {
                                artifactize_chat_client::platform::is_directory(&session.worktree)
                                    .then(|| repository::identify(&session.worktree))
                            });
                    session.unavailable = match checkout {
                        Some(current) => checkout_refusal(session.repository.as_ref(), current),
                        None => Some("This Chat's worktree no longer exists.".into()),
                    };
                    session.legacy_migration_notice = session.legacy_migration_notice
                        || session
                            .target
                            .as_ref()
                            .is_some_and(ChatTarget::is_legacy_claude_agent);
                    session
                })
                .collect();
            shelf::pinned_first(listed, |session| {
                (session.label().project, session.shelf == Shelf::Pinned)
            })
        })
        .await
    }

    /// Give a session the name a person typed, or with nothing typed its own title back. A
    /// name never reorders the list.
    pub async fn rename(&self, id: &SessionId, typed: Option<&str>) -> Result<Session, String> {
        let saved = self.receipts.rename_chat(id, shelf::name(typed)).await?;
        self.changed.notify_waiters();
        crate::task::blocking(move || saved.with_checkout()).await
    }

    /// Pin, unpin, archive or unarchive a session. Archiving is refused while a turn runs. It
    /// joins a pending preparation and retires the session's parked agent, prepared or settled,
    /// through the warm pool's own cleanup (closing its ACP session and ending its process),
    /// and holds new preparation off until the archive is committed; a preparation never opens
    /// an archived session. The next turn after unarchiving loads the agent's session again
    /// (`session/load`).
    pub async fn shelve(&self, id: &SessionId, shelf: Shelf) -> Result<Session, String> {
        let _closed = if shelf == Shelf::Archived {
            if self.turn_running(id) {
                return Err(ARCHIVE_DURING_TURN.into());
            }
            Some(self.close_session_agent(id).await?)
        } else {
            None
        };
        let saved = self.receipts.shelve_chat(id, shelf).await?;
        self.changed.notify_waiters();
        crate::task::blocking(move || saved.with_checkout()).await
    }

    fn turn_running(&self, id: &SessionId) -> bool {
        self.active
            .state
            .lock()
            .expect("Chat active turns lock")
            .turns
            .contains_key(id)
    }

    /// Find a conversation by its former checkout, including a workspace within the worktree.
    pub async fn latest_for_unavailable_checkout(
        &self,
        workspace: &Path,
    ) -> Result<Option<Session>, String> {
        let workspace = workspace.to_path_buf();
        let workspace = crate::task::blocking(move || {
            let workspace = crate::workspace::canonical_target(&workspace)
                .map_err(|error| error.to_string())?;
            Ok::<_, String>(
                crate::repository::identify(&workspace)
                    .worktree_path
                    .is_none()
                    .then_some(workspace),
            )
        })
        .await??;
        let Some(workspace) = workspace else {
            return Ok(None);
        };
        let sessions = store::chat::list(&self.receipts, None).await?;
        crate::task::blocking(move || {
            sessions
                .into_iter()
                .filter(|session| session.shelf != Shelf::Archived && session.side_of.is_none())
                .filter(|session| {
                    let recorded = session
                        .repository
                        .as_ref()
                        .and_then(|repo| repo.worktree_path.as_deref())
                        .unwrap_or(&session.worktree);
                    crate::platform::paths::relative_beneath(&workspace, recorded).is_some()
                        || crate::platform::paths_equal(&workspace, recorded)
                })
                .map(Session::with_checkout)
                .find(|session| session.unavailable.is_some())
        })
        .await
    }

    /// Prefer the newest usable session for branch navigation. If the checkout moved and none
    /// can work on it, keep the newest saved conversation reachable with its diagnostic.
    pub async fn latest_for_navigation(&self, branch: &Place) -> Result<Option<Session>, String> {
        let sessions = store::chat::for_branch(&self.receipts, branch).await?;
        crate::task::blocking(move || {
            let mut fallback = None;
            for session in sessions
                .into_iter()
                .filter(|session| session.shelf != Shelf::Archived && session.side_of.is_none())
            {
                let session = session.with_checkout();
                if session.unavailable.is_none() {
                    return Some(session);
                }
                if fallback.is_none() {
                    fallback = Some(session);
                }
            }
            fallback
        })
        .await
    }

    /// The oldest usable checkout anchors Current when there is no recorded branch projection.
    /// Activity in a newer session must not redirect scans, edits or tools.
    pub async fn current_worktree(&self, branch: &Place) -> Result<Option<PathBuf>, String> {
        let sessions = store::chat::for_branch(&self.receipts, branch).await?;
        crate::task::blocking(move || {
            sessions
                .into_iter()
                .filter(|session| session.check_checkout().is_ok())
                .min_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)))
                .map(|session| session.worktree)
        })
        .await
    }

    /// Save a view without changing the session's activity order or requiring a live checkout.
    pub async fn set_view(&self, id: &SessionId, view: SessionView) -> Result<Session, String> {
        let (saved, _) = self.receipts.set_chat_view(id, view).await?;
        crate::task::blocking(move || saved.with_checkout()).await
    }

    /// Acknowledge the latest settled outcome without changing the session's activity order.
    /// A turn still running will become unseen when it settles, even if this is called now.
    pub async fn mark_seen(&self, id: &SessionId) -> Result<(), String> {
        let session = store::chat::load(&self.receipts, id).await?;
        if !session.unseen() {
            return Ok(());
        }
        let receipts = self.receipts.clone();
        receipts.mark_chat_seen(id).await?;
        Ok(())
    }

    /// Remove a session from Chat, and its side chats with it.
    pub(crate) async fn remove(&self, id: &SessionId) -> Result<bool, String> {
        let _closed = self.close_session_agent(id).await?;
        let sides = self.side_chats(id).await?;
        if sides.iter().any(|side| self.turn_running(&side.id)) {
            return Err("Stop the side chat's turn first.".into());
        }
        for side in sides {
            self.remove_one(&side.id).await?;
        }
        if !self.receipts.remove_chat(id).await? {
            return Ok(false);
        }
        crate::agent::session::remove(self.owner(), id)?;
        self.changed.notify_waiters();
        Ok(true)
    }

    /// Remove side chat `id`, closing its agent first.
    async fn remove_one(&self, id: &SessionId) -> Result<bool, String> {
        let _closed = self.close_session_agent(id).await?;
        if !self.receipts.remove_chat(id).await? {
            return Ok(false);
        }
        crate::agent::session::remove(self.owner(), id)?;
        Ok(true)
    }

    pub(crate) async fn open_snapshot(&self, id: &SessionId) -> Result<(View, u64), String> {
        let session = store::chat::load(&self.receipts, id).await?;
        let mut session = crate::task::blocking(move || session.with_checkout()).await?;
        let running = session.running;
        let live_config_options = if session.live_config_options.is_empty() {
            session.cached_config_options.clone()
        } else {
            session.live_config_options.clone()
        };
        let live_permissions = store::chat::list_permissions(&self.receipts, id).await?;
        let conversation = Conversation::load(self.owner(), id)?;
        let handoff_from = session.target.as_ref().and_then(|target| {
            let next = configured_engine_label(target, &self.state);
            handoff_from(conversation.as_ref(), &next, || {
                session
                    .previous_engine
                    .as_ref()
                    .filter(|prev| *prev != &next)
                    .cloned()
            })
        });
        let turns = transcript::turns(conversation.as_ref(), running, &live_permissions);
        session.waiting_permission = turns
            .last()
            .is_some_and(|turn| matches!(turn.state, transcript::TurnState::WaitingPermission));
        let cursor = conversation.as_ref().map_or(0, Conversation::cursor);
        Ok((
            View {
                session,
                turns,
                live_config_options,
                handoff_from,
            },
            cursor,
        ))
    }

    /// Save a Chat target for the next turn without adding a message. An accepted turn keeps
    /// the target it started with, even if the user changes the picker while it streams.
    pub async fn set_target(
        &self,
        id: &SessionId,
        selection: ChatTarget,
    ) -> Result<Session, String> {
        let session = self.available(id).await?;
        let selection = self
            .resolve_target(&session.worktree, selection, session.target.as_ref())
            .await?;
        let receipts = self.receipts.clone();
        let (saved, agent_changed) = receipts.set_chat_target(id, selection).await?;
        if agent_changed && let Some(child) = self.pool.take_any(id) {
            let _ = child.terminate().await;
        }

        crate::task::blocking(move || saved.with_checkout()).await
    }

    /// Settle a live agent question once. Answers flow directly to the turn, not its journal.
    pub fn answer_question(
        &self,
        id: &SessionId,
        question: &str,
        answers: Option<Vec<artifactize_chat_client::QuestionAnswer>>,
    ) -> Result<bool, String> {
        let response = self.questions.answer(id, question, answers)?;
        if response {
            self.permission_notify.notify_waiters();
        }
        Ok(response)
    }

    /// Respond to a pending ACP permission card (`PENDING -> SELECTED` in one `IMMEDIATE`
    /// SQLite transaction) and wake any local owning turn immediately.
    pub async fn respond_permission(
        &self,
        id: &SessionId,
        permission_id: &str,
        option_id: &str,
    ) -> Result<bool, String> {
        let updated = self
            .receipts
            .respond_chat_permission(id, permission_id, option_id)
            .await?;
        if updated {
            self.permission_notify.notify_waiters();
        }
        Ok(updated)
    }

    /// Record explicit machine-local Workspace Trust for an ACP agent on the `shown_scope` and
    /// `shown` launcher fingerprint presented to the user. If either the checkout scope or the
    /// executable changed since the prompt was shown, consent is refused (`C-TRUST-BEFORE-WORKTREE`).
    pub async fn trust_workspace(
        &self,
        worktree: &Path,
        agent_id: &AgentId,
        shown_scope: &TrustScope,
        shown: &acp::trust::LauncherFingerprint,
    ) -> Result<TrustRecord, String> {
        let worktree =
            crate::workspace::canonical_target(worktree).map_err(|error| error.to_string())?;
        let state = self.acp_state.clone();
        let agent_id = agent_id.clone();
        let requested_agent = agent_id.clone();
        let (name, scope, fingerprint) = crate::task::blocking(move || {
            let verified = verify_launch(&state, &worktree, &requested_agent)
                .map_err(|error| error.to_string())?;
            Ok::<_, String>(match verified {
                Ok(launch) => (
                    launch.name().to_owned(),
                    launch.scope().clone(),
                    launch.fingerprint().clone(),
                ),
                Err(required) => (required.agent_name, required.scope, required.fingerprint),
            })
        })
        .await??;
        if scope != *shown_scope {
            return Err(format!(
                "The workspace checkout changed after you were asked to trust {}; send the message again to review the new scope.",
                name
            ));
        }
        if fingerprint != *shown {
            return Err(format!(
                "{}'s launcher changed after you were asked to trust it; send the message again to review the new one.",
                name
            ));
        }
        let granted =
            acp::trust::grant_trust(self.acp_state(), None, agent_id, scope, fingerprint).await?;
        self.discovery.invalidate_all();
        Ok(granted)
    }

    /// List all saved machine-local ACP Workspace Trust records.
    pub fn list_trust(&self) -> Result<Vec<TrustRecord>, String> {
        acp::trust::list_trust(self.acp_state(), None)
    }

    /// Revoke a saved Workspace Trust record and terminate any matching warm ACP children.
    pub async fn revoke_trust(
        &self,
        agent_id: &AgentId,
        scope: &TrustScope,
    ) -> Result<bool, String> {
        let removed = acp::trust::revoke_trust(self.acp_state(), None, agent_id, scope).await?;
        if removed {
            self.discovery.invalidate_all();
            // A pending launch must also observe revocation, before or after it parks.
            for warming in self
                .active
                .state
                .lock()
                .expect("Chat active turns lock")
                .warming
                .values()
            {
                warming.cancel.cancel();
            }
            for child in self.pool.take_agent(agent_id.as_str()) {
                self.retire_warm(child).await;
            }
        }
        Ok(removed)
    }

    async fn available(&self, id: &SessionId) -> Result<Session, String> {
        let session = store::chat::load(&self.receipts, id).await?;
        let mut session = crate::task::blocking(move || session.with_checkout()).await?;
        match session.unavailable.take() {
            Some(reason) => Err(reason),
            None => Ok(session),
        }
    }

    /// Start a durable turn and return as soon as it has an accepted user message. The recorder
    /// notifies `SessionInvalidated(id)` as text, tool outcomes, permissions and Run references arrive.
    pub async fn send(
        &self,
        id: &SessionId,
        text: String,
        attachments: Vec<ContentBlock>,
        selection: Option<ChatTarget>,
    ) -> Result<(), SendError> {
        if text.trim().is_empty() || text.len() > PROMPT_BYTES {
            return Err(SendError::Failed(format!(
                "Chat messages must have text and be at most {PROMPT_BYTES} bytes."
            )));
        }
        let inventory = crate::inventory(&self.state);
        let text = inventory.scrub(&text);
        let attachments = acp::engine::accepted_attachments(attachments, &inventory.stream())
            .map_err(SendError::Failed)?;
        let active = self.claim(id)?;
        let chat = self.clone();
        let id = id.clone();
        let (accepted, acknowledgement) = tokio::sync::oneshot::channel();
        // Once queued, the library owns preparation and cleanup independently of the IPC caller.
        self.work.spawn(async move {
            match chat
                .prepare(&id, &text, &attachments, selection, &active.cancel)
                .await
            {
                Ok(prepared) => {
                    let _ = accepted.send(Ok(()));
                    chat.finish(prepared, active).await;
                }
                Err(error) => {
                    drop(active);
                    let _ = accepted.send(Err(error));
                }
            }
        });
        acknowledgement
            .await
            .map_err(|_| SendError::Failed("The queued Chat turn did not start.".into()))?
    }

    /// The summary of session `main`'s conversation a side chat's first message carries, as
    /// a handoff summarizes it; none while it has no turn to summarize.
    fn side_summary(
        &self,
        main: &SessionId,
        worktree: &Path,
    ) -> Result<Option<ContentBlock>, SendError> {
        let summarized: artifactize_chat_client::SessionId =
            main.as_str().parse().map_err(SendError::Failed)?;
        let conversation = Conversation::load(self.owner(), main)?;
        let turns = transcript::turns(conversation.as_ref(), false, &[]);
        Ok(
            acp::handoff::build_handoff(&turns, None, worktree).map(|text| {
                ContentBlock::Resource {
                    uri: artifactize_chat_client::side_summary_uri(&summarized),
                    mime_type: Some("text/plain".into()),
                    text: Some(text),
                    blob: None,
                    truncated: false,
                }
            }),
        )
    }

    async fn prepare(
        &self,
        id: &SessionId,
        text: &str,
        attachments: &[ContentBlock],
        selection: Option<ChatTarget>,
        cancel: &CancellationToken,
    ) -> Result<Prepared, SendError> {
        let warming = self
            .active
            .state
            .lock()
            .expect("Chat active turns lock")
            .warming
            .get(id)
            .map(|warming| warming.done.clone());
        if selection.is_none()
            && let Some(mut warming) = warming
        {
            tokio::select! {
                _ = cancel.cancelled() => return Err(SendError::Failed("Chat stopped before accepting the turn.".into())),
                _ = warming.changed() => {}
            }
        }
        // Waiting for an updater is not a running turn. Obtain access before the SQLite
        // owner becomes visible, then check a saved choice again in the claiming transaction.
        let target = match selection.clone() {
            Some(selection) => Some(selection.current()),
            None => self.receipts.chat_target(id).await?,
        };
        let agent = target.as_ref().and_then(ChatTarget::agent_id);
        let agent_access = match agent {
            Some(agent) => tokio::select! {
                _ = cancel.cancelled() => return Err(SendError::Failed("Chat stopped before accepting the turn.".into())),
                access = self.agent_read(agent) => access,
            },
            None => None,
        };
        let saved_agent = selection.is_none().then(|| agent.cloned());
        let owner = store::chat::Owner::current()?;
        let receipts = self.receipts.clone();
        let prepared = async {
            // Claim and read the checkout in one transaction. If a move won the race, this
            // turn starts on the newly saved workspace, never the stale path read above.
            let session = receipts.claim_chat(id, &owner, saved_agent).await?;
            if self.record_owner(id, owner.token.clone()) {
                receipts
                    .stop_chat_by_token(id, &owner.token)
                    .await
                    .map_err(SendError::Failed)?;
            }
            let prepared = async {
                let mut session = crate::task::blocking(move || session.with_checkout()).await?;
                if let Some(reason) = session.unavailable.take() {
                    return Err(SendError::Failed(reason));
                }
                crate::workspace::check_state(&self.state, &session.worktree)
                    .map_err(SendError::Failed)?;
                let previous_target = session.target.clone();
                let explicit_selection = if let Some(selection) = selection {
                    Some(tokio::select! {
                        _ = cancel.cancelled() => return Err(SendError::Failed("Chat stopped before accepting the turn.".into())),
                        resolved = self.resolve_target(&session.worktree, selection, previous_target.as_ref()) => resolved?,
                    })
                } else {
                    None
                };
                let effective_target = explicit_selection
                    .clone()
                    .or(previous_target.clone())
                    .ok_or(SendError::NoModel)?;

                // Validate target and enforce Workspace Trust BEFORE recording Kind::Send into JSONL.
                let conversation = Conversation::load(self.owner(), id)?;
                let send = conversation.as_ref().map(Conversation::sends).unwrap_or(0) + 1;
                let mut history = conversation
                    .as_ref()
                    .map(Conversation::history)
                    .transpose()?
                    .unwrap_or_default();
                if let Some(conversation) = &conversation {
                    history.extend(conversation.late_task_results());
                }

                let effective_engine_label =
                    configured_engine_label(&effective_target, &self.state);
                let engine = match &effective_target {
                    ChatTarget::LegacyClaudeAgent { .. } => {
                        return Err(SendError::LegacyRetired(
                            "Legacy claude-agent Chat execution has been retired. Switch this session to Claude ACP or a direct API provider to continue."
                                .into(),
                        ));
                    }
                    ChatTarget::Direct {
                        backend,
                        model,
                        effort,
                    } => {
                        let engine_label = effective_engine_label.clone();
                        let previous_label =
                            handoff_from(conversation.as_ref(), &engine_label, || {
                                session
                                    .previous_engine
                                    .as_ref()
                                    .filter(|prev| *prev != &engine_label)
                                    .cloned()
                                    .or_else(|| {
                                        previous_target
                                            .as_ref()
                                            .map(|prev| {
                                                configured_engine_label(prev, &self.state)
                                            })
                                            .filter(|prev| prev != &engine_label)
                                    })
                                    .or_else(|| {
                                        session
                                            .acp_binding
                                            .as_ref()
                                            .map(|b| format!("ACP ({})", b.agent_id))
                                    })
                            });
                        let prior_turns_count =
                            conversation.as_ref().map(Conversation::sends).unwrap_or(0);
                        ChatEngine::Direct {
                            selection: DirectSelection {
                                backend: backend.clone(),
                                model: model.clone(),
                                effort: effort.clone(),
                            },
                            engine_label,
                            previous_engine_label: previous_label,
                            prior_turns_count,
                        }
                    }
                    ChatTarget::Acp { agent, config } => {
                        let state = self.acp_state.clone();
                        let worktree = session.worktree.clone();
                        let agent_id = agent.clone();
                        let trust_result = crate::task::blocking(move || {
                            verify_launch(&state, &worktree, &agent_id)
                                .map_err(|error| error.to_string())
                        })
                        .await
                        .map_err(SendError::Failed)?
                        .map_err(SendError::Failed)?;
                        let launch = match trust_result {
                            Ok(launch) => launch,
                            Err(requirement) => {
                                return Err(SendError::TrustRequired(Box::new(requirement)));
                            }
                        };
                        let prior_turns = transcript::turns(conversation.as_ref(), false, &[]);
                        let last_outcome = conversation.as_ref().and_then(transcript::last_outcome);
                        let next_engine_label = effective_engine_label.clone();
                        let previous_engine_label = handoff_from(
                            conversation.as_ref(),
                            &next_engine_label,
                            || {
                                session
                                    .previous_engine
                                    .as_ref()
                                    .filter(|prev| *prev != &next_engine_label)
                                    .cloned()
                                    .or_else(|| {
                                        previous_engine_label(
                                            previous_target.as_ref(),
                                            session.acp_binding.as_ref(),
                                            session.legacy_migration_notice,
                                            agent,
                                            &self.state,
                                        )
                                    })
                            },
                        );
                        ChatEngine::Acp {
                            config: config.clone(),
                            launch: Box::new(launch),
                            previous_engine_label,
                            prior_turns,
                            last_outcome,
                        }
                    }
                };

                let (plugins, mcp) = self.project_mcp(&session.worktree, session.repository.as_ref()).await.map_err(SendError::Failed)?;
                let mcp_secrets = mcp.secrets();
                // Global provider keys were checked at admission. A verified ACP launch also
                // knows the credentials private to that agent. Use the same scrubbed text in
                // the title, durable user event, history, and eventual agent prompt.
                // A side chat's first message starts with a summary of its session's
                // conversation, the summary a handoff carries, as an embedded text resource.
                let seed = match &session.side_of {
                    Some(main) if send == 1 => self.side_summary(main, &session.worktree)?,
                    _ => None,
                };
                let (text, attachments) = match &engine {
                    ChatEngine::Acp { launch, .. } => {
                        let mut inventory = crate::inventory(&self.state);
                        inventory.merge(mcp_secrets.clone());
                        let attached = acp::engine::accepted_attachments(
                            seed.into_iter().chain(attachments.iter().cloned()).collect(),
                            &launch.redactor(&inventory),
                        ).map_err(SendError::Failed)?;
                        (launch.scrub_text(&inventory, text), attached)
                    }
                    _ if seed.is_some() => {
                        return Err(SendError::Failed(
                            "A side chat runs on an agent; an API provider's model takes no summary."
                                .into(),
                        ));
                    }
                    _ if attachments.is_empty() => (mcp_secrets.scrub(text), Vec::new()),
                    _ => {
                        return Err(SendError::Failed(
                            "Images, files and links can be sent to an agent only; this model takes text."
                                .into(),
                        ));
                    }
                };
                if cancel.is_cancelled() {
                    return Err(SendError::Failed(
                        "Chat stopped before accepting the turn.".into(),
                    ));
                }
                // The inventory withholds text if its credential source could not be opened.
                if text.trim().is_empty() {
                    return Err(SendError::Failed("Chat could not safely read the message text.".into()));
                }

                if send == 1 {
                    session.title = text
                        .lines()
                        .find_map(|line| {
                            let line = line.trim();
                            (!line.is_empty()).then(|| line.chars().take(TITLE_CHARS).collect())
                        })
                        .expect("nonblank prompt contains a title");
                }
                let mut recorder = Recorder::chat(self.owner(), id, send)?;
                recorder.observe(self.changed.clone());
                recorder.include_inventory(mcp_secrets.clone());
                recorder.event(Kind::Send(Send {
                    text: Some(text.clone()),
                    engine: Some(effective_engine_label),
                    attachments: attachments.clone(),
                    ..Send::default()
                }));
                let prompt = rig_core::message::Message::user(text.clone());
                recorder.message(1, &prompt, false);
                recorder.check_saved()?;
                session.updated_at = crate::broker::now();
                session.activity = Some(Activity {
                    outcome: Outcome::Running,
                    unseen: false,
                });
                let (_target, acp_binding) = receipts
                    .accept_chat(&session, Some(effective_target))
                    .await?;
                Ok::<_, SendError>((
                    session,
                    recorder,
                    send,
                    history,
                    engine,
                    acp_binding,
                    agent_access,
                    attachments,
                    text,
                    (plugins, mcp),
                    mcp_secrets,
                ))
            }
            .await;
            if prepared.is_err() {
                let _ = receipts.finish_chat(id, &owner, None, None).await;
            }
            prepared
        }
        .await;
        let (
            session,
            recorder,
            send,
            history,
            engine,
            acp_binding,
            agent_access,
            attachments,
            text,
            project_mcp,
            mcp_secrets,
        ) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                return Err(error);
            }
        };
        Ok(Prepared {
            session,
            send,
            text,
            attachments,
            engine,
            acp_binding,
            receipts,
            owner,
            recorder,
            history,
            agent_access,
            project_mcp,
            mcp_secrets,
        })
    }

    async fn finish(&self, prepared: Prepared, active: Active) {
        let Prepared {
            mut session,
            send,
            text,
            attachments,
            engine,
            acp_binding,
            receipts,
            owner,
            mut recorder,
            history,
            agent_access: _agent_access,
            project_mcp: (plugin_definitions, session_mcp),
            mcp_secrets,
        } = prepared;
        let plugin_turn = self.plugin_turn(&session.id, &session.worktree, send, mcp_secrets);
        let mut settled_acp: Option<(u64, Option<usize>, Option<WarmOwner>)> = None;
        let mut park_reaper = false;
        let result = {
            let mut inventory = crate::inventory(&self.state);
            inventory.merge(plugin_turn.mcp_secrets.clone());
            let skills = crate::plugins::Skills::new(&plugin_definitions);
            let tools = tools::Tools::new(&session.worktree, &plugin_turn.owner, &inventory)
                .guard_checkout(session.repository.as_ref());
            match engine {
                ChatEngine::Direct {
                    selection,
                    engine_label,
                    previous_engine_label,
                    prior_turns_count,
                } => {
                    if let Some(prev_label) = previous_engine_label
                        && prior_turns_count > 0
                    {
                        recorder.event(Kind::Handoff(crate::agent::session::HandoffEvent {
                                from: prev_label,
                                to: engine_label.clone(),
                                summary: format!(
                                    "Continued conversation in {engine_label} carrying {prior_turns_count} prior turn(s)."
                                ),
                            }));
                    }
                    let plugins =
                        crate::plugins::Catalog::connect(&plugin_turn, &plugin_definitions).await;
                    let skill_index = skills.index(&inventory);
                    let turn = agent::chat_turn(
                        &selection,
                        &self.state,
                        &tools,
                        (&plugins, &plugin_turn, &skills),
                        agent::ChatPrompt::new(
                            history,
                            text,
                            session.moved_from.as_deref(),
                            &session.worktree,
                            &skill_index,
                        ),
                        &mut recorder,
                        &active.cancel,
                    );
                    let requested = async {
                        let mut check = tokio::time::interval(STOP_CHECK);
                        check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                        loop {
                            check.tick().await;
                            if receipts.chat_stop_requested(&session.id, &owner).await == Ok(true) {
                                active.cancel.cancel();
                                break;
                            }
                        }
                    };
                    tokio::pin!(turn);
                    tokio::select! {
                        answer = &mut turn => answer,
                        () = requested => turn.await,
                    }
                }
                ChatEngine::Acp {
                    config,
                    launch,
                    previous_engine_label,
                    prior_turns,
                    last_outcome,
                } => {
                    let identity = session.repository.clone().unwrap_or_default();
                    let outcome = acp::engine::run_turn(
                        AcpTurnInput {
                            session_id: &session.id,
                            worktree: &session.worktree,
                            identity: &identity,
                            moved_from: session.moved_from.as_deref(),
                            send,
                            prior_turns: &prior_turns,
                            last_outcome,
                            previous_engine_label: previous_engine_label.as_deref(),
                            user_text: &text,
                            attachments: &attachments,
                            requested_config: &config,
                            binding: acp_binding,
                            launch: *launch,
                            state: &self.state,
                            plugin_turn: &plugin_turn,
                            plugins: &plugin_definitions,
                            mcp: &session_mcp,
                            skills: &skills,
                            receipts: &receipts,
                            owner: &owner,
                            pool: &self.pool,
                            permission_notify: &self.permission_notify,
                            questions: &self.questions,
                            turn_cancel: &active.cancel,
                        },
                        &mut recorder,
                    )
                    .await;
                    // Only a quiescent session counts as settled for `session/load`.
                    let completed_send =
                        (outcome.result.is_ok() && outcome.resumable).then_some(send);
                    if outcome.warm_owner.is_some() {
                        park_reaper = true;
                    }
                    settled_acp = Some((outcome.generation, completed_send, outcome.warm_owner));
                    outcome.result
                }
            }
        };
        let answer = match result {
            Ok(text) => Answer::Completed(text),
            Err(failure) => Answer::Failed {
                code: Some(failure.code),
                message: Some(failure.message),
            },
        };
        session.activity = Some(Activity {
            outcome: transcript::outcome(&answer),
            unseen: true,
        });
        session.updated_at = crate::broker::now().max(session.updated_at);
        recorder.event(Kind::Answer(answer));
        let flushed = recorder.check_saved().is_ok();
        let settled_acp = if flushed {
            settled_acp
        } else {
            settled_acp.map(|(generation, _, warm_owner)| (generation, None, warm_owner))
        };
        // Publish the settled outcome, release ownership, and advance ACP settled_send together.
        let _ = receipts
            .finish_chat(&session.id, &owner, Some(&session), settled_acp)
            .await;
        if park_reaper {
            self.schedule_idle_reaper(IDLE_TTL);
        }
        drop(active);
        recorder.notify();
    }

    async fn project_mcp(
        &self,
        worktree: &Path,
        checkout: Option<&repository::Identity>,
    ) -> Result<
        (
            Vec<artifactize_chat_client::settings::Plugin>,
            store::mcp::SessionMcp,
        ),
        String,
    > {
        let configured = crate::plugins::load(self.owner())?;
        let settings = self
            .receipts
            .mcp_for_project(
                worktree,
                checkout.unwrap_or(&repository::Identity::default()),
            )
            .await?;
        // A disabled plugin still owns its name: a configured plugin can't be replaced by
        // a user MCP server that happens to use the same label.
        let plugins = configured
            .iter()
            .filter(|plugin| settings.plugin_enabled(&plugin.name))
            .cloned()
            .collect();
        let mcp = settings.select(&configured);
        Ok((plugins, mcp))
    }

    fn plugin_turn(
        &self,
        session: &SessionId,
        workspace: &Path,
        send: usize,
        mcp_secrets: artifactize_provider::secret::Inventory,
    ) -> crate::plugins::Turn {
        crate::plugins::Turn {
            owner: self.owner().clone(),
            state: self.state.clone(),
            workspace: workspace.to_owned(),
            session: session.clone(),
            send,
            change: self.changed.clone(),
            active: self.work.clone(),
            shutdown: self.shutdown.clone(),
            mcp_secrets,
        }
    }

    async fn retire_warm(&self, child: WarmChild) {
        let session_id = child.session_id.clone();
        let generation = child.generation;
        let resumable = child.resumable();
        let _ = child.terminate().await;
        if let Ok(owner) = WarmOwner::current() {
            if resumable {
                let _ = self
                    .receipts
                    .clear_acp_warm_owner(&session_id, generation, owner)
                    .await;
            } else {
                let _ = self
                    .receipts
                    .invalidate_acp_generation(&session_id, generation, owner)
                    .await;
            }
        }
    }

    fn schedule_idle_reaper(&self, delay: Duration) {
        let chat = self.clone();
        self.work.spawn(async move {
            tokio::select! {
                _ = chat.shutdown.cancelled() => return,
                _ = tokio::time::sleep(delay + IDLE_REAP_MARGIN) => {}
            }
            for child in chat.pool.take_expired() {
                chat.retire_warm(child).await;
            }
        });
    }

    /// Stop the active turn, and settle its pending permissions.
    /// Always commits the SQLite Stop transaction (`stop_requested = true` + permission
    /// cancellation) BEFORE firing the in-memory CancellationToken.
    pub async fn stop(&self, id: &SessionId) -> Result<bool, String> {
        // Under the lock that publishes ownership: a turn not yet owned in SQLite is marked, and
        // commits this Stop itself as it takes ownership.
        let local = self
            .active
            .state
            .lock()
            .expect("Chat active turns lock")
            .turns
            .get_mut(id)
            .map(|entry| {
                entry.stopped |= entry.owner_token.is_none();
                entry.clone()
            });
        if let Some(entry) = local {
            if let Some(token) = &entry.owner_token {
                let receipts = self.receipts.clone();
                receipts.stop_chat_by_token(id, token).await?;
            } else if let Some(owner) = store::chat::turn_owner(&self.receipts, id).await? {
                // Another process may currently hold SQLite ownership while this local send is
                // still preparing: commit SQLite Stop and cancel its permissions too
                // (`C-ONE-TURN-OWNERSHIP`).
                let session = store::chat::load(&self.receipts, id).await?;
                let _ = self.stop_exact(&session, owner).await?;
            }
            self.permission_notify.notify_waiters();
            entry.cancel.cancel();

            return Ok(true);
        }
        let Some(owner) = store::chat::turn_owner(&self.receipts, id).await? else {
            return Ok(false);
        };
        let session = store::chat::load(&self.receipts, id).await?;
        self.stop_exact(&session, owner).await
    }

    /// The desktop's quit prompt names every running Chat. Deliver the same Stop to those
    /// turns even when another process owns them, before the desktop window closes.
    pub async fn stop_running(&self) -> Result<(), StopRunningError> {
        // Under the lock that publishes ownership: a turn not yet owned in SQLite is marked, and
        // commits this Stop itself as it takes ownership (`record_owner`).
        let local: Vec<(SessionId, ActiveEntry)> = {
            let mut active = self.active.state.lock().expect("Chat active turns lock");
            active
                .turns
                .iter_mut()
                .map(|(id, entry)| {
                    entry.stopped |= entry.owner_token.is_none();
                    (id.clone(), entry.clone())
                })
                .collect()
        };
        let mut failed = Vec::new();
        // Turns stopped here through their exact `(session_id, owner_token)` CAS; the sweep below
        // skips only rows whose exact token was matched and updated. A turn whose token matched no
        // row (e.g. replaced by a newer turn in the same process) is still caught by the sweep.
        let mut stopped_tokens = std::collections::BTreeSet::new();
        for (id, entry) in local {
            if let Some(token) = &entry.owner_token {
                match self.receipts.stop_chat_by_token(&id, token).await {
                    Ok(matched) => {
                        entry.cancel.cancel();
                        if matched {
                            stopped_tokens.insert((id.clone(), token.clone()));
                        }
                    }
                    Err(error) => failed.push(format!("{id}: {error}")),
                }
            } else {
                entry.cancel.cancel();
            }
        }
        self.permission_notify.notify_waiters();
        let turns = store::chat::active_turns(&self.receipts, true)
            .await
            .map_err(StopRunningError::Unreadable)?;
        for (session, owner) in turns {
            if owner.in_current_process()
                && stopped_tokens.contains(&(session.id.clone(), owner.token.clone()))
            {
                continue;
            }
            if let Err(error) = self.stop_exact(&session, owner).await {
                failed.push(format!("{}: {error}", session.id));
            }
        }
        if failed.is_empty() {
            Ok(())
        } else {
            Err(StopRunningError::Turns(failed))
        }
    }

    async fn stop_exact(
        &self,
        session: &Session,
        owner: store::chat::Owner,
    ) -> Result<bool, String> {
        self.receipts.stop_chat(&session.id, owner).await
    }

    async fn resolve_target(
        &self,
        worktree: &Path,
        selection: ChatTarget,
        previous: Option<&ChatTarget>,
    ) -> Result<ChatTarget, String> {
        if let ChatTarget::Direct {
            backend:
                DirectBackend::Builtin {
                    provider: HttpProvider::Codex,
                },
            ..
        } = selection
        {
            return Err(
                "Codex runs Chat as an agent over ACP; choose Codex among the agents.".into(),
            );
        }
        match selection.current() {
            ChatTarget::LegacyClaudeAgent { .. } => Err(
                "Legacy claude-agent Chat execution has been retired. Choose an ACP Chat agent or a direct API provider."
                    .into(),
            ),
            ChatTarget::Direct {
                backend,
                model,
                effort,
            } => {
                let prev = match previous {
                    Some(ChatTarget::Direct {
                        backend,
                        model,
                        effort,
                    }) => Some(DirectSelection {
                        backend: backend.clone(),
                        model: model.clone(),
                        effort: effort.clone(),
                    }),
                    _ => None,
                };
                let resolved = self
                    .resolve_direct(
                        worktree,
                        DirectSelection {
                            backend,
                            model,
                            effort,
                        },
                        prev.as_ref(),
                    )
                    .await?;
                Ok(ChatTarget::direct(resolved))
            }
            ChatTarget::Acp { agent, mut config } => {
                let spec = catalog::resolve_spec(&agent, self.acp_state(), Some(worktree))?;
                // Preserve each ACP option's category when saved so an agent later re-advertising
                // a former mode option ID as non-mode can never silently downgrade it
                // (`C-NO-SILENT-REGRESSION`). Never fill a missing category from a live probe.
                if config.iter().any(|selection| selection.category.is_none()) {
                    let prev_config = match previous {
                        Some(ChatTarget::Acp {
                            agent: prev_agent,
                            config,
                        }) if prev_agent == &agent => Some(config.as_slice()),
                        _ => None,
                    };
                    for selection in &mut config {
                        if selection.category.is_none()
                            && let Some(prev) = prev_config
                        {
                            selection.category = prev
                                .iter()
                                .find(|item| item.id == selection.id)
                                .and_then(|item| item.category);
                        }
                        if selection.category.is_none() {
                            selection.category = match selection.id.as_str() {
                                "model" => Some(ConfigCategory::Model),
                                "mode" => Some(ConfigCategory::Mode),
                                "thought_level" | "thinking" | "thinking_level" | "effort" => {
                                    Some(ConfigCategory::ThoughtLevel)
                                }
                                _ => None,
                            };
                        }
                    }
                    if let Some(missing) = config.iter().find(|selection| selection.category.is_none())
                    {
                        return Err(format!(
                            "Option {:?} on {} must specify its category; choose the agent's options again.",
                            missing.id, spec.name
                        ));
                    }
                }
                Ok(ChatTarget::Acp { agent, config })
            }
        }
    }

    async fn resolve_direct(
        &self,
        _worktree: &Path,
        mut selection: DirectSelection,
        previous: Option<&DirectSelection>,
    ) -> Result<DirectSelection, String> {
        let listing = llm::models(&selection.backend, &self.state).await?;
        let model = listing
            .into_iter()
            .find(|model| model.slug == selection.model)
            .ok_or_else(|| {
                format!(
                    "{} does not list model {}.",
                    selection.backend, selection.model
                )
            })?;
        if let Some(effort) = &selection.effort {
            if !model.efforts.contains(effort) {
                let allowed = if model.efforts.is_empty() {
                    "none".to_owned()
                } else {
                    model.efforts.join(", ")
                };
                return Err(format!(
                    "{} model {} does not offer effort {effort:?}. Available efforts: {allowed}.",
                    selection.backend, selection.model
                ));
            }
        } else {
            selection.effort = previous
                .and_then(|previous| previous.effort.as_ref())
                .filter(|effort| model.efforts.contains(effort))
                .cloned()
                .or(model.default_effort);
        }
        Ok(selection)
    }

    fn claim(&self, id: &SessionId) -> Result<Active, String> {
        let mut active = self.active.state.lock().expect("Chat active turns lock");
        if active.closed {
            return Err("Chat is closing.".into());
        }
        if active.closing_agent.contains(id) {
            return Err("This Chat session is closing its agent.".into());
        }
        match active.turns.entry(id.clone()) {
            Slot::Occupied(_) => Err("This Chat session already has an active turn.".into()),
            Slot::Vacant(entry) => {
                let cancel = CancellationToken::new();
                entry.insert(ActiveEntry {
                    cancel: cancel.clone(),
                    owner_token: None,
                    stopped: false,
                });
                Ok(Active {
                    chat: self.clone(),
                    id: id.clone(),
                    cancel,
                })
            }
        }
    }

    /// Publish the turn's SQLite ownership; true when a Stop came before it, which the turn then
    /// commits durably itself.
    fn record_owner(&self, id: &SessionId, token: String) -> bool {
        self.active
            .state
            .lock()
            .expect("Chat active turns lock")
            .turns
            .get_mut(id)
            .is_some_and(|entry| {
                entry.owner_token = Some(token);
                entry.stopped
            })
    }
}

fn default_config_selections(options: &[ConfigOption]) -> Vec<ConfigSelection> {
    options
        .iter()
        // A cached catalogue may come from a different session. Only an explicit choice
        // or the previously chosen target can carry its approval mode into this Chat.
        .filter(|opt| {
            matches!(
                opt.category,
                ConfigCategory::Model | ConfigCategory::ThoughtLevel
            ) && !opt.current_value.is_empty()
        })
        .map(|opt| ConfigSelection {
            id: opt.id.clone(),
            value: opt.current_value.clone(),
            category: Some(opt.category),
        })
        .collect()
}

/// The engine a turn on `next` hands off from: the one the conversation's last active turn ran on,
/// as its send recorded it, when that differs. A turn that failed before the new engine produced
/// any Handoff, output, tool call, or completion does not count as having transitioned the
/// conversation, so a retry still surfaces the handoff (`C-NO-SILENT-REGRESSION`).
fn handoff_from(
    conversation: Option<&Conversation>,
    next: &str,
    unrecorded: impl FnOnce() -> Option<String>,
) -> Option<String> {
    let mut last_active: Option<Option<String>> = None;
    let mut current_send: Option<Option<String>> = None;
    let mut current_ran = false;
    if let Some(conversation) = conversation {
        for event in conversation.events() {
            match &event.kind {
                Kind::Send(send) => {
                    if current_ran && let Some(engine) = current_send.take() {
                        last_active = Some(engine);
                    }
                    current_send = Some(send.engine.clone());
                    current_ran = false;
                }
                Kind::Handoff(_)
                | Kind::Delivery(_)
                | Kind::AcpToolCall(_)
                | Kind::Answer(Answer::Completed(_)) => {
                    current_ran = true;
                }
                Kind::Message(message)
                    if matches!(
                        message.message(),
                        rig_core::message::Message::Assistant { .. }
                    ) =>
                {
                    current_ran = true;
                }
                _ => {}
            }
        }
        if current_ran && let Some(engine) = current_send {
            last_active = Some(engine);
        }
    }
    match last_active {
        Some(Some(last)) => (last != next).then_some(last),
        Some(None) | None => unrecorded(),
    }
}

fn catalog_target(agent: AgentId, availability: &AgentAvailability) -> Option<ChatTarget> {
    let AgentAvailability::Ready { config_options, .. } = availability else {
        return None;
    };
    Some(ChatTarget::Acp {
        agent,
        config: default_config_selections(config_options),
    })
}

fn previous_engine_label(
    previous_target: Option<&ChatTarget>,
    binding: Option<&AcpBinding>,
    legacy_migration_notice: bool,
    next_agent: &AgentId,
    state: &Path,
) -> Option<String> {
    if let Some(prev) = previous_target {
        match prev {
            ChatTarget::Acp { agent, .. } if agent == next_agent => {
                if legacy_migration_notice && binding.is_none() {
                    return Some("Legacy Antigravity".into());
                }
            }
            other => return Some(configured_engine_label(other, state)),
        }
    }
    if let Some(binding) = binding
        && &binding.agent_id != next_agent
    {
        return Some(format!("ACP ({})", binding.agent_id));
    }
    None
}

struct Prepared {
    session: Session,
    send: usize,
    /// The canonical user text, scrubbed for this target before acceptance or prompt delivery.
    text: String,
    /// What the user attached, as the agent's turn may send it.
    attachments: Vec<ContentBlock>,
    engine: ChatEngine,
    acp_binding: Option<AcpBinding>,
    receipts: Receipts,
    owner: store::chat::Owner,
    recorder: Recorder,
    history: Vec<rig_core::message::Message>,
    agent_access: Option<tokio::sync::OwnedRwLockReadGuard<()>>,
    project_mcp: (
        Vec<artifactize_chat_client::settings::Plugin>,
        store::mcp::SessionMcp,
    ),
    mcp_secrets: artifactize_provider::secret::Inventory,
}

struct Active {
    chat: Chat,
    id: SessionId,
    cancel: CancellationToken,
}

impl Drop for Active {
    fn drop(&mut self) {
        self.chat
            .active
            .state
            .lock()
            .expect("Chat active turns lock")
            .turns
            .remove(&self.id);
    }
}

#[cfg(test)]
mod tests;
