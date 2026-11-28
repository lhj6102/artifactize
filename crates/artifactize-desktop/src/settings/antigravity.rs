//! Antigravity's sign-in, which Chat runs on its host: the app asks through the Chat client
//! and keeps only the attempt reachable from its commands.
use super::sign_in::{Flow, NativeStart};
use crate::ids::SignInId;
use crate::{App, Failure};
use artifactize_chat_client::{
    self as client, Reply, Request,
    settings::{self as antigravity, LoginState},
};
use serde::Serialize;
use specta::Type;
use std::time::Duration;
use tokio::sync::oneshot;

/// How often a sign-in in progress is read again: a person reads and pastes meanwhile.
const POLL: Duration = Duration::from_millis(250);

/// What the sign-in asks the person to open.
#[derive(Clone)]
pub(super) struct Prompt {
    url: String,
}

/// Antigravity's sign-in, which shows the URL Antigravity printed and takes a pasted code.
pub(super) struct GoogleAccount;

impl Flow for GoogleAccount {
    type Prompt = Prompt;
    const CANCELLED: &'static str = "Antigravity sign-in was cancelled.";
    const NOT_WAITING: &'static str = "No Antigravity sign-in is waiting for a code.";
    const ENDED: &'static str = "The Antigravity sign-in already ended.";
    const WAITED: &'static str = "The Antigravity sign-in is already being waited for.";
}

/// Antigravity's installation and sign-in, as the CLI reports them.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AntigravityStatus {
    pub path: Option<crate::browse::PathKey>,
    pub version: Option<String>,
    pub required_version: String,
    #[serde(flatten)]
    pub state: AntigravityState,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum AntigravityState {
    Missing,
    TooOld { error: String },
    SignedOut,
    SignedIn { account: Option<String> },
    Quota { error: String },
    RateLimited { error: String },
    Failed { error: String },
}

impl From<antigravity::AntigravityStatus> for AntigravityStatus {
    fn from(status: antigravity::AntigravityStatus) -> Self {
        use antigravity::AntigravityState as State;
        let state = match status.state {
            State::Missing => AntigravityState::Missing,
            State::TooOld { error } => AntigravityState::TooOld { error },
            State::SignedOut => AntigravityState::SignedOut,
            State::SignedIn { account } => AntigravityState::SignedIn { account },
            State::Quota { error } => AntigravityState::Quota { error },
            State::RateLimited { error } => AntigravityState::RateLimited { error },
            State::Failed { error } => AntigravityState::Failed { error },
        };
        Self {
            path: status.path.as_deref().map(crate::browse::PathKey::new),
            version: status.version.map(|version| version.to_string()),
            required_version: status.required_version.to_string(),
            state,
        }
    }
}

/// One Antigravity request to Chat, answered with the sign-in as Antigravity reports it.
async fn status(app: &App, request: Request) -> Result<AntigravityStatus, Failure> {
    match app.chat.call(request).await.map_err(Failure::Account)? {
        Reply::Antigravity(status) => Ok(status.into()),
        _ => Err(Failure::Account(crate::chat::unexpected())),
    }
}

/// Ask Antigravity whether it is signed in (an ACP probe without a prompt).
#[tauri::command]
#[specta::specta]
pub async fn antigravity_status(app: tauri::State<'_, App>) -> Result<AntigravityStatus, Failure> {
    status(&app, Request::AntigravityStatus).await
}

/// The Google authorization URL. Its Antigravity callback page gives a code to paste.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AntigravityPrompt {
    pub url: String,
    /// The sign-in to wait for with [`antigravity_login_wait`].
    pub sign_in: SignInId,
}

/// Start sign-in and return its ID immediately, so it can be cancelled before any prompt.
#[tauri::command]
#[specta::specta]
pub async fn antigravity_login_start(app: tauri::State<'_, App>) -> Result<SignInId, Failure> {
    let chat = app.chat.client().map_err(Failure::Account)?;
    Ok(app
        .settings
        .antigravity_sign_ins
        .start(|pasted, shown| tokio::spawn(sign_in(chat, pasted, shown))))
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
                let _ = chat.call(Request::AntigravityLoginCancel { id }).await;
            });
        }
    }
}

/// Run one sign-in on Chat's host: show its prompt once, hand it the pasted code, and end
/// as it ends.
async fn sign_in(
    chat: client::Client,
    mut pasted: oneshot::Receiver<String>,
    shown: oneshot::Sender<Prompt>,
) -> Result<(), String> {
    let call = |request| {
        let chat = chat.clone();
        async move { chat.call(request).await.map_err(|error| error.to_string()) }
    };
    let Reply::String(id) = call(Request::AntigravityLoginStart).await? else {
        return Err(crate::chat::unexpected());
    };
    let mut attempt = Attempt {
        chat: chat.clone(),
        id: Some(id.clone()),
    };
    let (mut shown, mut pasting) = (Some(shown), true);
    loop {
        let Reply::Login(state) = call(Request::AntigravityLoginState { id: id.clone() }).await?
        else {
            return Err(crate::chat::unexpected());
        };
        match state {
            LoginState::Waiting => {}
            LoginState::Prompt { url } => {
                if let Some(shown) = shown.take() {
                    let _ = shown.send(Prompt { url });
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
                    call(Request::AntigravityLoginPaste {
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

/// Read the attempt's prompt or the updated status if it already signed in.
#[tauri::command]
#[specta::specta]
pub async fn antigravity_login_prompt(
    app: tauri::State<'_, App>,
    sign_in: SignInId,
) -> Result<NativeStart<AntigravityPrompt, AntigravityStatus>, Failure> {
    let prompt = app.settings.antigravity_sign_ins.prompt(sign_in).await?;
    Ok(match prompt {
        Some(prompt) => NativeStart::Prompt(AntigravityPrompt {
            url: prompt.url,
            sign_in,
        }),
        None => NativeStart::Complete(status(&app, Request::AntigravityStatus).await?),
    })
}

/// Wait for sign-in `sign_in` (from [`antigravity_login_start`]) to end; returns Antigravity's
/// sign-in as it then reports it.
#[tauri::command]
#[specta::specta]
pub async fn antigravity_login_wait(
    app: tauri::State<'_, App>,
    sign_in: SignInId,
) -> Result<AntigravityStatus, Failure> {
    app.settings.antigravity_sign_ins.wait(sign_in).await?;
    status(&app, Request::AntigravityStatus).await
}

/// Give the sign-in the code Antigravity's sign-in page shows, as the CLI accepts on stdin.
#[tauri::command]
#[specta::specta]
pub fn antigravity_login_paste(
    app: tauri::State<'_, App>,
    sign_in: SignInId,
    code: String,
) -> Result<(), Failure> {
    app.settings.antigravity_sign_ins.paste(sign_in, code)
}

/// Stop the sign-in in progress: Antigravity is stopped before it saves a login.
#[tauri::command]
#[specta::specta]
pub fn antigravity_login_cancel(app: tauri::State<'_, App>, sign_in: SignInId) {
    app.settings.antigravity_sign_ins.cancel(sign_in);
}

/// `logout antigravity`: run ACP `logout`; returns the sign-in as Antigravity then
/// reports it.
#[tauri::command]
#[specta::specta]
pub async fn antigravity_logout(app: tauri::State<'_, App>) -> Result<AntigravityStatus, Failure> {
    status(&app, Request::AntigravityLogout).await
}
