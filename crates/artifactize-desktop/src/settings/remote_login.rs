//! The desktop holds the pending GitHub device attempt, never its credential in IPC.
use super::{RemoteStatus, Share, remote::remote_status_of};
use crate::{App, Failure, SignInId, ids::WholeSeconds};
use artifactize_core::auth::remote::{self, DeviceFlow, DevicePoll};
use serde::Serialize;
use specta::Type;
use std::{
    ffi::OsStr,
    sync::{Arc, Mutex, OnceLock, atomic::AtomicU32},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

struct Attempt {
    id: SignInId,
    share: Share,
    started: OnceLock<Started>,
    cancelled: CancellationToken,
}

struct Started {
    verification_uri: String,
    flow: tokio::sync::Mutex<DeviceFlow>,
}

#[derive(Default)]
pub(super) struct RemoteSignIn {
    current: Mutex<Option<Arc<Attempt>>>,
    started: AtomicU32,
}

impl RemoteSignIn {
    fn current(&self) -> std::sync::MutexGuard<'_, Option<Arc<Attempt>>> {
        self.current.lock().expect("team sign-in lock")
    }

    fn start(&self, share: Share) -> Arc<Attempt> {
        let mut current = self.current();
        let attempt = Arc::new(Attempt {
            id: SignInId::allocate(&self.started),
            share,
            started: OnceLock::new(),
            cancelled: CancellationToken::new(),
        });
        if let Some(previous) = current.replace(attempt.clone()) {
            previous.cancelled.cancel();
        }
        attempt
    }

    fn get(&self, sign_in: SignInId) -> Result<Arc<Attempt>, Failure> {
        self.current()
            .as_ref()
            .filter(|attempt| attempt.id == sign_in)
            .cloned()
            .ok_or_else(cancelled)
    }

    fn cancel(&self, sign_in: SignInId) {
        let mut current = self.current();
        if current
            .as_ref()
            .is_some_and(|attempt| attempt.id == sign_in)
            && let Some(attempt) = current.take()
        {
            attempt.cancelled.cancel();
        }
    }

    pub(super) fn stop(&self) {
        if let Some(attempt) = self.current().take() {
            attempt.cancelled.cancel();
        }
    }
}

impl Attempt {
    fn started(&self) -> Result<&Started, Failure> {
        self.started
            .get()
            .ok_or_else(|| Failure::Missing("GitHub has not given a sign-in code yet.".into()))
    }

    async fn run<T>(&self, action: impl Future<Output = Result<T, String>>) -> Result<T, Failure> {
        tokio::select! {
            biased;
            _ = self.cancelled.cancelled() => Err(cancelled()),
            result = action => result.map_err(Failure::Account),
        }
    }
}

fn cancelled() -> Failure {
    Failure::Account("GitHub sign-in was cancelled.".into())
}

/// Only the code to enter in GitHub and the page to visit, not the device credential.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RemoteLoginPrompt {
    sign_in: SignInId,
    user_code: String,
    verification_uri: String,
    interval: WholeSeconds,
    expires_in: WholeSeconds,
}

/// Start a GitHub sign-in. A newer attempt replaces and cancels any older one.
#[tauri::command]
#[specta::specta]
pub async fn remote_login_start(
    app: tauri::State<'_, App>,
    share: Share,
) -> Result<RemoteLoginPrompt, Failure> {
    let attempt = app.settings.remote_sign_in.start(share);
    let flow = match attempt.run(remote::start_login()).await {
        Ok(flow) => flow,
        Err(error) => {
            app.settings.remote_sign_in.cancel(attempt.id);
            return Err(error);
        }
    };
    let prompt = flow.prompt();
    let view = RemoteLoginPrompt {
        sign_in: attempt.id,
        user_code: prompt.user_code.clone(),
        verification_uri: prompt.verification_uri.clone(),
        interval: Duration::from_secs(prompt.interval).into(),
        expires_in: Duration::from_secs(prompt.expires_in).into(),
    };
    let started = Started {
        verification_uri: view.verification_uri.clone(),
        flow: tokio::sync::Mutex::new(flow),
    };
    assert!(attempt.started.set(started).is_ok());
    Ok(view)
}

/// Open the device page of the current attempt in the system browser. If launch fails, the
/// prompt remains usable: the person can still open its link by hand and complete sign-in.
#[tauri::command]
#[specta::specta]
pub async fn remote_login_open(
    app: tauri::State<'_, App>,
    sign_in: SignInId,
) -> Result<(), Failure> {
    let attempt = app.settings.remote_sign_in.get(sign_in)?;
    // The library checked this URI when it accepted the prompt. Opening it does not
    // need the device credential or the lock held by a poll waiting on GitHub.
    let target = OsStr::new(&attempt.started()?.verification_uri);
    artifactize_tools::opener::open_cancellable(target, &attempt.cancelled)
        .await
        .map_err(|error| {
            if attempt.cancelled.is_cancelled() {
                cancelled()
            } else {
                Failure::Account(error.to_string())
            }
        })
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RemoteLoginPoll {
    Pending { interval: WholeSeconds },
    SignedIn { status: Box<RemoteStatus> },
}

/// Ask for the current sign-in's result. The library waits for the service's polling interval.
#[tauri::command]
#[specta::specta]
pub async fn remote_login_poll(
    app: tauri::State<'_, App>,
    sign_in: SignInId,
) -> Result<RemoteLoginPoll, Failure> {
    let attempt = app.settings.remote_sign_in.get(sign_in)?;
    let mut flow = attempt
        .started()?
        .flow
        .try_lock()
        .map_err(|_| Failure::Account("A GitHub sign-in poll is already running.".into()))?;
    let result = attempt
        .run(flow.poll(
            Some(&app.launch.state),
            app.launch.settings_repo(),
            attempt.share.into(),
        ))
        .await;
    match result {
        Ok(DevicePoll::Pending { interval }) => Ok(RemoteLoginPoll::Pending {
            interval: Duration::from_secs(interval).into(),
        }),
        Ok(DevicePoll::SignedIn(_)) => {
            app.settings.remote_sign_in.cancel(sign_in);
            Ok(RemoteLoginPoll::SignedIn {
                status: Box::new(remote_status_of(&app).await?),
            })
        }
        Err(error) => {
            app.settings.remote_sign_in.cancel(sign_in);
            Err(error)
        }
    }
}

/// Stop the named attempt. A stale cancel cannot stop a newer sign-in.
#[tauri::command]
#[specta::specta]
pub fn remote_login_cancel(app: tauri::State<'_, App>, sign_in: SignInId) {
    app.settings.remote_sign_in.cancel(sign_in);
}
