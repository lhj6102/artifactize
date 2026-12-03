use std::{collections::HashSet, path::PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncRead, AsyncWrite};

use super::{
    Context, Result,
    events::Item,
    rpc::{self, Rpc},
};
use crate::wire::{
    CONFIG_TIMEOUT, INITIALIZE_TIMEOUT, SESSION_OPEN_TIMEOUT, TURN_DISPLAY_EVENTS,
    TURN_PERSISTED_BYTES,
};

const MODEL: &str = "model";
const EFFORT: &str = "reasoning_effort";
const MODE: &str = "mode";
const APPROVAL_POLICY: &str = "on-request";
const REVIEWER: &str = "user";
/// Keep the picker small even if a provider returns an unending paginated catalog.
const MODEL_CHOICES: usize = 512;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    data: Vec<Model>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Model {
    id: String,
    model: String,
    display_name: String,
    description: String,
    default_reasoning_effort: String,
    supported_reasoning_efforts: Vec<Effort>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Effort {
    reasoning_effort: String,
    description: String,
}

#[derive(Clone, Copy)]
enum Mode {
    ReadOnly,
    WorkspaceWrite,
}

impl Mode {
    // Keep both presets explicitly human-reviewed. An app-server approval is never
    // translated to a grant merely because native configuration recommends it.
    const ALL: [Self; 2] = [Self::ReadOnly, Self::WorkspaceWrite];

    fn id(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
        }
    }

    fn label(self) -> (&'static str, &'static str) {
        match self {
            Self::ReadOnly => (
                "Read-only",
                "Ask before editing files or accessing the network.",
            ),
            Self::WorkspaceWrite => (
                "Workspace access",
                "Edit workspace files; ask before writing outside the sandbox or accessing the network.",
            ),
        }
    }

    fn policy(self) -> Value {
        match self {
            Self::ReadOnly => json!({"type": "readOnly", "networkAccess": false}),
            Self::WorkspaceWrite => json!({
                "type": "workspaceWrite", "writableRoots": [], "networkAccess": false,
                "excludeTmpdirEnvVar": false, "excludeSlashTmp": false,
            }),
        }
    }
}

