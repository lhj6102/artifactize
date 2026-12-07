//! MCP settings are private daemon state, not repository or agent configuration.
use super::{Error, Receipts};
use artifactize_acp::{
    catalog::SecretEnvValue,
    transport::{McpCapabilities, McpEnv, McpRemoteTransport, McpServer},
};
use artifactize_chat_client::mcp::{self, AbsolutePath, Name, Scope, Transport};
use artifactize_provider::secret::Inventory;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    servers: BTreeMap<Name, SavedServer>,
    plugins: BTreeMap<Name, mcp::PluginSetting>,
}

#[derive(Serialize, Deserialize)]
struct SavedServer {
    enabled: bool,
    scope: Scope,
    transport: Transport,
    secrets: BTreeMap<String, SecretEnvValue>,
}

impl SavedServer {
    fn view(&self, name: Name) -> mcp::Server {
        mcp::Server {
            name,
            enabled: self.enabled,
            scope: self.scope.clone(),
            transport: self.transport.clone(),
            secret_keys: self.secrets.keys().cloned().collect(),
        }
    }

    fn wire(self, name: &Name) -> McpServer {
        let name = name.as_str().to_owned();
        let values = self
            .secrets
            .into_iter()
            .map(|(name, value)| McpEnv {
                name,
                value: value.expose().to_owned(),
            })
            .collect();
        let remote = |transport, url: mcp::Endpoint, headers| McpServer::Remote {
            name: name.clone(),
            transport,
            url: url.as_url().clone(),
            headers,
        };
        match self.transport {
            Transport::Stdio { command, args } => McpServer::Stdio {
                name,
                command: command.as_path().to_owned(),
                args,
                env: values,
            },
            Transport::Http { url } => remote(McpRemoteTransport::Http, url, values),
            Transport::Sse { url } => remote(McpRemoteTransport::Sse, url, values),
        }
    }
}

fn load(db: &Connection) -> Result<Saved, Error> {
    let data: Option<String> = db
        .query_row(
            "SELECT data FROM chat_mcp_settings WHERE slot=1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(data
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?
        .unwrap_or_default())
}

impl Receipts {
    async fn change_mcp<T: Send + 'static>(
        &self,
        change: impl FnOnce(&mut Saved) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, String> {
        // The daemon owns this connection; no other operation can interleave with the read and write.
        self.call(move |db| {
            let mut saved = load(db)?;
            let reply = change(&mut saved)?;
            db.execute(
                "INSERT OR REPLACE INTO chat_mcp_settings(slot, data) VALUES(1, ?1)",
                [serde_json::to_string(&saved)?],
            )?;
            Ok::<_, Error>(reply)
        })
        .await
    }

    pub(crate) async fn mcp_settings(
        &self,
        plugin: Name,
        project: Option<AbsolutePath>,
    ) -> Result<mcp::Settings, String> {
        let project =
            crate::task::blocking(move || project.map(normalize_root).transpose()).await??;
        self.call(move |db| {
            let saved = load(db)?;
            let plugin = saved.plugins.get(&plugin).cloned().unwrap_or_default();
            Ok::<_, Error>(mcp::Settings {
                servers: saved
                    .servers
                    .iter()
                    .map(|(name, server)| server.view(name.clone()))
                    .collect(),
                plugin_enabled: plugin_enabled(
                    &plugin,
                    project.as_ref().map(AbsolutePath::as_path),
                ),
                plugin,
            })
        })
        .await
    }

    pub(crate) async fn save_mcp(
        &self,
        old: Option<Name>,
        edit: mcp::Edit,
    ) -> Result<mcp::Server, String> {
        let edit = crate::task::blocking(move || validate_edit(edit)).await??;
        self.change_mcp(move |saved| {
            let (name, mut server, changes) = edit;
            if old.as_ref() != Some(&name) && saved.servers.contains_key(&name) {
                return Err(Error::Invalid(
                    "An MCP server already has that name.".into(),
                ));
            }
            if let Some(old) = old {
                let previous = saved.servers.remove(&old).ok_or_else(missing)?;
                if previous.transport.kind() == server.transport.kind() {
                    server.secrets = previous.secrets;
                }
            }
            for (key, value) in changes {
                server
                    .secrets
                    .retain(|previous, _| !same_secret_key(&server.transport, previous, &key));
                if let Some(value) = value {
                    server.secrets.insert(key, value);
                }
            }
            let view = server.view(name.clone());
            saved.servers.insert(name, server);
            Ok(view)
        })
        .await
    }

