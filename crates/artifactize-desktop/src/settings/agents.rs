//! Agents: the coding-agent CLIs of the provider's agent catalog, and each one's own sign-in,
//! which Chat's host runs through the CLI's own commands. The app asks through the Chat client
//! and keeps only the sign-in in progress reachable from its commands; it never reads, copies
//! or stores an agent's login.
use super::sign_in::{Flow, NativeStart};
use crate::ids::SignInId;
use crate::{App, Failure};
use artifactize_chat_client::{
    self as client, AgentId, Reply, Request,
    settings::{self as chat, LoginState},
};
use artifactize_core::agents::{self, Chat, Review, SignIn};
use artifactize_core::llm::models;
use serde::Serialize;
use specta::Type;
use std::time::Duration;
use tokio::sync::oneshot;

/// How often a sign-in in progress is read again: a person reads and pastes meanwhile.
const POLL: Duration = Duration::from_millis(250);

/// How a person signs in to an agent's CLI.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AgentSignIn {
    /// Sign in and Sign out run the CLI's own commands.
    Commands,
    /// Sign in runs the CLI's ACP sign-in; Sign out its ACP logout.
    Acp,
    /// The CLI signs in only in its own terminal, with this command.
    Terminal { command: String },
}

/// How an agent's Chat runs over ACP.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AgentChat {
    /// The CLI's own ACP mode: the command Chat starts.
    Native { command: String },
    /// artifactize speaks ACP for the CLI.
    Bundled,
}

/// How an agent's Review runs.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AgentReview {
    /// artifactize's harness for this agent; `experimental` while it is still an experiment.
    Harness { experimental: bool },
    /// It cannot review, for this reason.
    ChatOnly { reason: String },
}

/// A built-in agent as the provider's agent catalog describes it.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentInfo {
    pub id: String,
    pub name: String,
    pub program: String,
    pub kept_by: String,
    pub install_url: String,
    pub supports_update: bool,
    pub sign_in: AgentSignIn,
    pub chat: AgentChat,
    pub review: AgentReview,
}

/// The built-in agents, in the order Settings lists them.
#[tauri::command]
#[specta::specta]
pub fn agents_catalog() -> Vec<AgentInfo> {
    agents::AGENTS
        .iter()
        .map(|agent| AgentInfo {
            id: agent.id.into(),
            name: agent.name.into(),
            program: agent.program.into(),
            kept_by: agent.kept_by.into(),
            install_url: agent.install_url.into(),
            supports_update: agent.update.is_some(),
            sign_in: match agent.sign_in {
                SignIn::Commands { .. } => AgentSignIn::Commands,
                SignIn::Acp { .. } => AgentSignIn::Acp,
                SignIn::Terminal { command } => AgentSignIn::Terminal {
                    command: command.into(),
                },
            },
            chat: match agent.chat {
                Chat::Native { args } => AgentChat::Native {
                    command: std::iter::once(agent.program)
                        .chain(args.iter().copied())
                        .collect::<Vec<_>>()
                        .join(" "),
                },
                Chat::Bundled => AgentChat::Bundled,
            },
            review: match agent.review {
                Review::Harness(harness) => AgentReview::Harness {
                    experimental: harness.experimental(),
                },
                Review::ChatOnly { reason } => AgentReview::ChatOnly {
                    reason: reason.into(),
                },
            },
        })
        .collect()
}

/// An agent CLI's installation and sign-in, as the CLI reports them.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatus {
    pub path: Option<crate::browse::PathKey>,
    pub version: Option<String>,
    pub required_version: Option<String>,
    /// The version Review needs, while the CLI is too old for it.
    pub review_needs: Option<String>,
    #[serde(flatten)]
    pub state: AgentState,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum AgentState {
    Missing,
    TooOld { error: String },
    SignedOut,
    SignedIn { account: Option<String> },
    Quota { error: String },
    RateLimited { error: String },
    Failed { error: String },
}

impl AgentStatus {
    /// `agent`'s sign-in as Chat's host reports it, with what the library says of Review there.
    fn new(agent: &AgentId, status: chat::SignInStatus) -> Self {
        use chat::SignInState as State;
        let state = match status.state {
            State::Missing => AgentState::Missing,
            State::TooOld { error } => AgentState::TooOld { error },
            State::SignedOut => AgentState::SignedOut,
            State::SignedIn { account } => AgentState::SignedIn { account },
            State::Quota { error } => AgentState::Quota { error },
            State::RateLimited { error } => AgentState::RateLimited { error },
            State::Failed { error } => AgentState::Failed { error },
        };
        let review_needs = agents::agent(agent.as_ref())
            .zip(status.version.as_deref())
            .and_then(|(agent, installed)| models::review_needs(agent, installed))
            .map(|version| version.to_string());
        Self {
            review_needs,
            path: status.path.as_deref().map(crate::browse::PathKey::new),
            version: status.version,
            required_version: status.required_version.map(|version| version.to_string()),
            state,
        }
    }
}

