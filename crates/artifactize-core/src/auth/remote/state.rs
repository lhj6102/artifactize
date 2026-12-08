//! Local review-store settings and the private, service-bound session credential.

use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    io::{Read, Write},
    path::Path,
    sync::OnceLock,
};

use reqwest::{Method, StatusCode, Url};
use serde::{Deserialize, Serialize};

use super::{Failure, Remote, parse_url};
use crate::auth::storage::{Storage, Tokens};

pub const CONFIG: &str = "remote.json";
const TOKEN: &str = "remote-token.json";
const DEFAULT_URL: &str = "https://api.artifactize.dev";
/// Bound bearer-header size without depending on this service's token format.
const MAX_TOKEN_BYTES: usize = 4096;
/// Settings are small; detect a corrupted or oversized declaration before parsing it.
const MAX_CONFIG_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Share {
    #[default]
    Summary,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TokenSource {
    Env,
    File,
    None,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    team_id: Option<String>,
    #[serde(default)]
    share: Share,
    // A pre-cloud config may contain a store URL. Never use it as a network destination.
    #[serde(rename = "url", default, skip_serializing)]
    _legacy_url: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredToken {
    url: String,
    token: String,
}

pub(super) enum Credential {
    None,
    Environment(BearerToken),
    File(BearerToken),
}

impl Credential {
    pub(super) fn as_deref(&self) -> Option<&str> {
        match self {
            Self::None => None,
            Self::Environment(token) | Self::File(token) => Some(&token.0),
        }
    }

    pub(super) fn source(&self) -> TokenSource {
        match self {
            Self::None => TokenSource::None,
            Self::Environment(_) => TokenSource::Env,
            Self::File(_) => TokenSource::File,
        }
    }
}

/// A validated credential; intentionally not printable or serializable.
pub(super) struct BearerToken(String);

impl TryFrom<String> for BearerToken {
    type Error = String;

    fn try_from(token: String) -> Result<Self, Self::Error> {
        if (1..=MAX_TOKEN_BYTES).contains(&token.len())
            && token.bytes().all(|byte| byte.is_ascii_graphic())
        {
            Ok(Self(token))
        } else {
            Err(format!(
                "A remote token is 1–{MAX_TOKEN_BYTES} printable ASCII characters without spaces."
            ))
        }
    }
}

pub(super) fn variable(name: &str) -> Option<String> {
    crate::platform::environment::var_text(name).filter(|value| !value.is_empty())
}

pub(super) fn url(env: Option<&str>) -> Result<Option<Url>, String> {
    match env {
        Some("off") => Ok(None),
        url => parse_url(url.unwrap_or(DEFAULT_URL)).map(Some),
    }
}

fn config(state: &Path) -> Result<Config, String> {
    let file = match crate::platform::open_no_follow(
        fs::OpenOptions::new().read(true),
        &state.join(CONFIG),
    ) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(error) => return Err(format!("Cannot read {CONFIG}: {error}")),
    };
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err(format!("{CONFIG} must be a regular file."));
    }
    let mut data = Vec::new();
    file.take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    let invalid =
        || format!("Invalid {CONFIG}; expected an optional teamId and a share of summary or full.");
    if data.len() as u64 > MAX_CONFIG_BYTES {
        return Err(invalid());
    }
    serde_json::from_slice(&data).map_err(|_| invalid())
}

fn save_config(state: &Path, config: &Config) -> Result<(), String> {
    fs::create_dir_all(state).map_err(|error| error.to_string())?;
    let mut file = tempfile::NamedTempFile::new_in(state).map_err(|e| e.to_string())?;
    serde_json::to_writer(&mut file, config).map_err(|e| e.to_string())?;
    file.flush().map_err(|e| e.to_string())?;
    crate::platform::paths::replace_open_file(file, &state.join(CONFIG))
        .map_err(|error| error.to_string())?;
    Ok(())
}

pub fn set_share(state: Option<&Path>, share: Share) -> Result<(), String> {
    let state = crate::store::state_dir(state)?;
    let config = Config {
        share,
        ..config(&state)?
    };
    save_config(&state, &config)
}

pub(super) fn select_team(state: &Path, id: &str) -> Result<(), String> {
    save_config(
        state,
        &Config {
            team_id: Some(id.to_owned()),
            ..config(state)?
        },
    )
}

pub(super) fn clear_team(state: &Path, id: &str) -> Result<(), String> {
    let settings = config(state)?;
    if settings.team_id.as_deref() == Some(id) {
        save_config(
            state,
            &Config {
                team_id: None,
                ..settings
            },
        )?;
    }
    Ok(())
}