    pub(crate) async fn remove_mcp(&self, name: Name) -> Result<bool, String> {
        self.change_mcp(move |saved| Ok(saved.servers.remove(&name).is_some()))
            .await
    }

    pub(crate) async fn enable_mcp(
        &self,
        name: Name,
        enabled: bool,
    ) -> Result<mcp::Server, String> {
        self.change_mcp(move |saved| {
            let server = saved.servers.get_mut(&name).ok_or_else(missing)?;
            server.enabled = enabled;
            Ok(server.view(name))
        })
        .await
    }

    pub(crate) async fn enable_mcp_plugin(
        &self,
        name: Name,
        project: Option<AbsolutePath>,
        enabled: Option<bool>,
    ) -> Result<(), String> {
        let project =
            crate::task::blocking(move || project.map(normalize_root).transpose()).await??;
        self.change_mcp(move |saved| {
            let plugin = saved.plugins.entry(name).or_default();
            if let Some(root) = project {
                plugin.projects.retain(|entry| entry.root != root);
                if let Some(enabled) = enabled {
                    plugin.projects.push(mcp::ProjectOverride { root, enabled });
                }
            } else {
                plugin.enabled = enabled.ok_or_else(|| {
                    Error::Invalid("Choose whether the plugin is enabled by default.".into())
                })?;
            }
            Ok(())
        })
        .await
    }

    pub(crate) async fn mcp_for_project(
        &self,
        workspace: &Path,
        checkout: &crate::repository::Identity,
    ) -> Result<ProjectMcp, String> {
        let root = project_root(workspace, checkout).to_owned();
        self.call(move |db| {
            Ok::<_, Error>(ProjectMcp {
                root,
                saved: load(db)?,
            })
        })
        .await
    }
}

fn missing() -> Error {
    Error::Invalid("That MCP server no longer exists.".into())
}

type SecretEdits = BTreeMap<String, Option<SecretEnvValue>>;

fn validate_edit(edit: mcp::Edit) -> Result<(Name, SavedServer, SecretEdits), String> {
    let scope = match edit.scope {
        Scope::AllProjects => Scope::AllProjects,
        Scope::Projects { roots } => {
            if roots.is_empty() {
                return Err("Choose one or more project roots, or use all projects.".into());
            }
            Scope::Projects {
                roots: roots
                    .into_iter()
                    .map(normalize_root)
                    .collect::<Result<BTreeSet<_>, _>>()?
                    .into_iter()
                    .collect(),
            }
        }
    };
    let stdio = matches!(&edit.transport, Transport::Stdio { .. });
    if let Transport::Stdio { args, .. } = &edit.transport
        && args.iter().any(|arg| arg.contains('\0'))
    {
        return Err("MCP command arguments cannot contain NUL bytes.".into());
    }
    let mut secrets = BTreeMap::new();
    for (key, value) in edit.secrets {
        let key = if stdio {
            if key.is_empty() || key.contains(['=', '\0']) {
                return Err("Invalid MCP environment variable name.".into());
            }
            key
        } else {
            if key.is_empty()
                || !key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
            {
                return Err("Invalid MCP HTTP header name.".into());
            }
            if value
                .as_ref()
                .is_some_and(|value| value.bytes().any(|b| (b < b' ' && b != b'\t') || b == 127))
            {
                return Err("Invalid MCP HTTP header value.".into());
            }
            key.to_ascii_lowercase()
        };
        let value = value.as_deref().map(SecretEnvValue::parse).transpose()?;
        if secrets
            .keys()
            .any(|previous: &String| same_secret_key(&edit.transport, previous, &key))
        {
            return Err("Duplicate MCP secret name.".into());
        }
        secrets.insert(key, value);
    }
    Ok((
        edit.name,
        SavedServer {
            enabled: edit.enabled,
            scope,
            transport: edit.transport,
            secrets: BTreeMap::new(),
        },
        secrets,
    ))
}