fn agent_id(agent: &str) -> Result<AgentId, Failure> {
    agent.parse().map_err(Failure::Invalid)
}

/// What a request about an agent's sign-in takes: the agent and the workspace the app was
/// opened for.
type SignInRequest = fn(AgentId, Option<std::path::PathBuf>) -> Request;

const STATUS: SignInRequest = |agent, repo| Request::SignInStatus { agent, repo };
const SIGN_OUT: SignInRequest = |agent, repo| Request::SignOut { agent, repo };

/// One request about `agent`'s sign-in, answered with the sign-in as its CLI reports it.
async fn status(app: &App, agent: AgentId, request: SignInRequest) -> Result<AgentStatus, Failure> {
    let request = request(agent.clone(), workspace(app));
    match app.chat.call(request).await.map_err(Failure::Account)? {
        Reply::SignIn(status) => Ok(AgentStatus::new(&agent, status)),
        _ => Err(Failure::Account(crate::chat::unexpected())),
    }
}

/// Ask the agent's CLI whether it is signed in, without signing in or sending a prompt.
#[tauri::command]
#[specta::specta]
pub async fn agent_status(
    app: tauri::State<'_, App>,
    agent: String,
) -> Result<AgentStatus, Failure> {
    let agent = agent_id(&agent)?;
    status(&app, agent, STATUS).await
}

/// Queue the CLI’s own updater on the Chat host and return the freshly read version.
#[tauri::command]
#[specta::specta]
pub async fn agent_update(app: tauri::State<'_, App>, agent: String) -> Result<String, Failure> {
    let agent = agent_id(&agent)?;
    app.chat
        .client()
        .map_err(Failure::Account)?
        .update_agent(agent, workspace(&app))
        .await
        .map_err(|error| Failure::Account(error.to_string()))
}

/// Sign the agent's CLI out with its own command; returns its sign-in as it then reports it.
#[tauri::command]
#[specta::specta]
pub async fn agent_logout(
    app: tauri::State<'_, App>,
    agent: String,
) -> Result<AgentStatus, Failure> {
    let agent = agent_id(&agent)?;
    status(&app, agent, SIGN_OUT).await
}

/// What the sign-in asks the person to open.
#[derive(Clone)]
pub(super) struct Prompt {
    url: String,
    by_hand: bool,
}

/// The workspace the app was opened for: an agent CLI found inside it never runs for a
/// sign-in or its status (ACP-PRESET-OUTSIDE).
fn workspace(app: &App) -> Option<std::path::PathBuf> {
    app.launch.settings_repo().map(ToOwned::to_owned)
}

/// An agent CLI's sign-in, which shows the URL the CLI printed and may take a pasted code.
pub(super) struct AgentSignIns;

impl Flow for AgentSignIns {
    type Prompt = Prompt;
    const CANCELLED: &'static str = "The sign-in was cancelled.";
    const NOT_WAITING: &'static str = "No sign-in is waiting for a code.";
    const ENDED: &'static str = "The sign-in already ended.";
    const WAITED: &'static str = "The sign-in is already being waited for.";
}

/// The URL the agent's CLI printed, opened in the browser; `byHand` when the code its page
/// gives finishes the sign-in.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentPrompt {
    pub url: String,
    pub by_hand: bool,
    /// The sign-in to wait for with [`agent_login_wait`].
    pub sign_in: SignInId,
}

/// Start the agent's sign-in and return its ID at once, so it can be cancelled before any
/// prompt. Another sign-in in progress stops. A built-in agent signs in with its CLI's own
/// commands; a Registry or custom agent with the ACP `method` it advertised.
#[tauri::command]
#[specta::specta]
pub async fn agent_login_start(
    app: tauri::State<'_, App>,
    agent: String,
    method: Option<String>,
) -> Result<SignInId, Failure> {
    let agent = agent_id(&agent)?;
    let chat = app.chat.client().map_err(Failure::Account)?;
    let repo = workspace(&app);
    Ok(app
        .settings
        .agent_sign_ins
        .start(|pasted, shown| tokio::spawn(sign_in(chat, (agent, method), repo, pasted, shown))))
}

/// Chat's sign-in `id`, cancelled on Chat's host when this attempt stops before it ended.
struct Attempt {
    chat: client::Client,
    id: Option<String>,
}

impl Drop for Attempt {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            let chat = self.chat.clone();
            tauri::async_runtime::spawn(async move {
                let _ = chat.call(Request::SignInCancel { id }).await;
            });
        }
    }
}

