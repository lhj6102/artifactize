//! MCP settings project the daemon's typed API into desktop IPC. The built-in server is
//! the ordinary configured Chat plugin, pinned and identified by the desktop, not the daemon.
use super::{plugin, unexpected};
use crate::{App, Failure, browse::PathKey};
use artifactize_chat_client::{self as client, Reply, Request, mcp};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeMap;

#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ChatMcpScope {
    AllProjects,
    Projects { roots: Vec<PathKey> },
}

#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ChatMcpTransport {
    Stdio { command: PathKey, args: Vec<String> },
    Http { url: String },
    Sse { url: String },
}

#[derive(Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatMcpEdit {
    pub name: String,
    pub enabled: bool,
    pub scope: ChatMcpScope,
    pub transport: ChatMcpTransport,
    /// Omit a key to keep it, or send null to clear it. A transport change clears old values.
    #[serde(default)]
    pub secrets: BTreeMap<String, Option<String>>,
}

fn absolute(path: PathKey) -> Result<mcp::AbsolutePath, String> {
    mcp::AbsolutePath::new(path.to_path())
}

fn path_key(path: &mcp::AbsolutePath) -> PathKey {
    PathKey::new(path.as_path())
}

fn user_name(name: &str) -> Result<mcp::Name, String> {
    if name.eq_ignore_ascii_case(plugin::NAME) {
        return Err("The built-in Artifactize MCP server can only be enabled or disabled.".into());
    }
    name.parse()
}

impl TryFrom<ChatMcpEdit> for mcp::Edit {
    type Error = String;
    fn try_from(edit: ChatMcpEdit) -> Result<Self, String> {
        let name = user_name(&edit.name)?;
        let scope = match edit.scope {
            ChatMcpScope::AllProjects => mcp::Scope::AllProjects,
            ChatMcpScope::Projects { roots } => mcp::Scope::Projects {
                roots: roots.into_iter().map(absolute).collect::<Result<_, _>>()?,
            },
        };
        let transport = match edit.transport {
            ChatMcpTransport::Stdio { command, args } => mcp::Transport::Stdio {
                command: absolute(command)?,
                args,
            },
            ChatMcpTransport::Http { url } => mcp::Transport::Http { url: url.parse()? },
            ChatMcpTransport::Sse { url } => mcp::Transport::Sse { url: url.parse()? },
        };
        Ok(Self {
            name,
            enabled: edit.enabled,
            scope,
            transport,
            secrets: edit.secrets,
        })
    }
}

#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatMcpServer {
    pub name: String,
    pub enabled: bool,
    pub scope: ChatMcpScope,
    pub transport: ChatMcpTransport,
    pub secret_keys: Vec<String>,
}

impl From<mcp::Server> for ChatMcpServer {
    fn from(server: mcp::Server) -> Self {
        Self {
            name: server.name.into(),
            enabled: server.enabled,
            scope: match server.scope {
                mcp::Scope::AllProjects => ChatMcpScope::AllProjects,
                mcp::Scope::Projects { roots } => ChatMcpScope::Projects {
                    roots: roots.iter().map(path_key).collect(),
                },
            },
            transport: match server.transport {
                mcp::Transport::Stdio { command, args } => ChatMcpTransport::Stdio {
                    command: path_key(&command),
                    args,
                },
                mcp::Transport::Http { url } => ChatMcpTransport::Http { url: url.into() },
                mcp::Transport::Sse { url } => ChatMcpTransport::Sse { url: url.into() },
            },
            secret_keys: server.secret_keys,
        }
    }
}

#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatMcpProjectOverride {
    pub root: PathKey,
    pub enabled: bool,
}

#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatMcpBuiltIn {
    pub name: String,
    /// Effective for the project passed to `chat_mcp_list`, or the default when omitted.
    pub enabled: bool,
    pub enabled_by_default: bool,
    pub project_overrides: Vec<ChatMcpProjectOverride>,
    /// When false, a new Chat there won't emit Artifactize Run references.
    pub run_references_available: bool,
}

