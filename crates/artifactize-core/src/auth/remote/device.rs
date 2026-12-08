//! The service brokers the GitHub device flow. Only the prompt leaves this module.

use std::{ffi::OsStr, path::Path, sync::OnceLock, time::Duration};

use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::time::{Instant, sleep_until};

use super::{Remote, Share, User, parse_url, state, transport};

pub struct DeviceFlow {
    remote: Remote,
    device_code: String,
    prompt: DevicePrompt,
    expires: Instant,
    next_poll: Instant,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicePrompt {
    pub user_code: String,
    pub verification_uri: String,
    pub interval: u64,
    pub expires_in: u64,
}

pub enum DevicePoll {
    Pending { interval: u64 },
    SignedIn(User),
}

pub async fn start_login() -> Result<DeviceFlow, String> {
    if state::variable("ARTIFACTIZE_REMOTE_TOKEN").is_some() {
        return Err("Unset ARTIFACTIZE_REMOTE_TOKEN before signing in with GitHub.".into());
    }
    let url = state::url(state::variable("ARTIFACTIZE_REMOTE").as_deref())?
        .ok_or("The remote review store is disabled by ARTIFACTIZE_REMOTE=off.")?;
    let remote = Remote {
        url,
        share: Share::Summary,
        team_id: None,
        token: state::Credential::None,
        client: OnceLock::new(),
    };
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Device {
        device_code: String,
        user_code: String,
        verification_uri: String,
        interval: u64,
        expires_in: u64,
    }
    let request = remote.request(Method::POST, &["v1", "auth", "device"])?;
    let device: Device = Remote::json(remote.send(request).await?, "device sign-in").await?;
    parse_url(&device.verification_uri)
        .map_err(|_| "Invalid verification URL from the remote store.")?;
    if device.user_code.is_empty() || !device.user_code.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err("Invalid verification code from the remote store.".into());
    }
    let now = Instant::now();
    let expires = now
        .checked_add(Duration::from_secs(device.expires_in))
        .ok_or("Invalid device expiry from the remote store.")?;
    let prompt = DevicePrompt {
        user_code: device.user_code,
        verification_uri: device.verification_uri,
        interval: device.interval,
        expires_in: device.expires_in,
    };
    let next_poll = next(now, expires, device.interval);
    Ok(DeviceFlow {
        remote,
        device_code: device.device_code,
        prompt,
        expires,
        next_poll,
    })
}

fn next(now: Instant, expires: Instant, interval: u64) -> Instant {
    now.checked_add(Duration::from_secs(interval))
        .map_or(expires, |next| next.min(expires))
}

impl DeviceFlow {
    pub fn prompt(&self) -> &DevicePrompt {
        &self.prompt
    }

    /// Hand off the authorized URL to the platform browser. The printed code also works manually.
    pub async fn open(&self) -> Result<(), String> {
        artifactize_tools::opener::open(OsStr::new(&self.prompt.verification_uri))
            .await
            .map_err(|error| error.to_string())
    }

    /// Wait for the service's interval (including slow-down replies), then attempt one poll.
    /// The caller can cancel by dropping the flow or pending future.
    pub async fn poll(
        &mut self,
        state_dir: Option<&Path>,
        repo: Option<&Path>,
        share: Share,
    ) -> Result<DevicePoll, String> {
        sleep_until(self.next_poll).await;
        if Instant::now() >= self.expires {
            return Err("GitHub sign-in expired. Start sign-in again for a new code.".into());
        }
        let request = self
            .remote
            .request(Method::POST, &["v1", "auth", "device", "token"])?
            .json(&json!({ "deviceCode": self.device_code }));
        let response = request.send().await.map_err(transport)?;
        match response.status() {
            StatusCode::OK => {
                #[derive(Deserialize)]
                struct Granted {
                    token: String,
                    user: User,
                }
                let granted: Granted = Remote::json(response, "device token").await?;
                state::save_session(
                    state_dir,
                    repo,
                    self.remote.url(),
                    share,
                    granted.token.try_into()?,
                )?;
                Ok(DevicePoll::SignedIn(granted.user))
            }
            StatusCode::PRECONDITION_REQUIRED => {
                #[derive(Deserialize)]
                struct Pending {
                    pending: bool,
                    interval: u64,
                }
                let pending: Pending = Remote::json(response, "device poll").await?;
                if !pending.pending {
                    return Err("Invalid remote device poll response.".into());
                }
                self.next_poll = next(Instant::now(), self.expires, pending.interval);
                Ok(DevicePoll::Pending {
                    interval: pending.interval,
                })
            }
            _ => Err(self
                .remote
                .refused(response, Some(&self.device_code))
                .await
                .into()),
        }
    }
}