/// Run one sign-in on Chat's host: show its prompt once, hand it the pasted code, and end
/// as it ends.
async fn sign_in(
    chat: client::Client,
    (agent, method): (AgentId, Option<String>),
    repo: Option<std::path::PathBuf>,
    mut pasted: oneshot::Receiver<String>,
    shown: oneshot::Sender<Prompt>,
) -> Result<(), String> {
    let call = |request| {
        let chat = chat.clone();
        async move { chat.call(request).await.map_err(|error| error.to_string()) }
    };
    let Reply::String(id) = call(Request::SignInStart {
        agent,
        repo,
        method,
    })
    .await?
    else {
        return Err(crate::chat::unexpected());
    };
    let mut attempt = Attempt {
        chat: chat.clone(),
        id: Some(id.clone()),
    };
    let (mut shown, mut pasting) = (Some(shown), true);
    loop {
        let Reply::Login(state) = call(Request::SignInState { id: id.clone() }).await? else {
            return Err(crate::chat::unexpected());
        };
        match state {
            LoginState::Waiting => {}
            LoginState::Prompt { url, by_hand } => {
                if let Some(shown) = shown.take() {
                    let _ = shown.send(Prompt { url, by_hand });
                }
            }
            LoginState::Completed => {
                attempt.id = None;
                return Ok(());
            }
            LoginState::Failed { message } => {
                attempt.id = None;
                return Err(message);
            }
        }
        if pasting {
            match pasted.try_recv() {
                Ok(code) => {
                    call(Request::SignInPaste {
                        id: id.clone(),
                        code,
                    })
                    .await?;
                    pasting = false;
                }
                Err(oneshot::error::TryRecvError::Closed) => pasting = false,
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Read the attempt's prompt, or the agent's sign-in if it already ended without one.
#[tauri::command]
#[specta::specta]
pub async fn agent_login_prompt(
    app: tauri::State<'_, App>,
    agent: String,
    sign_in: SignInId,
) -> Result<NativeStart<AgentPrompt, AgentStatus>, Failure> {
    let agent = agent_id(&agent)?;
    let prompt = app.settings.agent_sign_ins.prompt(sign_in).await?;
    Ok(match prompt {
        Some(prompt) => NativeStart::Prompt(AgentPrompt {
            url: prompt.url,
            by_hand: prompt.by_hand,
            sign_in,
        }),
        None => NativeStart::Complete(status(&app, agent, STATUS).await?),
    })
}

/// Wait for sign-in `sign_in` (from [`agent_login_start`]) to end; returns the agent's sign-in
/// as its CLI then reports it.
#[tauri::command]
#[specta::specta]
pub async fn agent_login_wait(
    app: tauri::State<'_, App>,
    agent: String,
    sign_in: SignInId,
) -> Result<AgentStatus, Failure> {
    let agent = agent_id(&agent)?;
    app.settings.agent_sign_ins.wait(sign_in).await?;
    status(&app, agent, STATUS).await
}

/// Give the sign-in the code its page shows, as the CLI takes it on its input.
#[tauri::command]
#[specta::specta]
pub fn agent_login_paste(
    app: tauri::State<'_, App>,
    sign_in: SignInId,
    code: String,
) -> Result<(), Failure> {
    app.settings.agent_sign_ins.paste(sign_in, code)
}

/// Stop the sign-in in progress: the CLI is stopped before it saves a login.
#[tauri::command]
#[specta::specta]
pub fn agent_login_cancel(app: tauri::State<'_, App>, sign_in: SignInId) {
    app.settings.agent_sign_ins.cancel(sign_in);
}

/// Whether anything can run Chat or Review yet: an API provider with a key, a custom provider,
/// or an agent signed in to its CLI. While nothing is, the app takes the person as new and
/// opens Settings on Agents when it starts.
#[tauri::command]
#[specta::specta]
pub async fn agents_set_up(app: tauri::State<'_, App>) -> Result<bool, Failure> {
    let list = artifactize_core::auth::providers::list(
        Some(&app.launch.state),
        app.launch.settings_repo(),
    )
    .map_err(Failure::Account)?;
    if has_api_provider(&list) {
        return Ok(true);
    }
    for agent in agents::AGENTS {
        if signed_in(&app, agent_id(agent.id)?).await {
            return Ok(true);
        }
    }
    for agent in super::chat_agents::added_agents(&app)
        .await
        .unwrap_or_default()
    {
        if signed_in(&app, agent).await {
            return Ok(true);
        }
    }
    Ok(false)
}

fn has_api_provider(list: &artifactize_core::auth::providers::Providers) -> bool {
    use artifactize_core::auth::providers::{CustomView, KeySource};
    // An endpoint can run without a key. An alias only adds a name to a built-in target;
    // it cannot make that provider usable if its key is absent.
    list.keys
        .iter()
        .any(|key| key.source() != KeySource::Absent)
        || list
            .custom
            .values()
            .any(|provider| matches!(provider, CustomView::Endpoint { .. }))
}

async fn signed_in(app: &App, agent: AgentId) -> bool {
    status(app, agent, STATUS)
        .await
        .is_ok_and(|status| matches!(status.state, AgentState::SignedIn { .. }))
}
