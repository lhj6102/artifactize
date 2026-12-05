//! User-configured MCP servers. Secret values are write-only across the Chat API.
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    str::FromStr,
};

/// A name that can be used as a server identifier by ACP agents.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Name(String);

impl Name {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Name {
    type Err = String;
    fn from_str(text: &str) -> Result<Self, String> {
        // Leave room for an agent to qualify the name with a tool or server prefix.
        const MAX_NAME_BYTES: usize = 64;
        if text.is_empty()
            || text.len() > MAX_NAME_BYTES
            || !text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(format!(
                "MCP server names must be 1–{MAX_NAME_BYTES} ASCII letters, digits, hyphens or underscores."
            ));
        }
        Ok(Self(text.to_owned()))
    }
}

impl TryFrom<String> for Name {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}
impl From<Name> for String {
    fn from(name: Name) -> Self {
        name.0
    }
}

/// Installed command or project root, using the native, lossless path encoding.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AbsolutePath(PathBuf);

impl AbsolutePath {
    pub fn new(path: PathBuf) -> Result<Self, String> {
        if !crate::platform::is_absolute(&path) {
            return Err("MCP commands and project roots must be absolute paths.".into());
        }
        Ok(Self(path))
    }
    pub fn as_path(&self) -> &Path {
        &self.0
    }
}
impl TryFrom<String> for AbsolutePath {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        Self::new(
            artifactize_foundation::platform::files::path_from_text(&text)
                .map_err(|err| err.to_string())?,
        )
    }
}
impl From<AbsolutePath> for String {
    fn from(path: AbsolutePath) -> Self {
        crate::platform::path_text(&path.0)
    }
}

/// HTTP(S) endpoint. Authentication belongs in write-only headers, not in URL userinfo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Endpoint(url::Url);

impl Endpoint {
    pub fn as_url(&self) -> &url::Url {
        &self.0
    }
}
impl FromStr for Endpoint {
    type Err = String;
    fn from_str(text: &str) -> Result<Self, String> {
        let invalid =
            || "Enter an HTTP or HTTPS MCP URL without credentials or a fragment.".to_owned();
        let url = url::Url::parse(text).map_err(|_| invalid())?;
        if !matches!(url.scheme(), "https" | "http")
            || !url.has_host()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(invalid());
        }
        Ok(Self(url))
    }
}
impl TryFrom<String> for Endpoint {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}
impl From<Endpoint> for String {
    fn from(endpoint: Endpoint) -> Self {
        endpoint.0.into()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Scope {
    AllProjects,
    Projects { roots: Vec<AbsolutePath> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Transport {
    Stdio {
        command: AbsolutePath,
        args: Vec<String>,
    },
    Http {
        url: Endpoint,
    },
    Sse {
        url: Endpoint,
    },
}

impl Transport {
    pub fn kind(&self) -> TransportKind {
        match self {
            Self::Stdio { .. } => TransportKind::Stdio,
            Self::Http { .. } => TransportKind::Http,
            Self::Sse { .. } => TransportKind::Sse,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TransportKind {
    Stdio,
    Http,
    Sse,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    #[serde(default)]
    pub http: bool,
    #[serde(default)]
    pub sse: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Server {
    pub name: Name,
    pub enabled: bool,
    pub scope: Scope,
    pub transport: Transport,
    /// Environment variable names for stdio, or HTTP header names; never values.
    pub secret_keys: Vec<String>,
}

/// On edit, omitted keys keep their values and explicit nulls remove them. Changing
/// transport discards old values; a secret won't move from an env var to a header.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Edit {
    pub name: Name,
    pub enabled: bool,
    pub scope: Scope,
    pub transport: Transport,
    #[serde(default)]
    pub secrets: BTreeMap<String, Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectOverride {
    pub root: AbsolutePath,
    pub enabled: bool,
}

/// Participation of a configured Chat plugin. It isn't a user MCP entry and cannot be
/// edited or removed through MCP management.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSetting {
    pub enabled: bool,
    pub projects: Vec<ProjectOverride>,
}

impl Default for PluginSetting {
    fn default() -> Self {
        Self {
            enabled: true,
            projects: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub servers: Vec<Server>,
    pub plugin: PluginSetting,
    pub plugin_enabled: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub enabled_plugins: Vec<String>,
    pub skipped: Vec<SkippedServer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedServer {
    pub name: Name,
    pub transport: TransportKind,
    pub reason: SkipReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SkipReason {
    UnsupportedTransport,
    ConfiguredPluginName,
}