pub(super) struct Session {
    pub id: String,
    cwd: PathBuf,
    model: String,
    effort: Option<String>,
    models: Vec<Model>,
    mode: Mode,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Opened {
    thread: Thread,
    model: String,
    reasoning_effort: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Thread {
    id: String,
    history_mode: Option<HistoryMode>,
    #[serde(default)]
    turns: Vec<PastTurn>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum HistoryMode {
    Paginated,
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct PastTurn {
    items: Vec<Item>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItemPage {
    data: Vec<ItemEntry>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct ItemEntry {
    item: Item,
}

#[derive(Default, Deserialize)]
struct Config {
    developer_instructions: Option<String>,
    #[serde(default)]
    mcp_servers: Option<Map<String, Value>>,
}

#[derive(Deserialize)]
struct Mcp {
    name: String,
    #[serde(rename = "type")]
    _transport: Option<McpTransport>,
    command: PathBuf,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: Vec<McpEnv>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum McpTransport {
    Stdio,
}

#[derive(Deserialize)]
struct McpEnv {
    name: String,
    value: String,
}

impl Session {
    pub(super) async fn open<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
        rpc: &mut Rpc<R, W>,
        context: &Context,
        resume: Option<&str>,
    ) -> Result<(Self, Vec<Value>)> {
        let _: Value = rpc
            .call(
                "initialize",
                json!({
                    "clientInfo": { "name": "artifactize", "version": env!("CARGO_PKG_VERSION") },
                    "capabilities": { "experimentalApi": true }
                }),
                INITIALIZE_TIMEOUT,
            )
            .await?;
        rpc.initialized().await?;

        let mode = Mode::WorkspaceWrite;
        let cwd = context.cwd();
        let cwd = native_path(cwd)?;
        let mut params = json!({
            "cwd": cwd, "approvalPolicy": APPROVAL_POLICY, "approvalsReviewer": REVIEWER,
            "sandbox": mode.id(),
        });
        Self::append_config(rpc, context, cwd, &mut params).await?;
        let method = if let Some(id) = resume {
            params["threadId"] = json!(id);
            "thread/resume"
        } else {
            "thread/start"
        };
        let opened: Opened = rpc.call(method, params, SESSION_OPEN_TIMEOUT).await?;
        let thread = opened.thread;
        if thread.id.is_empty() || resume.is_some_and(|id| thread.id != id) {
            return Err("Codex app-server did not open the requested thread.".into());
        }
        let history = if resume.is_none() {
            Vec::new()
        } else if thread.turns.is_empty()
            && matches!(thread.history_mode, Some(HistoryMode::Paginated))
        {
            items(rpc, &thread.id).await?
        } else {
            let mut history = History::default();
            for item in thread
                .turns
                .into_iter()
                .rev()
                .flat_map(|turn| turn.items.into_iter().rev())
            {
                if !history.push(item) {
                    break;
                }
            }
            history.finish()
        };
        let models = models(rpc).await?;
        let model = models
            .iter()
            .find(|model| model.id == opened.model || model.model == opened.model)
            .map_or(opened.model, |model| model.id.clone());
        let mut session = Self {
            id: thread.id,
            cwd: context.cwd().to_owned(),
            model,
            effort: opened.reasoning_effort,
            models,
            mode,
        };
        session.effort = session.supported_effort(session.effort.as_deref());
        Ok((session, history))
    }

    async fn append_config<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
        rpc: &mut Rpc<R, W>,
        context: &Context,
        cwd: &str,
        params: &mut Value,
    ) -> Result<()> {
        let mut servers = mcp_config(context.mcp_servers())?;
        let append = context.system_append();
        if servers.is_empty() && append.is_none() {
            return Ok(());
        }
        #[derive(Deserialize)]
        struct ReadConfig {
            config: Config,
        }
        let baseline = match rpc
            .call::<ReadConfig>(
                "config/read",
                json!({"cwd": cwd, "includeLayers": false}),
                CONFIG_TIMEOUT,
            )
            .await
        {
            Ok(read) => read.config,
            Err(rpc::Error::Remote { code: -32601, .. }) => Config::default(),
            Err(error) => return Err(error.into()),
        };
        // Codex merges config tables. Do not add stdio fields to an existing HTTP server.
        if let Some(existing) = baseline.mcp_servers {
            servers.retain(|name, _| !existing.contains_key(name));
        }
        if !servers.is_empty() {
            params["config"] = json!({ "mcp_servers": servers });
        }
        if let Some(append) = append {
            let instructions = baseline.developer_instructions.unwrap_or_default();
            params["developerInstructions"] = if instructions.is_empty() {
                json!(append)
            } else {
                json!(format!("{instructions}\n\n{append}"))
            };
        }
        Ok(())
    }

    fn model(&self) -> Option<&Model> {
        self.models.iter().find(|model| model.id == self.model)
    }

    fn supported_effort(&self, requested: Option<&str>) -> Option<String> {
        let Some(model) = self.model() else {
            return requested.map(str::to_owned);
        };
        requested
            .filter(|requested| {
                model
                    .supported_reasoning_efforts
                    .iter()
                    .any(|effort| effort.reasoning_effort == *requested)
            })
            .or(Some(&model.default_reasoning_effort))
            .map(str::to_owned)
    }

    pub(super) fn config(&self) -> Vec<Value> {
        let mut choices: Vec<_> = self
            .models
            .iter()
            .map(|model| choice(&model.id, &model.display_name, &model.description))
            .collect();
        if self.model().is_none() {
            // A custom configured provider need not list its model in the catalog.
            choices.insert(0, choice(&self.model, &self.model, ""));
        }
        let modes = Mode::ALL
            .into_iter()
            .map(|mode| {
                let (name, description) = mode.label();
                choice(mode.id(), name, description)
            })
            .collect();
        let mut options = vec![
            select(MODEL, "Model", "model", &self.model, choices),
            select(MODE, "Mode", "mode", self.mode.id(), modes),
        ];
        if let Some((model, current)) = self.model().zip(self.effort.as_deref())
            && !model.supported_reasoning_efforts.is_empty()
        {
            let efforts = model
                .supported_reasoning_efforts
                .iter()
                .map(|effort| {
                    choice(
                        &effort.reasoning_effort,
                        &effort.reasoning_effort,
                        &effort.description,
                    )
                })
                .collect();
            options.push(select(
                EFFORT,
                "Reasoning effort",
                "thought_level",
                current,
                efforts,
            ));
        }
        options
    }

    pub(super) fn set(&mut self, id: &str, value: &str) -> Result<Vec<Value>> {
        match id {
            MODEL if value == self.model || self.models.iter().any(|model| model.id == value) => {
                self.model = value.to_owned();
                self.effort = self.supported_effort(self.effort.as_deref());
            }
            EFFORT
                if self.model().is_some_and(|model| {
                    model
                        .supported_reasoning_efforts
                        .iter()
                        .any(|effort| effort.reasoning_effort == value)
                }) =>
            {
                self.effort = Some(value.to_owned())
            }
            MODE => {
                self.mode = Mode::ALL
                    .into_iter()
                    .find(|mode| mode.id() == value)
                    .ok_or("Unsupported Codex permission mode.")?
            }
            _ => return Err("Unsupported Codex configuration selection.".into()),
        }
        Ok(self.config())
    }

    pub(super) fn turn_params(&self, input: Vec<Input>) -> Result<Value> {
        Ok(json!({
            "threadId": self.id, "cwd": native_path(&self.cwd)?, "input": input,
            "model": self.model, "effort": self.effort, "summary": "auto",
            "approvalPolicy": APPROVAL_POLICY, "approvalsReviewer": REVIEWER,
            "sandboxPolicy": self.mode.policy(),
        }))
    }
}

fn native_path(path: &std::path::Path) -> Result<&str> {
    artifactize_foundation::platform::text::os_unicode(path.as_os_str())
        .ok_or_else(|| "Codex app-server requires paths encoded as Unicode.".into())
}

fn mcp_config(descriptors: &[Value]) -> Result<Map<String, Value>> {
    let mut servers = Map::new();
    for descriptor in descriptors {
        let mcp: Mcp = rpc::payload(descriptor.clone())?;
        let name = mcp.name.replace(char::is_whitespace, "_");
        if name.is_empty() || !mcp.command.is_absolute() {
            return Err("Invalid Codex MCP server name or executable path.".into());
        }
        let env: Map<_, _> = mcp
            .env
            .into_iter()
            .map(|item| (item.name, json!(item.value)))
            .collect();
        let entry = json!({"command": native_path(&mcp.command)?, "args": mcp.args, "env": env});
        if servers.insert(name, entry).is_some() {
            return Err("Codex MCP server names must be unique.".into());
        }
    }
    Ok(servers)
}

async fn models<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    rpc: &mut Rpc<R, W>,
) -> Result<Vec<Model>> {
    let mut models = Vec::new();
    let mut ids = HashSet::new();
    let mut cursors = HashSet::new();
    let mut cursor = None;
    while models.len() < MODEL_CHOICES {
        let page = match rpc
            .call::<Catalog>("model/list", json!({"cursor": cursor}), CONFIG_TIMEOUT)
            .await
        {
            Ok(page) => page,
            // A custom provider can keep the thread's own configured model without a catalog.
            Err(rpc::Error::Remote { .. }) => break,
            Err(error) => return Err(error.into()),
        };
        models.extend(
            page.data
                .into_iter()
                .filter(|model| ids.insert(model.id.clone())),
        );
        let Some(next) = page.next_cursor.filter(|next| cursors.insert(next.clone())) else {
            break;
        };
        cursor = Some(next);
    }
    models.truncate(MODEL_CHOICES);
    Ok(models)
}

#[derive(Default)]
struct History {
    latest: Vec<Vec<Value>>,
    updates: usize,
    bytes: usize,
}

impl History {
    fn push(&mut self, item: Item) -> bool {
        let updates = item.history();
        if updates.is_empty() {
            return true;
        }
        let bytes = serde_json::to_vec(&updates)
            .expect("JSON values serialize")
            .len();
        if self.bytes + bytes > TURN_PERSISTED_BYTES
            || self.updates + updates.len() > TURN_DISPLAY_EVENTS
        {
            return false;
        }
        self.bytes += bytes;
        self.updates += updates.len();
        self.latest.push(updates);
        true
    }

    fn finish(self) -> Vec<Value> {
        self.latest.into_iter().rev().flatten().collect()
    }
}

async fn items<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    rpc: &mut Rpc<R, W>,
    id: &str,
) -> Result<Vec<Value>> {
    let mut history = History::default();
    let mut cursors = HashSet::new();
    let mut cursor = None;
    // App-server's older thread/resume already returns full legacy history. For paginated
    // threads, collect newest first and stop at the replay budget without downloading more.
    loop {
        let page: ItemPage = rpc
            .call(
                "thread/items/list",
                json!({
                    "threadId": id, "cursor": cursor, "sortDirection": "desc",
                }),
                CONFIG_TIMEOUT,
            )
            .await?;
        if !page.data.into_iter().all(|entry| history.push(entry.item)) {
            break;
        }
        let Some(next) = page.next_cursor.filter(|next| cursors.insert(next.clone())) else {
            break;
        };
        cursor = Some(next);
    }
    Ok(history.finish())
}

fn choice(value: &str, name: &str, description: &str) -> Value {
    json!({"value": value, "name": name, "description": description})
}

fn select(id: &str, name: &str, category: &str, value: &str, options: Vec<Value>) -> Value {
    json!({"type": "select", "id": id, "name": name, "category": category,
        "currentValue": value, "options": options})
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(super) enum Input {
    Text {
        text: String,
        #[serde(skip_deserializing)]
        text_elements: [(); 0],
    },
    Image {
        #[serde(skip_serializing_if = "Option::is_none")]
        url: Option<String>,
    },
    LocalImage {
        path: String,
    },
    #[serde(other, skip_serializing)]
    Other,
}

impl Input {
    fn text(text: String) -> Self {
        Self::Text {
            text,
            text_elements: [],
        }
    }

    pub(super) fn history(self) -> Option<Value> {
        match self {
            Self::Text { text, .. } => Some(super::events::chunk("user_message_chunk", &text)),
            Self::Image { url: Some(url) } => {
                let (mime_type, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
                Some(json!({"sessionUpdate": "user_message_chunk", "content": {
                    "type": "image", "mimeType": mime_type, "data": data,
                }}))
            }
            Self::LocalImage { path } => Some(super::events::chunk("user_message_chunk", &path)),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum Block {
    Text {
        text: String,
    },
    Image {
        mime_type: String,
        data: String,
        uri: Option<String>,
    },
    ResourceLink {
        name: String,
        uri: String,
    },
    Resource {
        resource: Resource,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Resource {
    uri: String,
    mime_type: Option<String>,
    #[serde(flatten)]
    body: ResourceBody,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ResourceBody {
    Text { text: String },
    Blob { blob: String },
}

pub(super) fn inputs(blocks: Vec<Value>) -> Result<Vec<Input>> {
    let mut input = Vec::new();
    for block in blocks {
        let mapped = match rpc::payload(block)? {
            Block::Text { text } => Input::text(text),
            Block::Image {
                mime_type,
                data,
                uri,
            } => {
                let url = uri
                    .filter(|uri| {
                        url::Url::parse(uri)
                            .is_ok_and(|url| matches!(url.scheme(), "http" | "https" | "data"))
                    })
                    .unwrap_or_else(|| format!("data:{mime_type};base64,{data}"));
                Input::Image { url: Some(url) }
            }
            Block::ResourceLink { name, uri } => Input::text(format!("[@{name}]({uri})")),
            Block::Resource { resource } => {
                let Resource {
                    uri,
                    mime_type,
                    body,
                } = resource;
                let mime = mime_type.as_deref().unwrap_or("application/octet-stream");
                match body {
                    ResourceBody::Text { text } => Input::text(format!(
                        "{uri}\n<context ref=\"{uri}\">\n{text}\n</context>"
                    )),
                    ResourceBody::Blob { blob } if mime.starts_with("image/") => Input::Image {
                        url: Some(format!("data:{mime};base64,{blob}")),
                    },
                    ResourceBody::Blob { blob } => Input::text(format!(
                        "{uri}\n<context ref=\"{uri}\" mimeType=\"{mime}\" encoding=\"base64\">\n{blob}\n</context>"
                    )),
                }
            }
            Block::Other => continue,
        };
        input.push(mapped);
    }
    if input.is_empty() {
        return Err("Codex received no supported prompt content.".into());
    }
    Ok(input)
}
