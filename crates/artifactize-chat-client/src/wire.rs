//! Framed request and reply exchange shared only with the daemon.
use crate::{mcp, model::*, settings::*};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{io, path::PathBuf};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The newest client/daemon protocol revision this side speaks. Bump it for a change a peer of
/// the revision before would misread or silently drop, and keep speaking the older ones it can.
pub const REVISION: u16 = SIDE_REVISION;
/// The first revision supporting managed MCP servers.
pub(crate) const MCP_REVISION: u16 = 6;
/// The first revision that opens a folder as a project: an older daemon has no such request.
/// Revisions 7 and 8 are taken by changes made beside this one.
pub(crate) const PROJECTS_REVISION: u16 = 9;
/// The oldest revision this side still speaks.
pub const MINIMUM_REVISION: u16 = 1;
/// The first revision supporting inline questions.
pub const QUESTIONS_REVISION: u16 = 2;
/// The first revision whose `Send` carries attachments: both 1 and 2 would drop them.
pub const ATTACHMENTS_REVISION: u16 = 3;
/// The first revision that renames, pins and archives a session: an older daemon has no such
/// requests.
pub const SHELF_REVISION: u16 = 5;
/// The first revision that reads a tool call's or a permission's `switchMode` kind; an older
/// client could not decode it, so it reads such a kind as `other`.
pub const SWITCH_MODE_REVISION: u16 = 10;
/// The first revision that sums what agents reported they cost: 1 to 10 cannot read the request.
pub const USAGE_REVISION: u16 = 11;
/// The first revision with side chats: a session of its own linked to another, left out of the
/// session list. An older daemon has no such requests.
pub const SIDE_REVISION: u16 = 12;

/// The newest revision a peer speaking `minimum..=maximum` and this side both speak.
pub fn agreed(minimum: u16, maximum: u16) -> Option<u16> {
    let newest = maximum.min(REVISION);
    (newest >= minimum.max(MINIMUM_REVISION)).then_some(newest)
}
/// The first revision supporting cached catalogues and Chat preparation.
const CHAT_PREPARATION_REVISION: u16 = 4;

