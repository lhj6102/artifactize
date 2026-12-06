//! A single native plugin catalog for both Chat targets. Tool execution is delegated to the
//! standard MCP client; the host has no server-specific paths.
use crate::{
    agent::session::{Kind, Recorder},
    children, platform,
    types::SessionId,
};
use artifactize_chat_client::{Link, platform::Owner, settings::Plugin};
use artifactize_foundation::platform::private::{PinnedDir, PinnedFile};
use artifactize_provider::secret::Inventory;
use rmcp::{
    ClientHandler, RoleClient, ServiceExt,
    model::*,
    service::{RequestContext, RunningService, ServiceError},
};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    io::{self, Read, Write},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::sync::Notify;

pub(crate) mod relay;
mod skills;
pub(crate) use skills::SERVER as SKILLS_SERVER;
mod tasks;
pub(crate) use skills::{Skills, TOOL as LOAD_SKILL};
pub(crate) use tasks::recover;

const PLUGINS: &str = "plugins.json";
/// Owner configuration documents and each saved Task must remain bounded on reopen.
const PRIVATE_RECORD_BYTES: u64 = 8 * 1024 * 1024;
/// A broken plugin cannot indefinitely block a new turn or start several more processes.
const EXCHANGE_LIMIT: Duration = Duration::from_secs(20);

pub(crate) fn load(owner: &Owner) -> Result<Vec<Plugin>, String> {
    Ok(read_file(owner.directory(), PLUGINS.as_ref())
        .map_err(string)?
        .unwrap_or_default())
}
pub(crate) fn save(owner: &Owner, plugins: &[Plugin]) -> Result<(), String> {
    let mut names = BTreeSet::new();
    for plugin in plugins {
        if plugin.name.is_empty()
            || !plugin
                .name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            || !names.insert(&plugin.name)
        {
            return Err(
                "Each plugin needs a distinct nonempty alphanumeric name (underscores allowed)."
                    .into(),
            );
        }
        let mut skills = BTreeSet::new();
        if plugin
            .skills
            .iter()
            .any(|skill| skill.name.trim().is_empty() || !skills.insert(&skill.name))
        {
            return Err("Each plugin needs distinct nonempty skill names.".into());
        }
        if !artifactize_chat_client::platform::is_absolute(&plugin.command) {
            return Err("A plugin command must be an absolute executable path.".into());
        }
        if plugin
            .env
            .keys()
            .any(|key| key.is_empty() || key.contains(['=', '\0']))
        {
            return Err("Invalid plugin environment variable name.".into());
        }
    }
    save_file(owner.directory(), PLUGINS.as_ref(), &plugins).map_err(string)
}

