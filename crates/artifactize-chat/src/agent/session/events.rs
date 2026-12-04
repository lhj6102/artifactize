//! Chat-owned persisted conversation records.
use artifactize_provider::llm::Code;
use rig_core::message::{AssistantContent, Message, ToolCall};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "outcome", content = "value", rename_all = "camelCase")]
pub enum Answer {
    Completed(String),
    Failed {
        code: Option<Code>,
        message: Option<String>,
    },
    Empty,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<crate::types::Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send: Option<usize>,
    #[serde(flatten)]
    pub kind: Kind,
}
impl Event {
    /// The shared typed JSONL boundary. Unknown kinds and malformed known records are errors;
    /// unknown header metadata remains compatible through Header::extra.
    pub fn parse(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(bytes)
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Kind {
    Message(MessageEvent),
    Send(Send),
    Answer(Answer),
    /// Display-only single outcome while other tool calls from the same turn still run.
    ToolOutcome(MessageEvent),
    /// Display-only provider delivery; never part of replay history or usage calculations.
    Delivery(Delivery),
    /// Display-only ACP tool call start (never replayed as a direct-API `Message`).
    AcpToolCall(AcpToolCallEvent),
    /// Display-only ACP tool call update (status, output, diff, locations).
    AcpToolUpdate(AcpToolUpdateEvent),
    /// Display-only ACP agent plan snapshot.
    AcpPlan(AcpPlanEvent),
    /// Display-only ACP permission prompt / settlement record.
    AcpPermission(AcpPermissionEvent),
    AcpQuestion {
        question_id: String,
        fields: Vec<artifactize_chat_client::QuestionField>,
        blocking: bool,
    },
    AcpQuestionSettled {
        question_id: String,
        status: artifactize_chat_client::QuestionStatus,
    },
    /// Display-only explicit cross-engine or vendor handoff marker.
    Handoff(HandoffEvent),
    Task(artifactize_chat_client::Task),
    Links {
        links: Vec<artifactize_chat_client::Link>,
    },
    /// Display-only notice (e.g. config fallback or stream coalescing).
    Notice {
        text: String,
    },
    /// Display-only ACP message content other than text (an image, audio, a resource or a
    /// link), in its place among the turn's prose.
    AcpContent {
        content: artifactize_chat_client::ContentBlock,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpToolCallEvent {
    pub call_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub title: String,
    pub tool_kind: crate::chat::ToolKind,
    pub status: crate::acp::ToolStatus,
    pub summary: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub arguments: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locations: Vec<crate::acp::ToolLocation>,
    /// What the agent reported about the call, in its order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<artifactize_chat_client::ToolContent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(flatten)]
    pub legacy: LegacyToolContent,
}

/// How a conversation recorded before ordered tool content kept a tool's text and its one
/// diff: read, never written.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyToolContent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<crate::acp::ToolDiff>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub output_truncated: bool,
}

impl LegacyToolContent {
    /// Its text replaces the tool's text and its diff the tool's diff, as they did then.
    pub(crate) fn apply(&self, content: &mut Vec<artifactize_chat_client::ToolContent>) {
        use artifactize_chat_client::{ContentBlock, ToolContent};
        if let Some(output) = &self.output {
            content.retain(|item| {
                !matches!(
                    item,
                    ToolContent::Content {
                        content: ContentBlock::Text { .. }
                    }
                )
            });
            content.insert(
                0,
                ToolContent::Content {
                    content: ContentBlock::Text {
                        text: output.clone(),
                        truncated: self.output_truncated,
                    },
                },
            );
        }
        if let Some(diff) = &self.diff {
            content.retain(|item| !matches!(item, ToolContent::Diff(_)));
            content.push(ToolContent::Diff(artifactize_chat_client::ToolDiff {
                path: diff.path.clone(),
                old_text: diff.old_text.clone(),
                new_text: diff.new_text.clone(),
                truncated: diff.truncated,
            }));
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpToolUpdateEvent {
    pub call_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The agent's own name for the tool, when an update gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_kind: Option<crate::chat::ToolKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<crate::acp::ToolStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locations: Option<Vec<crate::acp::ToolLocation>>,
    /// The content that replaces the call's: empty clears it, absent leaves it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Vec<artifactize_chat_client::ToolContent>>,
    /// The next part of a running command's output, appended to its terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_output: Option<TerminalOutput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(flatten)]
    pub legacy: LegacyToolContent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalOutput {
    pub terminal_id: String,
    pub text: String,
    /// Output was left out before this part.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpPlanEvent {
    pub steps: Vec<crate::acp::PlanStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpPermissionEvent {
    pub permission_id: String,
    pub title: String,
    pub tool_kind: crate::chat::ToolKind,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default)]
    pub options: Vec<crate::acp::PermissionOption>,
    pub status: crate::acp::PermissionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_option_id: Option<String>,
    /// The tool call the request is about, and what the request showed of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<artifactize_chat_client::ToolContent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffEvent {
    pub from: String,
    pub to: String,
    pub summary: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeliveryKind {
    Text,
    Summary,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeliveryState {
    Delta,
    Complete,
    Interrupted,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Delivery {
    pub turn: usize,
    pub attempt: usize,
    pub block: crate::types::DeliveryBlock,
    #[serde(rename = "contentKind")]
    pub kind: DeliveryKind,
    pub text: String,
    pub state: DeliveryState,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", from = "MessageWire")]
pub struct MessageEvent {
    pub turn: usize,
    message: Message,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub repair: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub is_error: Vec<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub plugin_tools: Vec<PluginTool>,
    // The complete message stays on the wire for replay; only the safe, known targets
    // are exposed to the transcript. The key is the position in the assistant message.
    #[serde(skip)]
    targets: BTreeMap<usize, BuiltinTarget>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginTool {
    pub index: usize,
    pub plugin_name: String,
    pub tool_name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MessageWire {
    #[serde(default)]
    turn: usize,
    message: Message,
    #[serde(default)]
    repair: bool,
    #[serde(default)]
    is_error: Vec<bool>,
    question: Option<String>,
    #[serde(default)]
    plugin_tools: Vec<PluginTool>,
}

impl From<MessageWire> for MessageEvent {
    fn from(wire: MessageWire) -> Self {
        Self::new(
            wire.turn,
            wire.message,
            wire.repair,
            wire.is_error,
            wire.question,
        )
        .with_plugin_tools(wire.plugin_tools)
    }
}

impl MessageEvent {
    pub fn new(
        turn: usize,
        message: Message,
        repair: bool,
        is_error: Vec<bool>,
        question: Option<String>,
    ) -> Self {
        let targets = match &message {
            Message::Assistant { content, .. } => content
                .iter()
                .enumerate()
                .filter_map(|(index, part)| match part {
                    AssistantContent::ToolCall(call) => {
                        BuiltinTarget::decode(call).map(|target| (index, target))
                    }
                    _ => None,
                })
                .collect(),
            _ => BTreeMap::new(),
        };
        Self {
            turn,
            message,
            repair,
            is_error,
            question,
            targets,
            plugin_tools: Vec::new(),
        }
    }

    pub fn with_plugin_tools(mut self, tools: Vec<PluginTool>) -> Self {
        self.plugin_tools = tools;
        self
    }

    pub fn tool_identity(&self, index: usize, name: &str) -> (Option<String>, Option<String>) {
        match self.plugin_tools.iter().find(|tool| tool.index == index) {
            Some(tool) => (Some(tool.plugin_name.clone()), Some(tool.tool_name.clone())),
            // The unsplit legacy provider name is still useful as a display label, but
            // only newly recorded calls can identify an MCP server unambiguously.
            None => (None, Some(name.to_owned())),
        }
    }

    pub fn message(&self) -> &Message {
        &self.message
    }

    pub(crate) fn builtin_target_parts(
        &self,
        index: usize,
    ) -> (Option<&std::path::Path>, Option<&str>) {
        self.builtin_target(index).map_or((None, None), |target| {
            (target.path.as_deref(), target.pattern.as_deref())
        })
    }

    pub(super) fn builtin_target(&self, index: usize) -> Option<&BuiltinTarget> {
        self.targets.get(&index)
    }
}

#[derive(Debug, Clone)]
pub(super) struct BuiltinTarget {
    pub path: Option<PathBuf>,
    pub pattern: Option<String>,
}

impl BuiltinTarget {
    fn decode(call: &ToolCall) -> Option<Self> {
        let name = call.function.name.as_str();
        let builtin = ["read", "list", "glob", "grep", "view_image"]
            .iter()
            .any(|base| {
                name == *base
                    || name
                        .strip_prefix(base)
                        .is_some_and(|rest| rest.starts_with('_'))
            });
        builtin.then(|| {
            let text = |field| call.function.arguments.get(field).and_then(Value::as_str);
            Self {
                path: text("path")
                    .and_then(|path| crate::platform::files::path_from_text(path).ok()),
                pattern: text("pattern").map(str::to_owned),
            }
        })
    }
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Send {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub framing: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_changed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    /// The engine a Chat turn runs on, as [`crate::chat::ChatTarget::engine_label`] names it: the
    /// next turn hands off from it when the picker chose another.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    /// What the user attached to the message, bounded when it was sent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<artifactize_chat_client::ContentBlock>,
}
