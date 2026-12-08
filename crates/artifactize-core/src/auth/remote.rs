//! Cloud review store protocol and the machine's remote review configuration.

mod device;
mod management;
mod state;

pub use device::{DeviceFlow, DevicePoll, DevicePrompt, start_login};
pub use management::{CiToken, Invite, IssuedToken, Management, Member, management};
pub(crate) use state::remote_with_env;
pub use state::{CONFIG, Share, TokenSource, logout, remote, set_share};

use std::{collections::BTreeMap, net::IpAddr, path::Path, sync::OnceLock, time::Duration};

use reqwest::{Method, RequestBuilder, Response, StatusCode, Url};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{json, value::RawValue};

use crate::{
    remote::Record,
    types::{ReuseKey, Timestamp, TokenName},
};

/// Remote reuse is optional; an unreachable connection must not stall local work.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// Bound each request, including response reads, independently of provider work.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// The service accepts at most this many keys per lookup.
const MAX_LOOKUP_KEYS: usize = 1000;
/// Clip service-supplied errors before they enter CLI/audit diagnostics.
const MAX_ERROR_CHARS: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub id: u64,
    pub login: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Owner,
    Member,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Team {
    pub id: String,
    pub name: String,
    pub role: Role,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamSummary {
    pub id: String,
    pub name: String,
}

impl From<&Team> for TeamSummary {
    fn from(team: &Team) -> Self {
        Self {
            id: team.id.clone(),
            name: team.name.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Read,
    Publish,
}

impl std::fmt::Display for Scope {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Read => "read",
            Self::Publish => "publish",
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Identity {
    User {
        user: User,
        teams: Vec<Team>,
    },
    Ci {
        name: String,
        team: TeamSummary,
        scopes: Vec<Scope>,
    },
}

impl Identity {
    pub fn principal(&self) -> &str {
        match self {
            Self::User { user, .. } => &user.login,
            Self::Ci { name, .. } => name,
        }
    }

    pub fn scopes(&self) -> &[Scope] {
        match self {
            Self::User { .. } => &[Scope::Read, Scope::Publish],
            Self::Ci { scopes, .. } => scopes,
        }
    }

    pub(crate) fn can_publish(&self) -> bool {
        self.scopes().contains(&Scope::Publish)
    }
}

/// A resolved remote; its credential is private and never serialized.
pub struct Remote {
    url: Url,
    pub share: Share,
    team_id: Option<String>,
    token: state::Credential,
    client: OnceLock<reqwest::Client>,
}

#[derive(Debug)]
pub(crate) enum Failure {
    Transport(String),
    HttpRefusal { status: StatusCode, message: String },
    ServerOutage(String),
    LocalSetup(String),
}

impl Failure {
    pub(crate) fn message(&self) -> &str {
        match self {
            Self::Transport(message)
            | Self::HttpRefusal { message, .. }
            | Self::ServerOutage(message)
            | Self::LocalSetup(message) => message,
        }
    }
}

impl From<Failure> for String {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Transport(message)
            | Failure::HttpRefusal { message, .. }
            | Failure::ServerOutage(message)
            | Failure::LocalSetup(message) => message,
        }
    }
}

/// Accept HTTPS, or plain HTTP only on loopback; never credentials, queries or fragments.
fn parse_url(value: &str) -> Result<Url, String> {
    let mut url = Url::parse(value).map_err(|_| "Invalid remote URL.".to_owned())?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("The remote URL must not contain credentials, a query or a fragment.".into());
    }
    let loopback = match url.host() {
        Some(url::Host::Domain(host)) => host == "localhost",
        Some(url::Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
        Some(url::Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
        None => false,
    };
    if !((url.scheme() == "https" && url.host().is_some()) || (url.scheme() == "http" && loopback))
    {
        return Err("The remote URL must use https:// (http:// only on loopback).".into());
    }
    if !url.path().ends_with('/') {
        url.set_path(&format!("{}/", url.path()));
    }
    Ok(url)
}

fn client() -> Result<reqwest::Client, Failure> {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| Failure::LocalSetup(error.to_string()))
}

/// Rustls reports handshake/certificate failures as InvalidData I/O errors, possibly
/// nested inside other I/O errors whose `source` skips them.
fn tls(error: &(dyn std::error::Error + 'static)) -> bool {
    match error.downcast_ref::<std::io::Error>() {
        Some(io) => {
            io.kind() == std::io::ErrorKind::InvalidData
                || io.get_ref().is_some_and(|inner| tls(inner))
        }
        None => error.source().is_some_and(tls),
    }
}

fn transport(error: reqwest::Error) -> Failure {
    let is_tls = tls(&error);
    let cause = std::iter::successors(Some(&error as &dyn std::error::Error), |error| {
        error.source()
    })
    .last()
    .map(ToString::to_string)
    .unwrap_or_default();
    if is_tls {
        Failure::LocalSetup(format!("TLS with the remote store failed: {cause}"))
    } else if error.is_connect() || error.is_timeout() || error.is_request() || error.is_body() {
        Failure::Transport(format!("Remote store is unreachable: {cause}"))
    } else {
        Failure::LocalSetup(format!("The remote request failed: {cause}"))
    }
}

#[derive(Deserialize)]
struct ErrorBody {
    error: String,
}

#[derive(Deserialize)]
struct Published {
    #[serde(rename = "publishedAt")]
    _published_at: Timestamp,
    #[serde(rename = "publisher")]
    _publisher: TokenName,
}

impl Remote {
    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn token_source(&self) -> TokenSource {
        self.token.source()
    }

    fn diagnostic(&self, text: &str, secret: Option<&str>) -> String {
        let secrets: Vec<_> = self.token.as_deref().into_iter().chain(secret).collect();
        crate::secret::server_text(text, &secrets, MAX_ERROR_CHARS)
    }

    fn request(&self, method: Method, path: &[&str]) -> Result<RequestBuilder, Failure> {
        self.request_with_query(method, path, None)
    }

    fn request_with_query(
        &self,
        method: Method,
        path: &[&str],
        query: Option<(&str, &str)>,
    ) -> Result<RequestBuilder, Failure> {
        let client = match self.client.get() {
            Some(client) => client,
            None => {
                let built = client()?;
                self.client.get_or_init(|| built)
            }
        };
        if path.iter().any(|part| matches!(*part, "" | "." | "..")) {
            return Err(Failure::LocalSetup(
                "Invalid route for the remote store.".into(),
            ));
        }
        let mut url = self.url.clone();
        url.path_segments_mut()
            .expect("HTTP URL has path segments")
            .pop_if_empty()
            .extend(path);
        if let Some((name, value)) = query {
            url.query_pairs_mut().append_pair(name, value);
        }
        let request = client.request(method, url);
        Ok(match self.token.as_deref() {
            Some(token) => request.bearer_auth(token),
            None => request,
        })
    }

    async fn refused(&self, response: Response, secret: Option<&str>) -> Failure {
        let status = response.status();
        if status.is_server_error() {
            return Failure::ServerOutage(format!(
                "The remote store answered HTTP {}.",
                status.as_u16()
            ));
        }
        let detail = if status.is_client_error() {
            response
                .json::<ErrorBody>()
                .await
                .ok()
                .map(|body| self.diagnostic(&body.error, secret))
        } else {
            None
        };
        let message = match detail {
            Some(detail) => format!(
                "The remote store answered HTTP {}: {detail}",
                status.as_u16()
            ),
            None => format!("The remote store answered HTTP {}.", status.as_u16()),
        };
        Failure::HttpRefusal { status, message }
    }

    async fn send(&self, request: RequestBuilder) -> Result<Response, Failure> {
        let response = request.send().await.map_err(transport)?;
        if response.status().is_success() {
            Ok(response)
        } else {
            Err(self.refused(response, None).await)
        }
    }

    async fn json<T: DeserializeOwned>(response: Response, route: &str) -> Result<T, Failure> {
        // reqwest uses the same decode error for an interrupted body and malformed JSON.
        // Read first so an interrupted R2 stream fails open, while bad JSON fails closed.
        let bytes = response.bytes().await.map_err(|error| {
            Failure::Transport(format!(
                "Remote store response was interrupted: {}",
                error.without_url()
            ))
        })?;
        serde_json::from_slice(&bytes)
            .map_err(|_| Failure::LocalSetup(format!("Invalid remote {route} response.")))
    }

    pub(crate) async fn whoami(&self) -> Result<Identity, Failure> {
        let response = self
            .send(self.request(Method::GET, &["v1", "whoami"])?)
            .await?;
        let identity: Identity = Self::json(response, "whoami").await?;
        if matches!(
            (self.token_source(), &identity),
            (TokenSource::Env, Identity::User { .. })
        ) {
            return Err(Failure::LocalSetup(
                "ARTIFACTIZE_REMOTE_TOKEN must be a team CI token.".into(),
            ));
        }
        Ok(identity)
    }

    pub(crate) fn selected_team(&self, identity: &Identity) -> Option<TeamSummary> {
        match identity {
            Identity::Ci { team, .. } => Some(team.clone()),
            Identity::User { teams, .. } => self.user_team(teams).map(Into::into),
        }
    }

    fn user_team<'a>(&self, teams: &'a [Team]) -> Option<&'a Team> {
        match teams {
            [team] => Some(team),
            _ => self
                .team_id
                .as_ref()
                .and_then(|id| teams.iter().find(|team| &team.id == id)),
        }
    }

    /// Decode records independently at the HTTP boundary, including their map key.
    pub(crate) async fn lookup(
        &self,
        team: &str,
        keys: &[ReuseKey],
    ) -> Result<Vec<Result<Record, String>>, Failure> {
        #[derive(Deserialize)]
        struct Found {
            records: BTreeMap<String, Box<RawValue>>,
        }
        let mut entries = Vec::new();
        for chunk in keys.chunks(MAX_LOOKUP_KEYS) {
            let request = self
                .request(Method::POST, &["v1", "teams", team, "lookup"])?
                .json(&json!({ "keys": chunk }));
            let found: Found = Self::json(self.send(request).await?, "lookup").await?;
            entries.extend(found.records.into_iter().map(|(key, raw)| {
                let record: Record = serde_json::from_str(raw.get())
                    .map_err(|error| self.diagnostic(&error.to_string(), None))?;
                if key != record.key.as_str()
                    || !chunk.iter().any(|requested| requested == &record.key)
                {
                    return Err("the store returned an unrequested or mismatched key".into());
                }
                Ok(record)
            }));
        }
        Ok(entries)
    }

    pub(crate) async fn publish(&self, team: &str, record: &Record) -> Result<(), Failure> {
        let request = self
            .request(Method::PUT, &["v1", "teams", team, "entries", &record.key])?
            .json(record);
        Self::json::<Published>(self.send(request).await?, "publish")
            .await
            .map(|_| ())
    }
}

/// What `remote status` reports, excluding credentials.
#[derive(Debug, Clone)]
pub struct Status {
    pub url: String,
    pub share: Share,
    pub token_source: TokenSource,
    pub connection: Connection,
}

#[derive(Debug, Clone)]
pub enum Connection {
    SignedOut,
    SignedIn {
        principal: String,
        scopes: Vec<Scope>,
        identity: Identity,
        selected_team: Option<TeamSummary>,
    },
    Refused {
        error: String,
    },
    Unreachable {
        error: String,
    },
}

impl Status {
    pub fn signed_in(&self) -> bool {
        matches!(self.connection, Connection::SignedIn { .. })
    }
    pub fn reachable(&self) -> bool {
        matches!(
            self.connection,
            Connection::SignedIn { .. } | Connection::Refused { .. }
        )
    }
    pub fn error(&self) -> Option<&str> {
        match &self.connection {
            Connection::SignedIn { .. } | Connection::SignedOut => None,
            Connection::Refused { error } | Connection::Unreachable { error } => Some(error),
        }
    }
}

impl Serialize for Status {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire<'a> {
            url: &'a str,
            share: Share,
            token_source: TokenSource,
            reachable: bool,
            principal: Option<&'a str>,
            scopes: Option<&'a [Scope]>,
            identity: Option<&'a Identity>,
            selected_team: Option<&'a TeamSummary>,
            error: Option<&'a str>,
        }
        let (principal, scopes, identity, selected_team) = match &self.connection {
            Connection::SignedIn {
                principal,
                scopes,
                identity,
                selected_team,
            } => (
                Some(principal.as_str()),
                Some(scopes.as_slice()),
                Some(identity),
                selected_team.as_ref(),
            ),
            _ => (None, None, None, None),
        };
        Wire {
            url: &self.url,
            share: self.share,
            token_source: self.token_source,
            reachable: self.reachable(),
            principal,
            scopes,
            identity,
            selected_team,
            error: self.error(),
        }
        .serialize(serializer)
    }
}

/// Resolve local settings; contact the store only to check an existing credential.
pub async fn status(state: Option<&Path>, repo: Option<&Path>) -> Result<Option<Status>, String> {
    let Some(remote) = remote(state, repo)? else {
        return Ok(None);
    };
    let connection = if remote.token_source() == TokenSource::None {
        Connection::SignedOut
    } else {
        match remote.whoami().await {
            Ok(identity) => Connection::SignedIn {
                principal: identity.principal().to_owned(),
                scopes: identity.scopes().to_vec(),
                selected_team: remote.selected_team(&identity),
                identity,
            },
            Err(Failure::HttpRefusal { message: error, .. } | Failure::ServerOutage(error)) => {
                Connection::Refused { error }
            }
            Err(failure) => Connection::Unreachable {
                error: failure.into(),
            },
        }
    };
    Ok(Some(Status {
        url: remote.url.to_string(),
        share: remote.share,
        token_source: remote.token_source(),
        connection,
    }))
}

#[cfg(test)]
mod tests;