pub(crate) fn read_file<T: DeserializeOwned>(
    directory: &PinnedDir,
    name: &OsStr,
) -> io::Result<Option<T>> {
    let file = match directory.file(name, PinnedFile::Read) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(PRIVATE_RECORD_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > PRIVATE_RECORD_BYTES {
        return Err(io::Error::other(
            "Private Chat record exceeds its size limit",
        ));
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(io::Error::other)
}
pub(crate) fn save_file(
    directory: &PinnedDir,
    name: &OsStr,
    value: &impl Serialize,
) -> io::Result<()> {
    let data = serde_json::to_vec(value).map_err(io::Error::other)?;
    if data.len() as u64 > PRIVATE_RECORD_BYTES {
        return Err(io::Error::other(
            "Private Chat record exceeds its size limit",
        ));
    }
    directory.replace(name, |file| file.write_all(&data))
}

#[derive(Clone)]
pub(crate) struct Turn {
    pub owner: artifactize_chat_client::platform::Owner,
    pub state: PathBuf,
    pub workspace: PathBuf,
    pub session: SessionId,
    pub send: usize,
    pub change: Arc<Notify>,
    pub active: tokio_util::task::TaskTracker,
    pub shutdown: tokio_util::sync::CancellationToken,
    pub mcp_secrets: artifactize_provider::secret::Inventory,
}
impl Turn {
    fn inventory(&self) -> artifactize_provider::secret::Inventory {
        let mut inventory = crate::inventory(&self.state);
        inventory.merge(self.mcp_secrets.clone());
        inventory
    }

    fn append(&self, kind: Kind) -> Result<(), String> {
        let mut recorder = Recorder::chat(&self.owner, &self.session, self.send)?;
        recorder.observe(self.change.clone());
        recorder.include_inventory(self.mcp_secrets.clone());
        recorder.event(kind);
        recorder.check_saved()
    }
}

struct Roots {
    uri: String,
}
#[expect(
    deprecated,
    reason = "Stdio MCP uses initialize and supports workspace roots for earlier negotiated versions"
)]
impl ClientHandler for Roots {
    fn get_info(&self) -> ClientConfig {
        let mut capabilities = ClientCapabilities::default();
        capabilities.extensions = Some([(TASKS_EXTENSION_ID.to_owned(), JsonObject::new())].into());
        capabilities.roots = Some(RootsCapabilities::default());
        ClientConfig::new(capabilities, Implementation::from_build_env())
    }
    async fn list_roots(
        &self,
        _context: RequestContext<RoleClient>,
    ) -> Result<ListRootsResult, rmcp::ErrorData> {
        Ok(ListRootsResult::new(vec![Root::new(self.uri.clone())]))
    }
}
struct Host {
    service: RunningService<RoleClient, Roots>,
    _child: children::ChildLease,
}
impl Host {
    async fn connect(turn: &Turn, plugin: &Plugin) -> Result<Self, String> {
        let inventory = turn.inventory();
        if plugin.args.iter().any(|arg| inventory.contains(arg))
            || inventory.contains(&platform::path_text(&plugin.command))
        {
            return Err("A plugin command or argument contains a managed credential. Configure that credential explicitly as a plugin environment variable.".into());
        }
        let workspace = &turn.workspace;
        let mut environment = platform::environment::for_command();
        environment.retain(|_, value| !inventory.contains(&platform::os_text(value)));
        for (key, value) in &plugin.env {
            platform::environment::set(&mut environment, key, value);
        }
        platform::environment::strip_relative_path_entries(&mut environment);
        let path = platform::program::resolve_with(&plugin.command, workspace, |name| {
            platform::environment::lookup(&environment, name).map(ToOwned::to_owned)
        })
        .map_err(string)?;
        if inventory.contains(&platform::path_text(&path)) {
            return Err("A resolved plugin executable path contains a managed credential.".into());
        }
        let mut child =
            children::spawn_plugin(&turn.owner, &path, workspace, &plugin.args, &environment)
                .await
                .map_err(string)?;
        let write = child
            .child
            .stdin()
            .take()
            .expect("owned MCP stdin is piped");
        let read = child
            .child
            .stdout()
            .take()
            .expect("owned MCP stdout is piped");
        let mut stderr = child
            .child
            .stderr()
            .take()
            .expect("owned MCP stderr is piped");
        tokio::spawn(async move {
            let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
        });
        let uri = artifactize_chat_client::platform::directory_url(workspace)
            .ok_or("Workspace cannot be sent to MCP as a root.")?
            .to_string();
        let service = tokio::time::timeout(EXCHANGE_LIMIT, Roots { uri }.serve((read, write)))
            .await
            .map_err(string)?
            .map_err(string)?;
        Ok(Self {
            service,
            _child: child,
        })
    }
}

pub(crate) struct Catalog {
    tools: std::collections::BTreeMap<String, Offered>,
}
struct Offered {
    host: Arc<Host>,
    plugin: Plugin,
    tool: Tool,
}
impl Catalog {
    pub(crate) async fn connect(turn: &Turn, plugins: &[Plugin]) -> Self {
        let mut tools = std::collections::BTreeMap::new();
        for plugin in plugins {
            let try_connect = async {
                let host = Arc::new(Host::connect(turn, plugin).await?);
                let definitions =
                    tokio::time::timeout(EXCHANGE_LIMIT, host.service.list_all_tools())
                        .await
                        .map_err(string)?
                        .map_err(string)?;
                Ok::<_, String>((host, definitions))
            };
            match try_connect.await {
                Ok((host, definitions)) => {
                    for tool in definitions {
                        let combined = format!("{}__{}", plugin.name, tool.name);
                        // `__` can occur in either MCP name. Retain the historical alias
                        // where possible, but never drop a tool when aliases collide.
                        let alias = if tools.contains_key(&combined) {
                            (2..)
                                .map(|n| format!("{combined}__{n}"))
                                .find(|name| !tools.contains_key(name))
                                .expect("only finitely many configured tools exist")
                        } else {
                            combined
                        };
                        tools.insert(
                            alias,
                            Offered {
                                host: host.clone(),
                                plugin: plugin.clone(),
                                tool,
                            },
                        );
                    }
                }
                Err(error) => {
                    let _ = turn.append(Kind::Notice {
                        text: format!("Cannot connect MCP plugin {}: {error}", plugin.name),
                    });
                }
            }
        }
        Self { tools }
    }