/// Bound allocation on each frame. A full replay is sent in separately paged frames.
const FRAME_LIMIT: u32 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Hello {
    pub minimum: u16,
    pub maximum: u16,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Welcome {
    pub minimum: u16,
    pub maximum: u16,
    pub revision: Option<u16>,
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "operation",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Request {
    Projects {
        #[serde(with = "crate::platform::path_serde::option")]
        launch: Option<PathBuf>,
    },
    /// Keep a folder as a project, listed from then on with its checkout's branches even before
    /// it has a session. A folder inside a Git checkout opens that checkout.
    OpenProject {
        #[serde(with = "crate::platform::path_serde")]
        folder: PathBuf,
    },
    Sessions {
        #[serde(with = "crate::platform::path_serde::option")]
        worktree: Option<PathBuf>,
        /// Words a session's name, project or branch holds, and `is:pinned` or `is:archived`.
        /// Without `is:archived`, archived sessions are left out.
        query: Option<String>,
        /// List archived sessions too, as a lookup across every session needs.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        with_archived: bool,
    },
    AgentSessions {
        #[serde(with = "crate::platform::path_serde")]
        workspace: PathBuf,
    },
    OpenAgentSession {
        #[serde(with = "crate::platform::path_serde")]
        workspace: PathBuf,
        agent: AgentId,
        id: SessionId,
    },
    Create {
        #[serde(with = "crate::platform::path_serde")]
        workspace: PathBuf,
        branch: Option<Place>,
        target: Option<Target>,
    },
    CreateDefault {
        #[serde(with = "crate::platform::path_serde")]
        workspace: PathBuf,
        branch: Option<Place>,
    },
    Prespawn {
        id: SessionId,
    },
    CachedAgentCatalogues,
    McpSettings {
        plugin: mcp::Name,
        project: Option<mcp::AbsolutePath>,
    },
    McpAdd {
        server: mcp::Edit,
    },
    McpEdit {
        name: mcp::Name,
        server: mcp::Edit,
    },
    McpRemove {
        name: mcp::Name,
    },
    McpSetEnabled {
        name: mcp::Name,
        enabled: bool,
    },
    McpSetPluginEnabled {
        name: mcp::Name,
        project: Option<mcp::AbsolutePath>,
        enabled: Option<bool>,
    },
    Move {
        id: SessionId,
        #[serde(with = "crate::platform::path_serde")]
        workspace: PathBuf,
    },
    Remove {
        id: SessionId,
    },
    /// Name a session; `None` or a blank name gives it back the title its agent gave it.
    Rename {
        id: SessionId,
        name: Option<String>,
    },
    /// Pin, unpin, archive or unarchive a session. Archiving closes its agent's session.
    Shelve {
        id: SessionId,
        shelf: Shelf,
    },
    /// Start a side chat of session `id`: a new session on its checkout with its target, whose
    /// first message carries a summary of `id`'s conversation and whose turns stay its own.
    CreateSide {
        id: SessionId,
    },
    /// Session `id`'s side chats, newest first.
    SideChats {
        id: SessionId,
    },
    Choose {
        id: SessionId,
        target: Target,
    },
    DefaultTarget {
        #[serde(with = "crate::platform::path_serde")]
        workspace: PathBuf,
        branch: Option<Place>,
    },
    SetView {
        id: SessionId,
        view: SessionView,
    },
    MarkSeen {
        id: SessionId,
    },
    Latest {
        branch: Place,
    },
    UnavailableCheckout {
        #[serde(with = "crate::platform::path_serde")]
        workspace: PathBuf,
    },
    Workspace {
        branch: Place,
    },
    Read {
        id: SessionId,
    },
    Attach {
        id: SessionId,
    },
    Send {
        id: SessionId,
        text: String,
        target: Option<Target>,
        /// Images, files and links sent with the text, in order.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<ContentBlock>,
    },
    Stop {
        id: SessionId,
    },
    StopAll,
    Permission {
        id: SessionId,
        request: String,
        choice: String,
    },
    AnswerQuestion {
        id: SessionId,
        request: String,
        /// None cancels the question without stopping the turn.
        answers: Option<Vec<QuestionAnswer>>,
    },
    Catalog,
    Probe {
        agent: AgentId,
        refresh: bool,
    },
    AgentSave {
        agent: Box<CustomAgent>,
        secrets: std::collections::BTreeMap<String, String>,
        remove_secrets: Vec<String>,
    },
    AgentRemove {
        agent: AgentId,
    },
    Registry,
    Install {
        spec: Box<RegistryInstallSpec>,
    },
    TrustList,
    TrustCheck {
        agent: AgentId,
        #[serde(with = "crate::platform::path_serde")]
        workspace: PathBuf,
    },
    TrustGrant {
        agent: AgentId,
        #[serde(with = "crate::platform::path_serde")]
        workspace: PathBuf,
        scope: TrustScope,
        fingerprint: LauncherFingerprint,
    },
    TrustRevoke {
        agent: AgentId,
        scope: TrustScope,
    },
    /// Update a built-in CLI and read the installed version after it exits.
    UpdateAgent {
        agent: AgentId,
        #[serde(default, with = "crate::platform::path_serde::option")]
        repo: Option<PathBuf>,
    },
    /// A built-in agent's CLI sign-in, as the CLI reports it.
    SignInStatus {
        agent: AgentId,
        /// The workspace the sign-in is read for: a CLI found inside it never runs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<PathBuf>,
    },
    SignOut {
        agent: AgentId,
        /// The workspace the sign-in is read for: a CLI found inside it never runs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<PathBuf>,
    },
    SignInStart {
        agent: AgentId,
        /// The workspace the sign-in is read for: a CLI found inside it never runs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<PathBuf>,
        /// The ACP sign-in method a Registry or custom agent advertised; a built-in agent
        /// signs in with its own CLI and takes none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        method: Option<String>,
    },
    SignInState {
        id: String,
    },
    SignInPaste {
        id: String,
        code: String,
    },
    SignInCancel {
        id: String,
    },
    #[doc(hidden)]
    PluginPipe {
        token: String,
    },
    Plugins,
    ConfigurePlugins {
        plugins: Vec<Plugin>,
    },
    /// What Chat's agents reported they cost, per agent, per project and per recent day.
    Usage,
    /// What a session, today and the session's project cost, as its popover shows it.
    SessionUsage {
        id: SessionId,
    },
}

impl Request {
    /// The first revision that can honor the whole request without dropping any of it.
    #[doc(hidden)]
    pub fn required_revision(&self) -> u16 {
        match self {
            Self::Send { attachments, .. } if !attachments.is_empty() => ATTACHMENTS_REVISION,
            Self::AnswerQuestion { .. } => QUESTIONS_REVISION,
            Self::Rename { .. } | Self::Shelve { .. } => SHELF_REVISION,
            Self::Usage | Self::SessionUsage { .. } => USAGE_REVISION,
            Self::CreateDefault { .. } | Self::Prespawn { .. } | Self::CachedAgentCatalogues => {
                CHAT_PREPARATION_REVISION
            }
            Self::McpSettings { .. }
            | Self::McpAdd { .. }
            | Self::McpEdit { .. }
            | Self::McpRemove { .. }
            | Self::McpSetEnabled { .. }
            | Self::McpSetPluginEnabled { .. } => MCP_REVISION,
            Self::OpenProject { .. } => PROJECTS_REVISION,
            Self::CreateSide { .. } | Self::SideChats { .. } => SIDE_REVISION,
            _ => 1,
        }
    }

    #[doc(hidden)]
    pub fn workspace(&mut self) -> Option<&mut PathBuf> {
        match self {
            Self::Projects { launch } => launch.as_mut(),
            Self::Sessions { worktree, .. } => worktree.as_mut(),
            Self::UpdateAgent { repo, .. } => repo.as_mut(),
            Self::Create { workspace, .. }
            | Self::CreateDefault { workspace, .. }
            | Self::AgentSessions { workspace }
            | Self::OpenProject { folder: workspace }
            | Self::OpenAgentSession { workspace, .. }
            | Self::Move { workspace, .. }
            | Self::DefaultTarget { workspace, .. }
            | Self::UnavailableCheckout { workspace }
            | Self::TrustCheck { workspace, .. }
            | Self::TrustGrant { workspace, .. } => Some(workspace),
            _ => None,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "camelCase")]
pub enum Reply {
    Failed(String),
    Accepted,
    Flag(bool),
    String(String),
    Projects(BranchListing),
    Project(Branch),
    Sessions(Vec<Session>),
    AgentSessions(AgentSessions),
    Session(Box<Session>),
    Latest(Option<Box<Session>>),
    Workspace(#[serde(with = "crate::platform::path_serde::option")] Option<PathBuf>),
    DefaultTarget(Option<Target>),
    View(Box<View>),
    Follow(Box<Follow>),
    ReplayStart {
        session: Box<Session>,
        live_config_options: Vec<ConfigOption>,
        #[serde(default, skip_serializing_if = "AgentState::is_empty")]
        agent: AgentState,
        handoff_from: Option<String>,
        cursor: u64,
    },
    ReplayTurn(Box<Turn>),
    ReplayEnd,
    TrustRequired(Box<TrustRequirement>),
    Trusted(Box<TrustRecord>),
    TrustList(Vec<TrustRecord>),
    AgentCatalog(Vec<CatalogEntry>),
    AgentCatalogues(std::collections::BTreeMap<AgentId, AgentAvailability>),
    AgentAvailability(Box<AgentAvailability>),
    AgentVersion(String),
    CustomAgent(Box<CustomAgent>),
    Registry(Vec<RegistryEntry>),
    SignIn(SignInStatus),
    Login(LoginState),
    Plugins(Vec<Plugin>),
    Usage(Box<UsageReport>),
    SessionUsage(Box<SessionUsage>),
    McpSettings(mcp::Settings),
    McpServer(mcp::Server),
}

pub async fn read<T: DeserializeOwned>(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<T> {
    let length = stream.read_u32().await?;
    if length > FRAME_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Oversized Chat message",
        ));
    }
    let mut bytes = vec![0; length as usize];
    stream.read_exact(&mut bytes).await?;
    serde_json::from_slice(&bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid Chat message"))
}

pub async fn write<T: Serialize>(
    stream: &mut (impl AsyncWrite + Unpin),
    value: &T,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    let length = u32::try_from(bytes.len())
        .ok()
        .filter(|&len| len <= FRAME_LIMIT)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Oversized Chat message"))?;
    stream.write_u32(length).await?;
    stream.write_all(&bytes).await?;
    stream.flush().await
}