fn same_secret_key(transport: &Transport, left: &str, right: &str) -> bool {
    match transport {
        Transport::Stdio { .. } => {
            crate::platform::environment::same_name(left.as_ref(), right.as_ref())
        }
        Transport::Http { .. } | Transport::Sse { .. } => left == right, // header names are saved lowercase
    }
}

fn project_root<'a>(workspace: &'a Path, checkout: &'a crate::repository::Identity) -> &'a Path {
    // Chat groups linked worktrees by their common Git directory, not the active checkout.
    // For ordinary repositories expose the parent project folder rather than its .git folder.
    match checkout.common_dir.as_deref() {
        Some(common) if common.ends_with(".git") => common.parent().unwrap_or(common),
        Some(common) => common,
        None => workspace,
    }
}

fn normalize_root(root: AbsolutePath) -> Result<AbsolutePath, String> {
    let path = crate::workspace::canonical_target(root.as_path()).map_err(|err| err.to_string())?;
    let checkout = crate::repository::identify(&path);
    AbsolutePath::new(project_root(&path, &checkout).to_owned())
}

fn plugin_enabled(plugin: &mcp::PluginSetting, project: Option<&Path>) -> bool {
    plugin
        .projects
        .iter()
        .find(|entry| Some(entry.root.as_path()) == project)
        .map_or(plugin.enabled, |entry| entry.enabled)
}

pub(crate) struct ProjectMcp {
    root: std::path::PathBuf,
    saved: Saved,
}

impl ProjectMcp {
    pub(crate) fn plugin_enabled(&self, name: &str) -> bool {
        name.parse::<Name>()
            .ok()
            .and_then(|name| self.saved.plugins.get(&name))
            .is_none_or(|plugin| plugin_enabled(plugin, Some(&self.root)))
    }

    pub(crate) fn select(
        self,
        plugins: &[artifactize_chat_client::settings::Plugin],
    ) -> SessionMcp {
        let mut session = SessionMcp::default();
        for (name, server) in self.saved.servers {
            if !server.enabled
                || !match &server.scope {
                    Scope::AllProjects => true,
                    Scope::Projects { roots } => {
                        roots.iter().any(|root| root.as_path() == self.root)
                    }
                }
            {
                continue;
            }
            let transport = server.transport.kind();
            if plugins.iter().any(|plugin| plugin.name == name.as_str())
                || name.as_str() == crate::plugins::SKILLS_SERVER
            {
                session.skipped.push(mcp::SkippedServer {
                    name,
                    transport,
                    reason: mcp::SkipReason::ConfiguredPluginName,
                });
            } else {
                session.servers.push((server.wire(&name), name, transport));
            }
        }
        session
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SessionMcp {
    servers: Vec<(McpServer, Name, mcp::TransportKind)>,
    skipped: Vec<mcp::SkippedServer>,
}

impl SessionMcp {
    pub(crate) fn has_servers(&self) -> bool {
        !self.servers.is_empty()
    }

    pub(crate) fn secrets(&self) -> Inventory {
        let mut inventory = Inventory::default();
        for (server, _, _) in &self.servers {
            let values = match server {
                McpServer::Stdio { env, .. } => env,
                McpServer::Remote { headers, .. } => headers,
            };
            for value in values {
                inventory.include_declared(value.value.clone());
                // Agent errors often quote just the token, not the Authorization scheme.
                if let McpServer::Remote { .. } = server
                    && value.name.eq_ignore_ascii_case("authorization")
                    && let Some((_, credential)) = value.value.split_once(' ')
                {
                    inventory.include_declared(credential.trim().to_owned());
                }
            }
        }
        inventory
    }

    pub(crate) fn for_agent(
        &self,
        relays: &[McpServer],
        capabilities: McpCapabilities,
    ) -> (Vec<McpServer>, mcp::Session) {
        let mut servers = relays.to_vec();
        let mut skipped = self.skipped.clone();
        for (server, name, transport) in &self.servers {
            if capabilities.supports(server) {
                servers.push(server.clone());
            } else {
                skipped.push(mcp::SkippedServer {
                    name: name.clone(),
                    transport: *transport,
                    reason: mcp::SkipReason::UnsupportedTransport,
                });
            }
        }
        (
            servers,
            mcp::Session {
                enabled_plugins: relays
                    .iter()
                    .map(|server| server.name().to_owned())
                    .collect(),
                skipped,
            },
        )
    }
}