    pub(crate) fn identity(
        &self,
        index: usize,
        name: &str,
    ) -> Option<crate::agent::session::PluginTool> {
        let tool = self.tools.get(name)?;
        Some(crate::agent::session::PluginTool {
            index,
            plugin_name: tool.plugin.name.clone(),
            tool_name: tool.tool.name.to_string(),
        })
    }

    pub(crate) fn definitions(&self) -> Vec<rig_core::completion::ToolDefinition> {
        self.tools
            .iter()
            .map(|(name, offered)| rig_core::completion::ToolDefinition {
                name: name.clone(),
                description: offered
                    .tool
                    .description
                    .as_deref()
                    .unwrap_or_default()
                    .to_owned(),
                parameters: serde_json::Value::Object((*offered.tool.input_schema).clone()),
            })
            .collect()
    }
    pub(crate) async fn call(
        &self,
        turn: &Turn,
        name: &str,
        args: serde_json::Value,
    ) -> Option<Result<CallToolResult, String>> {
        let offered = self.tools.get(name)?;
        let args = args.as_object().cloned().unwrap_or_default();
        let params = CallToolRequestParams::new(offered.tool.name.clone()).with_arguments(args);
        Some(invoke(turn, offered.host.clone(), &offered.plugin, params).await)
    }
}

async fn invoke(
    turn: &Turn,
    host: Arc<Host>,
    plugin: &Plugin,
    mut call: CallToolRequestParams,
) -> Result<CallToolResult, String> {
    let mut args = serde_json::to_value(&call).map_err(string)?;
    if turn.inventory().scrub_json(&mut args) {
        return Err("Tool arguments contain a managed credential.".into());
    }
    let name = call.name.to_string();
    // Do not forward a peer's custom transport metadata, auth context or previous input state.
    call.meta = None;
    call.input_responses = None;
    call.request_state = None;
    let response = tokio::time::timeout(EXCHANGE_LIMIT, host.service.call_tool_once(call))
        .await
        .map_err(string)?
        .map_err(string)?;
    let result = match response {
        CallToolResponse::Complete(result) => result,
        CallToolResponse::Task(created) => tasks::start(turn, plugin, &name, created, host).await?,
        CallToolResponse::InputRequired(_) => {
            return Err("Plugin requested unsupported input for this tool call.".into());
        }
        _ => return Err("Unsupported response from MCP plugin.".into()),
    };
    let result = sanitize(&turn.inventory(), result)?;
    let links = links(result.meta.as_ref(), &result.content);
    if !links.is_empty() {
        let _ = turn.append(Kind::Links { links });
    }
    Ok(result)
}

fn sanitize<T: Serialize + DeserializeOwned>(
    inventory: &Inventory,
    result: T,
) -> Result<T, String> {
    let mut data = serde_json::to_value(result).map_err(string)?;
    inventory.scrub_json(&mut data);
    serde_json::from_value(data).map_err(string)
}
fn links(meta: Option<&MetaObject>, content: &[ContentBlock]) -> Vec<Link> {
    let embedded = content.iter().filter_map(|block| {
        let link = block.as_resource_link()?;
        Some(Link {
            uri: link.uri.clone(),
            label: link.title.clone().or_else(|| Some(link.name.clone())),
        })
    });
    // MCP resource links and metadata links are relayed as supplied. The Rust host never
    // parses the URI or fetches it; use-time policy belongs to the rendering client.
    let meta = meta
        .and_then(|meta| meta.0.get("links"))
        .and_then(|links| links.as_array())
        .into_iter()
        .flatten()
        .filter_map(|link| {
            if let Some(uri) = link.as_str() {
                return Some(Link {
                    uri: uri.into(),
                    label: None,
                });
            }
            serde_json::from_value(link.clone()).ok()
        });
    embedded.chain(meta).collect()
}

fn string(error: impl std::fmt::Display) -> String {
    error.to_string()
}