fn read_token(state: &Path, repo: Option<&Path>) -> Result<Option<StoredToken>, String> {
    // A signed-out machine needs no private storage in order to work in a project.
    let path = state.join(Tokens::Remote.folder()).join(TOKEN);
    if !crate::platform::entry_exists(&path).map_err(|error| error.to_string())? {
        return Ok(None);
    }
    Storage::inspect(Some(state), repo, Tokens::Remote)?.read(TOKEN)
}

/// Resolve the remote from caller settings without opening a socket. None means disabled.
pub fn remote(state: Option<&Path>, repo: Option<&Path>) -> Result<Option<Remote>, String> {
    remote_with_env(state, repo, None)
}

pub(crate) fn remote_with_env(
    state: Option<&Path>,
    repo: Option<&Path>,
    caller_env: Option<&BTreeMap<OsString, OsString>>,
) -> Result<Option<Remote>, String> {
    let env_var = |name: &str| match caller_env {
        Some(env) => {
            crate::platform::environment::lookup_text(env, name).filter(|value| !value.is_empty())
        }
        None => variable(name),
    };
    let Some(url) = url(env_var("ARTIFACTIZE_REMOTE").as_deref())? else {
        return Ok(None);
    };
    let state = crate::store::state_dir(state)?;
    let config = config(&state)?;
    let share = match env_var("ARTIFACTIZE_REMOTE_SHARE").as_deref() {
        Some("summary") => Share::Summary,
        Some("full") => Share::Full,
        Some(_) => return Err("ARTIFACTIZE_REMOTE_SHARE must be summary or full.".into()),
        None => config.share,
    };
    let token = if let Some(token) = env_var("ARTIFACTIZE_REMOTE_TOKEN") {
        Credential::Environment(
            token
                .try_into()
                .map_err(|e| format!("ARTIFACTIZE_REMOTE_TOKEN: {e}"))?,
        )
    } else {
        match read_token(&state, repo)? {
            Some(stored) if parse_url(&stored.url)?.origin() == url.origin() => Credential::File(stored.token.try_into()?),
            Some(_) => return Err("The stored remote token was issued for another store; run `artifactize remote login` to replace it.".into()),
            None => Credential::None,
        }
    };
    Ok(Some(Remote {
        url,
        share,
        team_id: config.team_id,
        token,
        client: OnceLock::new(),
    }))
}

pub(super) fn save_session(
    state: Option<&Path>,
    repo: Option<&Path>,
    url: &Url,
    share: Share,
    token: BearerToken,
) -> Result<(), String> {
    let state = crate::store::state_dir(state)?;
    let storage = Storage::new(Some(&state), repo, Tokens::Remote)?;
    let settings = config(&state)?;
    // A device sign-in can change the GitHub account; do not carry its previous team over.
    save_config(
        &state,
        &Config {
            share,
            team_id: None,
            ..settings
        },
    )?;
    storage.save(
        TOKEN,
        &StoredToken {
            url: url.to_string(),
            token: token.0,
        },
    )
}

/// Revoke the saved session, then forget it here. Never sends or removes an environment token.
pub async fn logout(state: Option<&Path>, repo: Option<&Path>) -> Result<(), String> {
    let state = crate::store::state_dir(state)?;
    let storage = Storage::inspect(Some(&state), repo, Tokens::Remote)?;
    let Some(stored) = storage.read::<StoredToken>(TOKEN)? else {
        return Ok(());
    };
    let settings = config(&state)?;
    if let Some(url) = url(variable("ARTIFACTIZE_REMOTE").as_deref())?
        && parse_url(&stored.url)?.origin() == url.origin()
    {
        let remote = Remote {
            url,
            share: settings.share,
            team_id: None,
            token: Credential::File(stored.token.try_into()?),
            client: OnceLock::new(),
        };
        let request = remote
            .request(Method::DELETE, &["v1", "auth", "session"])
            .map_err(String::from)?;
        match remote.send(request).await {
            Ok(_)
            | Err(Failure::HttpRefusal {
                status: StatusCode::UNAUTHORIZED,
                ..
            }) => {}
            Err(failure) => return Err(failure.into()),
        }
    }
    storage.remove(TOKEN)?;
    if settings.team_id.is_some() {
        save_config(
            &state,
            &Config {
                team_id: None,
                ..settings
            },
        )?;
    }
    Ok(())
}