#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatMcpSettings {
    pub built_in: ChatMcpBuiltIn,
    pub servers: Vec<ChatMcpServer>,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ChatMcpTransportKind {
    Stdio,
    Http,
    Sse,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ChatMcpSkipReason {
    UnsupportedTransport,
    ConfiguredPluginName,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatMcpSkippedServer {
    pub name: String,
    pub transport: ChatMcpTransportKind,
    pub reason: ChatMcpSkipReason,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatSessionMcp {
    pub run_references_available: bool,
    pub skipped: Vec<ChatMcpSkippedServer>,
}

impl From<mcp::Session> for ChatSessionMcp {
    fn from(session: mcp::Session) -> Self {
        Self {
            run_references_available: session
                .enabled_plugins
                .iter()
                .any(|name| name == plugin::NAME),
            skipped: session
                .skipped
                .into_iter()
                .map(|entry| ChatMcpSkippedServer {
                    name: entry.name.into(),
                    transport: match entry.transport {
                        mcp::TransportKind::Stdio => ChatMcpTransportKind::Stdio,
                        mcp::TransportKind::Http => ChatMcpTransportKind::Http,
                        mcp::TransportKind::Sse => ChatMcpTransportKind::Sse,
                    },
                    reason: match entry.reason {
                        mcp::SkipReason::UnsupportedTransport => {
                            ChatMcpSkipReason::UnsupportedTransport
                        }
                        mcp::SkipReason::ConfiguredPluginName => {
                            ChatMcpSkipReason::ConfiguredPluginName
                        }
                    },
                })
                .collect(),
        }
    }
}

#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatMcpCapabilities {
    pub stdio: bool,
    pub http: bool,
    pub sse: bool,
}

fn builtin_name() -> mcp::Name {
    plugin::NAME.parse().expect("built-in MCP name is valid")
}

#[tauri::command]
#[specta::specta]
pub async fn chat_mcp_list(
    app: tauri::State<'_, App>,
    project: Option<PathKey>,
) -> Result<ChatMcpSettings, Failure> {
    let project = project
        .map(absolute)
        .transpose()
        .map_err(Failure::Invalid)?;
    let Reply::McpSettings(settings) = app
        .chat
        .call(Request::McpSettings {
            plugin: builtin_name(),
            project,
        })
        .await
        .map_err(Failure::Setting)?
    else {
        return Err(Failure::Setting(unexpected()));
    };
    Ok(ChatMcpSettings {
        built_in: ChatMcpBuiltIn {
            name: plugin::NAME.to_owned(),
            enabled: settings.plugin_enabled,
            enabled_by_default: settings.plugin.enabled,
            run_references_available: settings.plugin_enabled,
            project_overrides: settings
                .plugin
                .projects
                .into_iter()
                .map(|entry| ChatMcpProjectOverride {
                    root: path_key(&entry.root),
                    enabled: entry.enabled,
                })
                .collect(),
        },
        servers: settings.servers.into_iter().map(Into::into).collect(),
    })
}

#[tauri::command]
#[specta::specta]
pub async fn chat_mcp_add(
    app: tauri::State<'_, App>,
    server: ChatMcpEdit,
) -> Result<ChatMcpServer, Failure> {
    let server = server.try_into().map_err(Failure::Invalid)?;
    save(&app, Request::McpAdd { server }).await
}

#[tauri::command]
#[specta::specta]
pub async fn chat_mcp_edit(
    app: tauri::State<'_, App>,
    name: String,
    server: ChatMcpEdit,
) -> Result<ChatMcpServer, Failure> {
    let name = user_name(&name).map_err(Failure::Invalid)?;
    let server = server.try_into().map_err(Failure::Invalid)?;
    save(&app, Request::McpEdit { name, server }).await
}

#[tauri::command]
#[specta::specta]
pub async fn chat_mcp_remove(app: tauri::State<'_, App>, name: String) -> Result<bool, Failure> {
    let name = user_name(&name).map_err(Failure::Invalid)?;
    let Reply::Flag(removed) = app
        .chat
        .call(Request::McpRemove { name })
        .await
        .map_err(Failure::Setting)?
    else {
        return Err(Failure::Setting(unexpected()));
    };
    Ok(removed)
}

#[tauri::command]
#[specta::specta]
pub async fn chat_mcp_set_enabled(
    app: tauri::State<'_, App>,
    name: String,
    enabled: bool,
) -> Result<ChatMcpServer, Failure> {
    let name = user_name(&name).map_err(Failure::Invalid)?;
    save(&app, Request::McpSetEnabled { name, enabled }).await
}

async fn save(app: &App, request: Request) -> Result<ChatMcpServer, Failure> {
    let Reply::McpServer(server) = app.chat.call(request).await.map_err(Failure::Setting)? else {
        return Err(Failure::Setting(unexpected()));
    };
    Ok(server.into())
}

/// Pass null as `enabled` to clear an override and inherit the default for this project.
#[tauri::command]
#[specta::specta]
pub async fn chat_mcp_set_builtin_enabled(
    app: tauri::State<'_, App>,
    project: Option<PathKey>,
    enabled: Option<bool>,
) -> Result<(), Failure> {
    let project = project
        .map(absolute)
        .transpose()
        .map_err(Failure::Invalid)?;
    if project.is_none() && enabled.is_none() {
        return Err(Failure::Invalid(
            "Choose whether the built-in server is enabled by default.".into(),
        ));
    }
    match app
        .chat
        .call(Request::McpSetPluginEnabled {
            name: builtin_name(),
            project,
            enabled,
        })
        .await
        .map_err(Failure::Setting)?
    {
        Reply::Accepted => Ok(()),
        _ => Err(Failure::Setting(unexpected())),
    }
}

/// No cached initialize answer is distinct from stdio-only. Refresh uses the agent's
/// existing isolated probe path; it never launches the agent in a project.
#[tauri::command]
#[specta::specta]
pub async fn chat_mcp_capabilities(
    app: tauri::State<'_, App>,
    agent: String,
    refresh: bool,
) -> Result<Option<ChatMcpCapabilities>, Failure> {
    let agent: client::AgentId = agent.parse().map_err(Failure::Invalid)?;
    let availability = if refresh {
        let Reply::AgentAvailability(availability) = app
            .chat
            .call(Request::Probe {
                agent,
                refresh: true,
            })
            .await
            .map_err(Failure::Setting)?
        else {
            return Err(Failure::Setting(unexpected()));
        };
        Some(*availability)
    } else {
        let Reply::AgentCatalogues(mut catalogues) = app
            .chat
            .call(Request::CachedAgentCatalogues)
            .await
            .map_err(Failure::Setting)?
        else {
            return Err(Failure::Setting(unexpected()));
        };
        catalogues.remove(&agent)
    };
    Ok(match availability {
        Some(client::settings::AgentAvailability::Ready {
            mcp: Some(caps), ..
        }) => Some(ChatMcpCapabilities {
            stdio: true,
            http: caps.http,
            sse: caps.sse,
        }),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn typed_mcp_edit_accepts_a_remote_server_and_preserves_write_only_edits() {
        let draft: ChatMcpEdit = serde_json::from_value(json!({
            "name": "project-tools", "enabled": true, "scope": {"kind":"allProjects"},
            "transport": {"kind":"sse", "url":"https://example.invalid/events"},
            "secrets": {"Authorization":"Bearer fixture", "X-Old":null}
        }))
        .unwrap();
        let edit: mcp::Edit = draft.try_into().unwrap();
        assert!(
            matches!(edit.transport, mcp::Transport::Sse { url } if url.as_url().path() == "/events")
        );
        assert_eq!(
            edit.secrets["Authorization"].as_deref(),
            Some("Bearer fixture")
        );
        assert_eq!(edit.secrets["X-Old"], None);
    }

    #[test]
    fn ipc_rejects_builtin_edits_relative_commands_and_urls_with_credentials() {
        let validate = |name, transport| {
            let draft: ChatMcpEdit = serde_json::from_value(json!({
                "name": name, "enabled": true, "scope": {"kind":"allProjects"}, "transport": transport,
            })).unwrap();
            mcp::Edit::try_from(draft).err().unwrap()
        };
        assert!(
            validate(
                "artifactize",
                json!({"kind":"http", "url":"https://example.invalid"})
            )
            .contains("built-in")
        );
        assert!(
            validate(
                "local",
                json!({"kind":"stdio", "command":"./tool", "args":[]})
            )
            .contains("absolute")
        );
        assert!(
            validate(
                "remote",
                json!({"kind":"http", "url":"https://user:no-display@example.invalid/mcp"})
            )
            .contains("without credentials")
        );
    }
}
