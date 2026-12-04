use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::io::{AsyncRead, AsyncWrite};

use super::{
    Context, Result, SavedSession, Turn,
    events::Item,
    mode::{self, Modes},
    rpc::{self, Rpc},
    state::State,
};
use crate::{
    native::replay::Replay,
    platform,
    wire::{CONFIG_TIMEOUT, SESSION_OPEN_TIMEOUT, TURN_DISPLAY_EVENTS},
};

const MODEL: &str = "model";
const EFFORT: &str = "reasoning_effort";
const MODE: &str = "mode";
/// Keep the picker small even if a provider returns an unending paginated catalog.
const MODEL_CHOICES: usize = 512;
/// Read replay pages incrementally, without loading all item output into one frame.
const ITEM_PAGE_SIZE: usize = 25;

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

pub(super) struct Session {
    pub id: String,
    pub cwd: PathBuf,
    pub model: String,
    pub state: State,
    effort: Option<String>,
    models: Vec<Model>,
    modes: Modes,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Opened {
    thread: Thread,
    model: String,
    reasoning_effort: Option<String>,
    active_permission_profile: Option<mode::ActiveProfile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Thread {
    id: String,
    name: Option<String>,
    status: Option<ThreadStatus>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum HistoryMode {
    Paginated,
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadSummary {
    id: String,
    cwd: PathBuf,
    name: Option<String>,
    preview: Option<String>,
    updated_at: Option<i64>,
    history_mode: Option<HistoryMode>,
    status: Option<ThreadStatus>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum ThreadStatus {
    Active,
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct ReadThread {
    thread: ThreadSummary,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadPage {
    data: Vec<ThreadSummary>,
    next_cursor: Option<String>,
}

pub(super) async fn list<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    cwd: &Path,
    rpc: &mut Rpc<R, W>,
    cursor: Option<&str>,
) -> Result<(Vec<SavedSession>, Option<String>)> {
    let limit = super::super::SESSION_PAGE_SIZE;
    let page: ThreadPage = rpc
        .call(
            "thread/list",
            json!({
                "cwd": native_path(cwd)?, "cursor": cursor, "limit": limit,
                "sortKey": "updated_at", "sortDirection": "desc", "modelProviders": [],
                "useStateDbOnly": true,
            }),
            CONFIG_TIMEOUT,
        )
        .await?;
    let sessions = page
        .data
        .into_iter()
        .take(limit)
        .filter(|thread| !thread.id.is_empty() && platform::paths_equal(cwd, &thread.cwd))
        .map(|thread| SavedSession {
            id: thread.id,
            title: [thread.name, thread.preview]
                .into_iter()
                .flatten()
                .find(|value| !value.trim().is_empty()),
            updated_at: thread
                .updated_at
                .and_then(|seconds| OffsetDateTime::from_unix_timestamp(seconds).ok())
                .and_then(|stamp| stamp.format(&Rfc3339).ok()),
        })
        .collect();
    Ok((sessions, page.next_cursor))
}

async fn read_thread<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    rpc: &mut Rpc<R, W>,
    id: &str,
    cwd: &Path,
    observe: impl FnMut(&str, Value) -> Result<()>,
) -> Result<ThreadSummary> {
    let response: ReadThread = rpc
        .call_observing(
            "thread/read",
            json!({"threadId": id, "includeTurns": false}),
            CONFIG_TIMEOUT,
            observe,
        )
        .await?;
    if response.thread.id != id || !platform::paths_equal(cwd, &response.thread.cwd) {
        return Err("The requested Codex thread does not belong to this workspace.".into());
    }
    Ok(response.thread)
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
    #[serde(flatten)]
    approval: mode::Approval,
    default_permissions: Option<String>,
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
    ) -> Result<Self> {
        let cwd = context.cwd();
        let wire_cwd = native_path(cwd)?;
        let mut params = json!({"cwd": wire_cwd});
        let (method, active, saved_name) = if let Some(id) = resume {
            let saved = read_thread(rpc, id, cwd, |_, _| Ok(())).await?;
            params["threadId"] = json!(id);
            params["excludeTurns"] = json!(true);
            (
                "thread/resume",
                matches!(saved.status, Some(ThreadStatus::Active)),
                saved.name,
            )
        } else {
            ("thread/start", false, None)
        };
        let mut modes = Modes::discover(rpc, wire_cwd).await?;
        let servers = mcp_config(context.mcp_servers())?;
        let append = context.system_append();
        let Config {
            approval,
            default_permissions,
            developer_instructions,
            mcp_servers,
        } = if modes.has_profiles() || !servers.is_empty() || append.is_some() {
            read_config(rpc, wire_cwd).await?
        } else {
            Config::default()
        };
        append_config(
            servers,
            mcp_servers,
            append,
            developer_instructions,
            &mut params,
        )?;
        modes.set_approval(approval);
        modes.initialize(default_permissions.as_deref());
        // A resume that overrides the sandbox would erase the saved profile before
        // Codex reports it. Let Codex restore it when there are selectable profiles.
        let restore_profile = resume.is_some() && modes.has_profiles();
        if !restore_profile && !active {
            modes.apply(&mut params, wire_cwd, mode::Request::Open);
        }
        let opened: Opened = rpc.call(method, params, SESSION_OPEN_TIMEOUT).await?;
        modes.initialize(
            opened
                .active_permission_profile
                .as_ref()
                .map(|profile| profile.id.as_str()),
        );
        let thread = opened.thread;
        if thread.id.is_empty() || resume.is_some_and(|id| thread.id != id) {
            return Err("Codex app-server did not open the requested thread.".into());
        }
        if restore_profile
            && !modes.uses_profile()
            && !active
            && !matches!(thread.status, Some(ThreadStatus::Active))
        {
            // The restored profile was absent, built-in or unavailable. Install the
            // initial preset now that it cannot mask a saved profile. Do not write
            // settings while attaching to an active terminal turn.
            let mut settings = json!({"threadId":thread.id});
            modes.apply(&mut settings, wire_cwd, mode::Request::Turn);
            match rpc
                .call::<Value>("thread/settings/update", settings, CONFIG_TIMEOUT)
                .await
            {
                Ok(_) => (),
                Err(error) if error.unsupported() => (),
                Err(error) => return Err(error.into()),
            }
        }
        let models = models(rpc).await?;
        let model = models
            .iter()
            .find(|model| model.id == opened.model || model.model == opened.model)
            .map_or(opened.model, |model| model.id.clone());
        let mut session = Self {
            id: thread.id,
            cwd: context.cwd().to_owned(),
            model,
            state: State::new([thread.name.as_deref(), saved_name.as_deref()]),
            effort: opened.reasoning_effort,
            models,
            modes,
        };
        session.effort = session.supported_effort(session.effort.as_deref());
        Ok(session)
    }

    pub(super) async fn ensure_idle<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
        &mut self,
        rpc: &mut Rpc<R, W>,
        turn: &Turn,
    ) -> Result<()> {
        let thread = read_thread(rpc, &self.id, &self.cwd, |method, params| {
            self.state
                .observe(&self.id, method, params)
                .map_or(Ok(()), |update| turn.update(update))
        })
        .await?;
        // New Codex can interpret turn/start as steering an active turn. Don't send a
        // Chat prompt into a turn we already know is running in another client.
        if matches!(thread.status, Some(ThreadStatus::Active)) {
            return Err("Codex is already running a turn in this session.".into());
        }
        Ok(())
    }

    pub(super) fn permission_status(&self) -> (&str, &str, &str) {
        self.modes.status()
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
        let mut options = vec![
            select(MODEL, "Model", "model", &self.model, choices),
            self.modes.option(),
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
            MODE => self.modes.set(value)?,
            _ => return Err("Unsupported Codex configuration selection.".into()),
        }
        Ok(self.config())
    }

    pub(super) fn turn_params(&self, input: Vec<Input>) -> Result<Value> {
        let cwd = native_path(&self.cwd)?;
        let mut params = json!({
            "threadId": self.id, "cwd": cwd, "input": input,
            "model": self.model, "effort": self.effort, "summary": "auto",
        });
        self.modes.apply(&mut params, cwd, mode::Request::Turn);
        Ok(params)
    }
}

async fn read_config<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    rpc: &mut Rpc<R, W>,
    cwd: &str,
) -> Result<Config> {
    #[derive(Deserialize)]
    struct ReadConfig {
        config: Config,
    }
    match rpc
        .call::<ReadConfig>(
            "config/read",
            json!({"cwd": cwd, "includeLayers": false}),
            CONFIG_TIMEOUT,
        )
        .await
    {
        Ok(read) => Ok(read.config),
        Err(error) if error.unsupported() => Ok(Config::default()),
        Err(error) => Err(error.into()),
    }
}

fn append_config(
    servers: Map<String, Value>,
    existing: Option<Map<String, Value>>,
    append: Option<&str>,
    developer_instructions: Option<String>,
    params: &mut Value,
) -> Result<()> {
    // Codex merges config tables. A collision can retain fields from the other
    // transport, so fail before opening a thread with an ambiguous server.
    if let Some(name) = existing
        .as_ref()
        .and_then(|existing| servers.keys().find(|name| existing.contains_key(*name)))
    {
        return Err(crate::native::Error::invalid(format!(
            "MCP server '{name}' is configured in both Codex and Chat. Rename or remove one of the servers."
        )));
    }
    if !servers.is_empty() {
        params["config"] = json!({"mcp_servers": servers});
    }
    if let Some(append) = append {
        let instructions = developer_instructions.unwrap_or_default();
        params["developerInstructions"] = if instructions.is_empty() {
            json!(append)
        } else {
            json!(format!("{instructions}\n\n{append}"))
        };
    }
    Ok(())
}

pub(super) fn native_path(path: &Path) -> Result<&str> {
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

pub(super) async fn replay<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    rpc: &mut Rpc<R, W>,
    id: &str,
    cwd: &Path,
) -> Result<Replay> {
    let saved = read_thread(rpc, id, cwd, |_, _| Ok(())).await?;
    let mut history = Replay::default();
    if matches!(saved.history_mode, Some(HistoryMode::Paginated)) {
        items(rpc, id, &mut history).await?;
    } else {
        #[derive(Deserialize)]
        struct Legacy {
            thread: LegacyThread,
        }
        #[derive(Deserialize)]
        struct LegacyThread {
            id: String,
            cwd: PathBuf,
            turns: Vec<PastTurn>,
        }
        // Older Codex has no paginated history. The one read is its snapshot.
        let response = rpc
            .call::<Legacy>(
                "thread/read",
                json!({"threadId":id, "includeTurns":true}),
                SESSION_OPEN_TIMEOUT,
            )
            .await;
        match response {
            Ok(response) => {
                let thread = response.thread;
                if thread.id != id || !platform::paths_equal(cwd, &thread.cwd) {
                    return Err(
                        "The requested Codex thread does not belong to this workspace.".into(),
                    );
                }
                for item in thread
                    .turns
                    .into_iter()
                    .rev()
                    .flat_map(|turn| turn.items.into_iter().rev())
                {
                    if !history.push(item.history().into_iter().rev().collect()) {
                        break;
                    }
                }
            }
            Err(rpc::Error::Oversized) => history.truncated = true,
            Err(error) => return Err(error.into()),
        }
    }
    history.events.reverse();
    Ok(history)
}

async fn items<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    rpc: &mut Rpc<R, W>,
    id: &str,
    history: &mut Replay,
) -> Result<()> {
    let mut cursors = HashSet::new();
    let mut cursor = None;
    let mut remaining = TURN_DISPLAY_EVENTS;
    loop {
        // Pin the newest durable item with a one-item read. A descending continuation
        // cursor is exclusive of that item: new appends are never part of these pages.
        let limit = if cursor.is_none() {
            1
        } else {
            remaining.min(ITEM_PAGE_SIZE)
        };
        let response = rpc
            .call::<ItemPage>(
                "thread/items/list",
                json!({"threadId":id, "cursor":cursor, "limit":limit, "sortDirection":"desc"}),
                CONFIG_TIMEOUT,
            )
            .await;
        let page = match response {
            Ok(page) => page,
            Err(rpc::Error::Oversized) => {
                history.truncated = true;
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        };
        if page
            .next_cursor
            .as_ref()
            .is_some_and(|next| !cursors.insert(next.clone()))
        {
            // A stalled page may repeat items already displayed. Stop before accepting it.
            history.truncated = true;
            return Ok(());
        }
        if page.data.len() > limit {
            history.truncated = true;
        }
        for entry in page.data.into_iter().take(limit) {
            if !history.push(entry.item.history().into_iter().rev().collect()) {
                return Ok(());
            }
        }
        let Some(next) = page.next_cursor else {
            return Ok(());
        };
        remaining -= limit;
        if remaining == 0 {
            history.truncated = true;
            return Ok(());
        }
        cursor = Some(next);
    }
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
            Self::Image { url: Some(url) } => Some(json!({
                "sessionUpdate": "user_message_chunk", "content": saved_image(&url)?,
            })),
            Self::LocalImage { path } => Some(super::events::chunk("user_message_chunk", &path)),
            _ => None,
        }
    }
}

/// An image a saved user message carried: a base64 `data:` URL becomes the image itself, by
/// its type alone (`image/png;name=a.png` is `image/png`); an `http(s)` URL stays a link, never
/// fetched.
fn saved_image(url: &str) -> Option<Value> {
    if let Some(inline) = url.strip_prefix("data:") {
        let (header, data) = inline.split_once(',')?;
        let mut parts = header.split(';');
        let mime_type = parts.next()?.trim().to_ascii_lowercase();
        if !mime_type.starts_with("image/") || !parts.any(|part| part.trim() == "base64") {
            return None;
        }
        return Some(json!({"type": "image", "mimeType": mime_type, "data": data}));
    }
    url::Url::parse(url)
        .is_ok_and(|parsed| matches!(parsed.scheme(), "http" | "https"))
        .then(|| json!({"type": "resource_link", "uri": url, "name": "Image"}))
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
