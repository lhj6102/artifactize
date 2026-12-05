use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    native::tool_title,
    wire::{LINK_BYTES, PERMISSION_DETAIL_BYTES, TOOL_LINKS},
};

use super::{rpc, session::Input};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Scoped<T> {
    thread_id: String,
    turn_id: String,
    #[serde(flatten)]
    data: T,
}

fn scoped<T: serde::de::DeserializeOwned>(
    params: Value,
    thread: &str,
    turn: &str,
) -> rpc::Result<Option<T>> {
    let event: Scoped<T> = rpc::payload(params)?;
    Ok((event.thread_id == thread && event.turn_id == turn).then_some(event.data))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Completed {
    pub thread_id: String,
    pub turn: NativeTurn,
}

#[derive(Deserialize)]
pub(super) struct NativeTurn {
    pub id: String,
    pub status: TurnStatus,
    pub error: Option<TurnError>,
    #[serde(default)]
    pub items: Vec<Item>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TurnError {
    pub message: String,
    pub codex_error_info: Option<crate::wire::CodexErrorInfo>,
    pub additional_details: Option<String>,
}

impl From<TurnError> for crate::native::Error {
    fn from(error: TurnError) -> Self {
        Self::agent(
            error.message,
            crate::wire::ErrorData {
                codex_error_info: error.codex_error_info,
                additional_details: error.additional_details,
                ..Default::default()
            },
        )
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum TurnStatus {
    Completed,
    Interrupted,
    Failed,
    InProgress,
}

#[derive(Deserialize)]
struct ItemEvent {
    item: Item,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Delta {
    item_id: String,
    delta: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Progress {
    item_id: String,
    message: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Section {
    item_id: String,
    summary_index: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Patches {
    item_id: String,
    changes: Vec<Change>,
}

#[derive(Deserialize)]
struct Plan {
    plan: Vec<Step>,
}

#[derive(Deserialize)]
struct Step {
    step: String,
    status: Status,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rerouted {
    from_model: String,
    to_model: String,
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(super) enum Item {
    UserMessage {
        #[serde(default)]
        id: Option<String>,
        content: Vec<Input>,
    },
    AgentMessage {
        id: String,
        text: String,
    },
    Reasoning {
        id: String,
        summary: Vec<String>,
        content: Vec<String>,
    },
    Plan {
        id: String,
        text: String,
    },
    CommandExecution {
        id: String,
        command: String,
        #[serde(default)]
        command_actions: Vec<Action>,
        status: Status,
        aggregated_output: Option<String>,
        #[serde(default)]
        exit_code: Option<i64>,
    },
    FileChange {
        id: String,
        changes: Vec<Change>,
        status: Status,
    },
    McpToolCall {
        id: String,
        server: String,
        tool: String,
        status: Status,
        result: Option<ToolResult>,
        error: Option<TurnError>,
    },
    DynamicToolCall {
        id: String,
        tool: String,
        status: Status,
        content_items: Option<Vec<ToolContent>>,
    },
    WebSearch {
        id: String,
        query: String,
    },
    ImageView {
        id: String,
        path: String,
    },
    ImageGeneration {
        id: String,
    },
    CollabAgentToolCall {
        id: String,
        tool: String,
        status: Status,
    },
    ContextCompaction {
        id: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(super) enum Action {
    Read {
        path: String,
    },
    Search {
        path: Option<String>,
        query: Option<String>,
    },
    ListFiles {
        path: Option<String>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
pub(super) struct ToolResult {
    // McpToolCallResult.content carries raw MCP blocks, both live and when the
    // app-server reconstructs a legacy or paginated rollout as thread items.
    content: Vec<McpContent>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum McpContent {
    Known(ToolContent),
    // The app-server schema allows arbitrary JSON here. A malformed block must
    // not prevent the rest of a tool result from reaching ACP.
    Other(serde::de::IgnoredAny),
}

impl ToolResult {
    fn acp(&self) -> impl Iterator<Item = Value> + '_ {
        let mut links = 0;
        self.content.iter().filter_map(move |block| {
            let McpContent::Known(block) = block else {
                return None;
            };
            match block {
                ToolContent::ResourceLink { uri, name, title }
                    if links < TOOL_LINKS && !uri.trim().is_empty() && uri.len() <= LINK_BYTES =>
                {
                    links += 1;
                    // Leave whole URIs for the ACP edge to check for secrets. Omit an
                    // oversized label instead of cutting it before the edge can redact it.
                    let name = bounded_label(name).unwrap_or(uri);
                    let mut resource = json!({"type": "resource_link", "uri": uri, "name": name});
                    if let Some(title) = bounded_label(title) {
                        resource["title"] = json!(title);
                    }
                    Some(json!({"type": "content", "content": resource}))
                }
                block => block.text().map(tool_text),
            }
        })
    }
}

fn bounded_label(label: &Option<String>) -> Option<&str> {
    label
        .as_deref()
        .filter(|text| text.len() <= PERMISSION_DETAIL_BYTES)
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(super) enum ToolContent {
    Text {
        text: String,
    },
    InputText {
        text: String,
    },
    #[serde(rename = "resource_link")]
    ResourceLink {
        uri: String,
        name: Option<String>,
        title: Option<String>,
    },
    #[serde(other)]
    Other,
}

impl ToolContent {
    fn text(&self) -> Option<&str> {
        match self {
            Self::Text { text } | Self::InputText { text } => Some(text),
            Self::ResourceLink { .. } | Self::Other => None,
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Status {
    Pending,
    InProgress,
    Completed,
    Failed,
    Declined,
    #[serde(other)]
    Other,
}

impl Status {
    fn acp(self, completed: bool) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Declined => "cancelled",
            _ if completed => "completed",
            Self::Pending => "pending",
            _ => "in_progress",
        }
    }
}

#[derive(Deserialize)]
pub(super) struct Change {
    path: String,
    kind: ChangeKind,
    diff: String,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum ChangeKind {
    Add,
    Delete,
    Update {
        move_path: Option<String>,
    },
    #[serde(other)]
    Other,
}

#[derive(Default)]
struct StreamText {
    bytes: usize,
    hash: Sha256,
}

impl StreamText {
    fn extend(&mut self, delta: &str) {
        self.bytes += delta.len();
        self.hash.update(delta);
    }

    fn remainder(self, completed: &str) -> Option<&str> {
        let (prefix, suffix) = completed.split_at_checked(self.bytes)?;
        (Sha256::digest(prefix) == self.hash.finalize()).then_some(suffix)
    }
}

#[derive(Default)]
pub(super) struct Events {
    messages: HashMap<String, StreamText>,
    thoughts: HashSet<String>,
    plans: HashMap<String, StreamText>,
    tools: HashMap<String, Tool>,
    finished: HashSet<String>,
}

impl Events {
    pub(super) fn notification(
        &mut self,
        method: &str,
        params: Value,
        thread: &str,
        turn: &str,
    ) -> rpc::Result<Option<Value>> {
        let update = match method {
            "item/agentMessage/delta" | "item/plan/delta" => {
                let Some(Delta { item_id, delta }) = scoped(params, thread, turn)? else {
                    return Ok(None);
                };
                let (messages, kind) = if method == "item/agentMessage/delta" {
                    (&mut self.messages, "agent_message_chunk")
                } else {
                    (&mut self.plans, "agent_message_chunk")
                };
                messages.entry(item_id).or_default().extend(&delta);
                nonempty_chunk(kind, &delta)
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                let Some(Delta { item_id, delta }) = scoped(params, thread, turn)? else {
                    return Ok(None);
                };
                self.thoughts.insert(item_id);
                nonempty_chunk("agent_thought_chunk", &delta)
            }
            "item/reasoning/summaryPartAdded" => {
                let Some(Section {
                    item_id,
                    summary_index,
                }) = scoped(params, thread, turn)?
                else {
                    return Ok(None);
                };
                (summary_index > 0 && self.thoughts.contains(&item_id))
                    .then(|| chunk("agent_thought_chunk", "\n\n"))
            }
            "item/started" | "item/completed" => {
                let Some(ItemEvent { item }) = scoped(params, thread, turn)? else {
                    return Ok(None);
                };
                if method == "item/started" {
                    self.started(&item)
                } else {
                    self.completed(&item)
                }
            }
            "item/commandExecution/outputDelta" => {
                let Some(Delta { item_id, delta }) = scoped(params, thread, turn)? else {
                    return Ok(None);
                };
                // The ACP edge redacts the output across chunks, terminal by terminal.
                (self.tools.contains_key(&item_id) && !delta.is_empty()).then(|| {
                    json!({ "sessionUpdate": "tool_call_update", "toolCallId": item_id,
                        "_meta": {"terminal_output_delta": {"terminal_id": item_id, "data": delta}} })
                })
            }
            "item/mcpToolCall/progress" => {
                let Some(Progress { item_id, message }) = scoped(params, thread, turn)? else {
                    return Ok(None);
                };
                self.tools.contains_key(&item_id).then(|| {
                    json!({ "sessionUpdate": "tool_call_update", "toolCallId": item_id,
                        "content": [tool_text(&message)] })
                })
            }
            "item/fileChange/patchUpdated" => {
                let Some(Patches { item_id, changes }) = scoped(params, thread, turn)? else {
                    return Ok(None);
                };
                if let Some(tool) = self.tools.get_mut(&item_id) {
                    tool.locations = changes
                        .iter()
                        .map(Change::target)
                        .map(str::to_owned)
                        .collect();
                    Some(tool.update("tool_call_update", "in_progress", Change::content(&changes)))
                } else {
                    None
                }
            }
            "turn/plan/updated" => {
                let Some(Plan { plan }) = scoped(params, thread, turn)? else {
                    return Ok(None);
                };
                let entries: Vec<_> = plan.into_iter().map(|step| json!({
                    "content": step.step, "status": step.status.acp(false), "priority": "medium",
                })).collect();
                Some(json!({ "sessionUpdate": "plan", "entries": entries }))
            }
            "model/rerouted" => {
                let Some(Rerouted {
                    from_model,
                    to_model,
                }) = scoped(params, thread, turn)?
                else {
                    return Ok(None);
                };
                Some(chunk(
                    "agent_thought_chunk",
                    &format!("Codex switched from {from_model} to {to_model}.\n\n"),
                ))
            }
            _ => None,
        };
        Ok(update)
    }

    fn started(&mut self, item: &Item) -> Option<Value> {
        let (tool, status, content) = item.tool(false)?;
        if self.tools.contains_key(&tool.id) || self.finished.contains(&tool.id) {
            return None;
        }
        let result = tool.update("tool_call", status, content);
        self.tools.insert(tool.id.clone(), tool);
        Some(result)
    }

    pub(super) fn completed(&mut self, item: &Item) -> Option<Value> {
        let id = item.id()?;
        if !self.finished.insert(id.to_owned()) {
            return None;
        }
        match item {
            Item::AgentMessage { id, text } => {
                let text = self
                    .messages
                    .remove(id)
                    .map_or(Some(text.as_str()), |stream| stream.remainder(text))?;
                nonempty_chunk("agent_message_chunk", text)
            }
            Item::Plan { id, text } => {
                let text = self
                    .plans
                    .remove(id)
                    .map_or(Some(text.as_str()), |stream| stream.remainder(text))?;
                nonempty_chunk("agent_message_chunk", text)
            }
            Item::Reasoning {
                id,
                summary,
                content,
            } if !self.thoughts.remove(id) => {
                nonempty_chunk("agent_thought_chunk", &reasoning(summary, content))
            }
            _ => item.tool(true).map(|(tool, status, content)| {
                let update = if self.tools.remove(id).is_some() {
                    "tool_call_update"
                } else {
                    "tool_call"
                };
                let mut update = tool.update(update, status, content);
                if let Item::CommandExecution {
                    id,
                    exit_code: Some(code),
                    ..
                } = item
                {
                    update["_meta"] =
                        json!({"terminal_exit": {"terminal_id": id, "exit_code": code, "signal": null}});
                }
                update
            }),
        }
    }

    pub(super) fn open_tools(&mut self, status: &'static str) -> impl Iterator<Item = Value> + '_ {
        self.tools.drain().map(move |(id, _)| {
            json!({
                "sessionUpdate": "tool_call_update", "toolCallId": id, "status": status,
            })
        })
    }

    pub(super) fn tool(&self, id: &str) -> Option<&Tool> {
        self.tools.get(id)
    }
}

pub(super) struct Tool {
    id: String,
    pub title: String,
    pub kind: &'static str,
    pub locations: Vec<String>,
}

impl Tool {
    fn update(&self, update: &'static str, status: &'static str, content: Vec<Value>) -> Value {
        json!({
            "sessionUpdate": update, "toolCallId": self.id, "title": self.title,
            "kind": self.kind, "status": status, "locations": locations(&self.locations), "content": content,
        })
    }
}

impl Item {
    fn id(&self) -> Option<&str> {
        match self {
            Self::AgentMessage { id, .. }
            | Self::Reasoning { id, .. }
            | Self::Plan { id, .. }
            | Self::CommandExecution { id, .. }
            | Self::FileChange { id, .. }
            | Self::McpToolCall { id, .. }
            | Self::DynamicToolCall { id, .. }
            | Self::WebSearch { id, .. }
            | Self::ImageView { id, .. }
            | Self::ImageGeneration { id }
            | Self::CollabAgentToolCall { id, .. }
            | Self::ContextCompaction { id } => Some(id),
            _ => None,
        }
    }

    /// What the saved item showed, each message's chunks naming the item they came from so two
    /// saved messages of one role stay two.
    pub(super) fn history(self) -> Vec<Value> {
        let message = match &self {
            Self::UserMessage { id, .. } => id.clone(),
            Self::AgentMessage { id, .. } | Self::Reasoning { id, .. } | Self::Plan { id, .. } => {
                Some(id.clone())
            }
            _ => None,
        };
        let mut updates: Vec<Value> = if let Self::UserMessage { content, .. } = self {
            content.into_iter().filter_map(Input::history).collect()
        } else {
            Events::default().completed(&self).into_iter().collect()
        };
        if let Some(message) = message {
            for update in &mut updates {
                update["messageId"] = json!(message);
            }
        }
        updates
    }

    fn tool(&self, completed: bool) -> Option<(Tool, &'static str, Vec<Value>)> {
        let mut paths = Vec::new();
        let mut content = Vec::new();
        let (title, kind, status) = match self {
            Self::CommandExecution {
                command,
                command_actions,
                status,
                aggregated_output,
                ..
            } => {
                let (title, kind) = match command_actions.as_slice() {
                    [Action::Read { path }] => (format!("Read {path}"), "read"),
                    [Action::Search { query, .. }] => (
                        query.as_ref().map_or_else(
                            || "Search files".into(),
                            |query| format!("Search for {query}"),
                        ),
                        "search",
                    ),
                    [Action::ListFiles { path }] => (
                        path.as_ref().map_or_else(
                            || "List files".into(),
                            |path| format!("List files in {path}"),
                        ),
                        "read",
                    ),
                    _ if command.trim().is_empty() => ("Run command".into(), "execute"),
                    _ => (format!("Run command: {command}"), "execute"),
                };
                paths.extend(
                    command_actions
                        .iter()
                        .filter_map(Action::path)
                        .map(str::to_owned),
                );
                // Output streams to the command's terminal while it runs. The completed item's
                // whole output then replaces it, so a finished command reads the same live and
                // when its thread is replayed.
                if !completed {
                    content.push(json!({"type": "terminal", "terminalId": self.id()?}));
                } else if let Some(output) = aggregated_output
                    .as_deref()
                    .filter(|output| !output.is_empty())
                {
                    content.push(tool_text(output));
                }
                (title, kind, *status)
            }
            Self::FileChange {
                changes, status, ..
            } => {
                paths.extend(changes.iter().map(Change::target).map(str::to_owned));
                content = Change::content(changes);
                let (title, kind) = if !changes.is_empty()
                    && changes
                        .iter()
                        .all(|change| matches!(change.kind, ChangeKind::Delete))
                {
                    ("Delete files", "delete")
                } else if !changes.is_empty()
                    && changes.iter().all(|change| {
                        matches!(change.kind, ChangeKind::Update { move_path: Some(_) })
                    })
                {
                    ("Move files", "move")
                } else {
                    ("Edit files", "edit")
                };
                (title.into(), kind, *status)
            }
            Self::McpToolCall {
                server,
                tool,
                status,
                result,
                error,
                ..
            } => {
                content.extend(result.iter().flat_map(ToolResult::acp));
                content.extend(error.as_ref().map(|error| tool_text(&error.message)));
                (tool_title::mcp(server, tool), "other", *status)
            }
            Self::DynamicToolCall {
                tool,
                status,
                content_items,
                ..
            } => {
                content.extend(
                    content_items
                        .iter()
                        .flatten()
                        .filter_map(ToolContent::text)
                        .map(tool_text),
                );
                let (title, kind) = match tool.as_str() {
                    "tool_search" => ("Find tools".into(), "search"),
                    "list_mcp_resources" => ("List MCP resources".into(), "read"),
                    "list_mcp_resource_templates" => ("List MCP resource templates".into(), "read"),
                    "read_mcp_resource" => ("Read MCP resource".into(), "fetch"),
                    _ => (
                        tool_title::qualified_mcp(tool).unwrap_or_else(|| tool.clone()),
                        "other",
                    ),
                };
                (title, kind, *status)
            }
            Self::WebSearch { query, .. } => (
                format!("Search the web for {query}"),
                "search",
                Status::InProgress,
            ),
            Self::ImageView { path, .. } => {
                paths.push(path.clone());
                ("View image".into(), "read", Status::Completed)
            }
            Self::ImageGeneration { .. } => ("Generate image".into(), "other", Status::InProgress),
            Self::CollabAgentToolCall { tool, status, .. } => {
                let title = match tool.as_str() {
                    "spawnAgent" => "Run subagent",
                    "sendInput" | "sendMessage" => "Message subagent",
                    "followupTask" => "Assign follow-up task",
                    "resumeAgent" => "Resume subagent",
                    "wait" => "Wait for subagent",
                    "closeAgent" => "Close subagent",
                    "interruptAgent" => "Interrupt subagent",
                    "listAgents" => "List subagents",
                    _ => "Use subagent",
                };
                (title.into(), "other", *status)
            }
            Self::ContextCompaction { .. } => {
                ("Compact context".into(), "other", Status::InProgress)
            }
            _ => return None,
        };
        let tool = Tool {
            id: self.id()?.to_owned(),
            title,
            kind,
            locations: paths,
        };
        Some((tool, status.acp(completed), content))
    }
}

impl Action {
    fn path(&self) -> Option<&str> {
        match self {
            Self::Read { path } => Some(path),
            Self::Search { path, .. } | Self::ListFiles { path } => path.as_deref(),
            Self::Other => None,
        }
    }
}

impl Change {
    fn target(&self) -> &str {
        if let ChangeKind::Update {
            move_path: Some(path),
        } = &self.kind
        {
            path
        } else {
            &self.path
        }
    }

    fn content(changes: &[Self]) -> Vec<Value> {
        changes
            .iter()
            .flat_map(|change| {
                let Some(path) = path_text(change.target()) else {
                    return Vec::new();
                };
                match change.kind {
                    ChangeKind::Add => vec![diff(&path, None, &change.diff)],
                    ChangeKind::Delete => vec![diff(&path, Some(&change.diff), "")],
                    // Codex reports unified diffs for edits; ACP wants each hunk's text.
                    ChangeKind::Update { .. } => super::super::diff::hunks(&change.diff)
                        .into_iter()
                        .map(|(old, new)| diff(&path, Some(&old), &new))
                        .collect(),
                    ChangeKind::Other => Vec::new(),
                }
            })
            .collect()
    }
}

fn diff(path: &str, old: Option<&str>, new: &str) -> Value {
    json!({"type": "diff", "path": path, "oldText": old, "newText": new})
}

fn reasoning(summary: &[String], content: &[String]) -> String {
    let parts = if summary.is_empty() { content } else { summary };
    parts
        .iter()
        .filter(|part| !part.is_empty())
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn path_text(path: &str) -> Option<String> {
    crate::platform::external_path(path)
        .ok()
        .map(|path| crate::platform::path_text(&path))
}

pub(super) fn locations(paths: &[String]) -> Vec<Value> {
    paths
        .iter()
        .filter_map(|path| path_text(path))
        .map(|path| json!({"path": path}))
        .collect()
}

pub(super) fn chunk(kind: &str, text: &str) -> Value {
    json!({"sessionUpdate": kind, "content": {"type": "text", "text": text}})
}

fn nonempty_chunk(kind: &str, text: &str) -> Option<Value> {
    (!text.is_empty()).then(|| chunk(kind, text))
}

fn tool_text(text: &str) -> Value {
    json!({"type": "content", "content": {"type": "text", "text": text}})
}
