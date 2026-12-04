//! Translate Pi conversation events at the ACP edge; tool information is for display only.

use std::{collections::HashMap, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub(super) enum Event {
    MessageUpdate {
        assistant_message_event: Delta,
    },
    ToolExecutionStart {
        tool_call_id: String,
        tool_name: String,
        args: Args,
    },
    ToolExecutionUpdate {
        tool_call_id: String,
        tool_name: String,
        partial_result: Box<ToolResult>,
    },
    ToolExecutionEnd {
        tool_call_id: String,
        tool_name: String,
        result: Box<ToolResult>,
        is_error: bool,
    },
    AgentEnd {
        messages: Vec<Message>,
    },
    AgentSettled {
        #[serde(default)]
        aborted: bool,
    },
    AutoRetryStart {
        attempt: u32,
        max_attempts: u32,
        delay_ms: u64,
    },
    AutoRetryEnd {
        success: bool,
    },
    CompactionStart {
        reason: String,
    },
    CompactionEnd {
        reason: String,
        #[serde(default)]
        aborted: bool,
        error_message: Option<String>,
    },
    #[serde(rename = "auto_compaction_start")]
    LegacyAutoCompactionStart,
    #[serde(rename = "auto_compaction_end")]
    LegacyAutoCompactionEnd,
    SessionInfoChanged {
        name: Option<String>,
    },
    ExtensionError {
        error: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub(super) enum Delta {
    #[serde(rename = "text_delta")]
    Text { delta: String },
    #[serde(rename = "thinking_delta")]
    Thinking { delta: String },
    #[serde(
        rename = "toolcall_start",
        alias = "toolcall_delta",
        alias = "toolcall_end"
    )]
    Tool {
        tool_call: Option<Call>,
        #[serde(default)]
        content_index: usize,
        partial: Option<PartialMessage>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
pub(super) struct PartialMessage {
    content: Vec<Block>,
}

#[derive(Deserialize)]
pub(super) struct Call {
    id: String,
    name: String,
    #[serde(default)]
    arguments: Args,
}

#[derive(Default, Deserialize)]
pub(super) struct Args {
    #[serde(alias = "file_path")]
    path: Option<String>,
    command: Option<String>,
    offset: Option<u32>,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
pub(super) enum Block {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "thinking")]
    Thinking { thinking: String },
    #[serde(rename = "toolCall")]
    ToolCall(Call),
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(
    tag = "role",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(super) enum Message {
    User {
        content: UserContent,
    },
    Assistant {
        content: Vec<Block>,
        stop_reason: Option<Stop>,
        error_message: Option<String>,
    },
    ToolResult {
        tool_call_id: String,
        tool_name: String,
        is_error: bool,
        #[serde(flatten)]
        result: Box<ToolResult>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum UserContent {
    Text(String),
    Blocks(Vec<Block>),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Stop {
    Error,
    Aborted,
    Length,
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
pub(super) struct ToolResult {
    #[serde(default)]
    content: Vec<Block>,
    details: Option<Details>,
    #[serde(flatten)]
    fields: ResultFields,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Details {
    Fields(ResultFields),
    Other(serde::de::IgnoredAny),
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResultFields {
    diff: Option<String>,
    stdout: Option<String>,
    output: Option<String>,
    stderr: Option<String>,
    exit_code: Option<i32>,
    code: Option<i32>,
}

impl ToolResult {
    fn text(&self) -> String {
        let details = self.details.as_ref().and_then(|value| match value {
            Details::Fields(fields) => Some(fields),
            Details::Other(_) => None,
        });
        if let Some(diff) = details
            .and_then(|fields| fields.diff.as_ref())
            .filter(|diff| !diff.trim().is_empty())
        {
            return diff.clone();
        }
        let text: String = self
            .content
            .iter()
            .filter_map(|block| match block {
                Block::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        if !text.is_empty() {
            return text;
        }
        let stdout = details
            .and_then(|fields| fields.stdout.as_deref())
            .or(self.fields.stdout.as_deref())
            .or_else(|| details.and_then(|fields| fields.output.as_deref()))
            .or(self.fields.output.as_deref());
        let stderr = details
            .and_then(|fields| fields.stderr.as_deref())
            .or(self.fields.stderr.as_deref());
        let exit = details
            .and_then(|fields| fields.exit_code)
            .or(self.fields.exit_code)
            .or_else(|| details.and_then(|fields| fields.code))
            .or(self.fields.code);
        stdout
            .filter(|text| !text.trim().is_empty())
            .map(str::to_owned)
            .into_iter()
            .chain(
                stderr
                    .filter(|text| !text.trim().is_empty())
                    .map(|text| format!("stderr:\n{text}")),
            )
            .chain(exit.map(|code| format!("exit code: {code}")))
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

pub(super) fn text_chunk(update: &str, text: impl AsRef<str>) -> Value {
    json!({"sessionUpdate":update, "content":{"type":"text", "text":text.as_ref()}})
}

pub(super) fn title_update(title: String) -> Value {
    json!({"sessionUpdate":"session_info_update", "title":title})
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Pending,
    Running,
    Complete,
    Failed,
    Cancelled,
}

impl Status {
    fn wire(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "in_progress",
            Self::Complete => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    fn finished(self) -> bool {
        matches!(self, Self::Complete | Self::Failed | Self::Cancelled)
    }
}

struct Tool {
    status: Status,
    title: String,
    locations: Vec<Value>,
}

#[derive(Default)]
pub(super) struct Conversation {
    tools: HashMap<String, Tool>,
}

impl Conversation {
    pub fn event(&mut self, event: Event, cwd: &Path) -> Option<Value> {
        match event {
            Event::MessageUpdate {
                assistant_message_event,
            } => match assistant_message_event {
                Delta::Text { delta } => Some(text_chunk("agent_message_chunk", delta)),
                Delta::Thinking { delta } => Some(text_chunk("agent_thought_chunk", delta)),
                Delta::Tool {
                    tool_call,
                    content_index,
                    partial,
                } => {
                    let call = tool_call.or_else(|| {
                        match partial?.content.into_iter().nth(content_index)? {
                            Block::ToolCall(call) => Some(call),
                            _ => None,
                        }
                    })?;
                    self.call(&call.id, &call.name, &call.arguments, Status::Pending, cwd)
                }
                Delta::Other => None,
            },
            Event::ToolExecutionStart {
                tool_call_id,
                tool_name,
                args,
            } => self.call(&tool_call_id, &tool_name, &args, Status::Running, cwd),
            Event::ToolExecutionUpdate {
                tool_call_id,
                tool_name,
                partial_result,
            } => self.result(&tool_call_id, &tool_name, &partial_result, Status::Running),
            Event::ToolExecutionEnd {
                tool_call_id,
                tool_name,
                result,
                is_error,
            } => self.result(
                &tool_call_id,
                &tool_name,
                &result,
                if is_error {
                    Status::Failed
                } else {
                    Status::Complete
                },
            ),
            Event::AutoRetryStart {
                attempt,
                max_attempts,
                delay_ms,
            } => Some(text_chunk(
                "agent_message_chunk",
                format!(
                    "Pi is retrying (attempt {attempt}/{max_attempts}, waiting {delay_ms} ms)."
                ),
            )),
            Event::AutoRetryEnd { success } => Some(text_chunk(
                "agent_message_chunk",
                if success {
                    "Pi's retry finished."
                } else {
                    "Pi's retry failed."
                },
            )),
            Event::CompactionStart { reason } if reason != "manual" => Some(compaction_started()),
            Event::LegacyAutoCompactionStart => Some(compaction_started()),
            Event::CompactionEnd {
                reason,
                aborted: false,
                error_message,
            } if reason != "manual" => {
                Some(error_message.map_or_else(compaction_finished, |error| {
                    text_chunk(
                        "agent_message_chunk",
                        format!("Pi could not compact the session: {error}"),
                    )
                }))
            }
            Event::LegacyAutoCompactionEnd => Some(compaction_finished()),
            Event::SessionInfoChanged { name } => name.map(title_update),
            Event::ExtensionError { error } => Some(text_chunk(
                "agent_message_chunk",
                format!("Pi extension: {error}"),
            )),
            _ => None,
        }
    }

    fn call(
        &mut self,
        id: &str,
        name: &str,
        args: &Args,
        status: Status,
        cwd: &Path,
    ) -> Option<Value> {
        let title = if name == "bash" {
            args.command
                .as_deref()
                .filter(|command| !command.is_empty())
                .unwrap_or(name)
        } else {
            name
        };
        let locations = args
            .path
            .as_deref()
            .and_then(|path| crate::platform::external_path(path).ok())
            .map(|path| {
                let path = crate::platform::path_text(&cwd.join(path));
                args.offset.map_or_else(
                    || json!({"path": path}),
                    |line| json!({"path": path, "line": line}),
                )
            })
            .into_iter()
            .collect::<Vec<_>>();
        let update = if let Some(tool) = self.tools.get_mut(id) {
            if tool.status.finished()
                || (tool.status == Status::Running && status == Status::Pending)
                || (tool.status == status && tool.title == title && tool.locations == locations)
            {
                return None;
            }
            *tool = Tool {
                status,
                title: title.to_owned(),
                locations,
            };
            tool_update(id, tool)
        } else {
            let tool = Tool {
                status,
                title: title.to_owned(),
                locations,
            };
            let mut first = tool_update(id, &tool);
            first["sessionUpdate"] = json!("tool_call");
            first["kind"] = json!(tool_kind(name));
            self.tools.insert(id.to_owned(), tool);
            first
        };
        Some(update)
    }

    fn result(
        &mut self,
        id: &str,
        name: &str,
        result: &ToolResult,
        status: Status,
    ) -> Option<Value> {
        let mut update = if let Some(tool) = self.tools.get_mut(id) {
            if tool.status.finished() {
                return None;
            }
            tool.status = status;
            json!({"sessionUpdate":"tool_call_update", "toolCallId":id, "status": status.wire()})
        } else {
            self.tools.insert(
                id.to_owned(),
                Tool {
                    status,
                    title: name.to_owned(),
                    locations: Vec::new(),
                },
            );
            json!({"sessionUpdate":"tool_call", "toolCallId":id, "title":name, "kind":tool_kind(name), "status":status.wire()})
        };
        let text = result.text();
        if !text.is_empty() {
            update["content"] = json!([{"type":"content", "content":{"type":"text", "text":text}}]);
        }
        Some(update)
    }

    pub fn close_calls(&self, cancelled: bool) -> impl Iterator<Item = Value> + '_ {
        let status = if cancelled {
            Status::Cancelled
        } else {
            Status::Failed
        };
        self.tools.iter().filter(|(_, tool)| !tool.status.finished()).map(move |(id, _)| {
            json!({"sessionUpdate":"tool_call_update", "toolCallId":id, "status": status.wire()})
        })
    }

    pub fn replay(messages: Vec<Message>, cwd: &Path) -> Vec<Value> {
        let mut conversation = Self::default();
        let mut history = Vec::new();
        for message in messages {
            match message {
                Message::User { content } => {
                    let text = match content {
                        UserContent::Text(text) => text,
                        UserContent::Blocks(blocks) => blocks
                            .into_iter()
                            .filter_map(|block| match block {
                                Block::Text { text } => Some(text),
                                _ => None,
                            })
                            .collect(),
                    };
                    if !text.is_empty() {
                        history.push(text_chunk("user_message_chunk", text));
                    }
                }
                Message::Assistant { content, .. } => {
                    history.extend(content.into_iter().filter_map(|block| match block {
                        Block::Text { text } => Some(text_chunk("agent_message_chunk", text)),
                        Block::Thinking { thinking } => {
                            Some(text_chunk("agent_thought_chunk", thinking))
                        }
                        Block::ToolCall(call) => conversation.call(
                            &call.id,
                            &call.name,
                            &call.arguments,
                            Status::Pending,
                            cwd,
                        ),
                        Block::Other => None,
                    }))
                }
                Message::ToolResult {
                    tool_call_id,
                    tool_name,
                    is_error,
                    result,
                } => {
                    let status = if is_error {
                        Status::Failed
                    } else {
                        Status::Complete
                    };
                    history.extend(conversation.result(&tool_call_id, &tool_name, &result, status));
                }
                Message::Other => {}
            }
        }
        history
    }
}

fn tool_update(id: &str, tool: &Tool) -> Value {
    json!({"sessionUpdate":"tool_call_update", "toolCallId":id, "title":tool.title, "status":tool.status.wire(), "locations":tool.locations})
}

fn tool_kind(name: &str) -> &'static str {
    match name {
        "read" => "read",
        "find" | "grep" | "ls" => "search",
        "edit" | "write" => "edit",
        "bash" => "execute",
        _ => "other",
    }
}

fn compaction_started() -> Value {
    text_chunk(
        "agent_message_chunk",
        "Pi is automatically compacting the session.",
    )
}

fn compaction_finished() -> Value {
    text_chunk("agent_message_chunk", "Pi finished compacting the session.")
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub(super) enum PromptBlock {
    Text {
        text: String,
    },
    Image {
        mime_type: String,
        data: String,
    },
    ResourceLink {
        uri: String,
    },
    Resource {
        resource: Resource,
    },
    Audio {
        mime_type: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Resource {
    uri: String,
    mime_type: Option<String>,
    text: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Image {
    #[serde(rename = "type")]
    kind: &'static str,
    mime_type: String,
    data: String,
}

pub(super) fn prompt(blocks: Vec<Value>) -> super::Result<Value> {
    let mut message = String::new();
    let mut images = Vec::new();
    for block in blocks {
        let block = serde_json::from_value(block)
            .map_err(|error| format!("Invalid Pi prompt block: {error}"))?;
        match block {
            PromptBlock::Text { text } => message.push_str(&text),
            PromptBlock::Image { mime_type, data } => images.push(Image {
                kind: "image",
                mime_type,
                data,
            }),
            PromptBlock::ResourceLink { uri } => message.push_str(&format!("\n[Context] {uri}")),
            PromptBlock::Resource { resource } => {
                message.push_str(&format!("\n[Embedded Context] {}", resource.uri));
                if let Some(mime) = resource.mime_type {
                    message.push_str(&format!(" ({mime})"));
                }
                if let Some(text) = resource.text {
                    message.push('\n');
                    message.push_str(&text);
                }
            }
            PromptBlock::Audio { mime_type } => {
                message.push_str(&format!("\n[Audio] ({mime_type}) not supported by Pi"))
            }
            PromptBlock::Other => {}
        }
    }
    Ok(json!({"message":message, "images":images}))
}
