use std::path::{Path, PathBuf};

use artifactize_provider::claude_stream::{ClaudeToolUseId, ResultBlock, ResultContent};
use serde_json::{Map, Value, json};

use super::plan::TaskChange;
use crate::wire::{DIFF_BYTES, LINK_BYTES, PERMISSION_DETAIL_BYTES, TOOL_LINKS, TOOL_OUTPUT_BYTES};

pub(super) struct Call {
    pub(super) sequence: usize,
    pub(super) shown: bool,
    pub(super) plan: TaskChange,
    state: State,
}

#[derive(PartialEq, Eq)]
enum State {
    Requested,
    Started,
}

impl Call {
    pub(super) fn new(
        sequence: usize,
        tool: &Tool,
        input: &Value,
        shown: bool,
        pending: bool,
    ) -> Self {
        Self {
            sequence,
            shown,
            plan: TaskChange::new(&tool.name, input),
            state: if pending {
                State::Requested
            } else {
                State::Started
            },
        }
    }

    pub(super) fn start(&mut self) -> bool {
        std::mem::replace(&mut self.state, State::Started) == State::Requested
    }
}

pub(super) struct Tool {
    name: String,
    kind: &'static str,
    title: String,
    path: Option<PathBuf>,
    fields: Map<String, Value>,
    diff: Option<Diff>,
}

struct Diff {
    old: Option<String>,
    new: String,
}

impl Tool {
    pub(super) fn new(cwd: &Path, name: &str, input: &Value) -> Self {
        let kind = match name {
            "Read" | "NotebookRead" => "read",
            "Glob" | "Grep" | "WebSearch" => "search",
            "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => "edit",
            "Bash" | "PowerShell" => "execute",
            "WebFetch" => "fetch",
            "EnterPlanMode" | "ExitPlanMode" | "TodoWrite" => "think",
            _ => "other",
        };
        let path = ["file_path", "notebook_path", "path"]
            .into_iter()
            .find_map(|key| {
                input
                    .get(key)?
                    .as_str()
                    .filter(|path| !path.is_empty() && path.len() <= PERMISSION_DETAIL_BYTES)
            })
            .map(|path| cwd.join(Path::new(path)));
        let fields = ["command", "description", "file_path", "path", "url", "cwd"]
            .into_iter()
            .filter_map(|key| {
                let text = field(input, key)?;
                Some((key.to_owned(), json!(text)))
            })
            .collect();
        let detail = match name {
            "Bash" | "PowerShell" => {
                field(input, "description").or_else(|| field(input, "command"))
            }
            "Grep" | "Glob" => field(input, "pattern"),
            "WebSearch" => field(input, "query"),
            "WebFetch" => field(input, "url"),
            "Agent" | "Task" => field(input, "description"),
            _ => path.as_deref().map(crate::platform::path_text),
        };
        let name = name[..name.floor_char_boundary(PERMISSION_DETAIL_BYTES)].to_owned();
        let title = detail.map_or_else(|| name.clone(), |detail| format!("{name}: {detail}"));
        let diff = match name.as_str() {
            "Edit" => input
                .get("new_string")
                .and_then(Value::as_str)
                .map(|new| Diff {
                    new: cap_diff(new),
                    old: input
                        .get("old_string")
                        .and_then(Value::as_str)
                        .map(cap_diff),
                }),
            "Write" => input
                .get("content")
                .and_then(Value::as_str)
                .map(|new| Diff {
                    new: cap_diff(new),
                    old: None,
                }),
            _ => None,
        };
        Self {
            name,
            kind,
            title,
            path,
            fields,
            diff,
        }
    }

    pub(super) fn description(&self, id: &ClaudeToolUseId) -> Value {
        let locations: Vec<_> = self
            .path
            .iter()
            .map(|path| json!({"path": crate::platform::path_text(path)}))
            .collect();
        json!({"toolCallId": id, "title": self.title, "kind": self.kind, "locations": locations, "rawInput": self.fields})
    }

    pub(super) fn started(&self, id: &ClaudeToolUseId, status: &str) -> Value {
        self.update(id, "tool_call", status)
    }

    pub(super) fn progress(&self, id: &ClaudeToolUseId) -> Value {
        self.update(id, "tool_call_update", "in_progress")
    }

    fn update(&self, id: &ClaudeToolUseId, session_update: &str, status: &str) -> Value {
        let mut update = self.description(id);
        update["sessionUpdate"] = json!(session_update);
        update["status"] = json!(status);
        if let Some((path, diff)) = self.path.as_deref().zip(self.diff.as_ref()) {
            update["content"] = json!([{"type": "diff", "path": crate::platform::path_text(path), "oldText": diff.old, "newText": diff.new}]);
        }
        update
    }
}

fn field(input: &Value, key: &str) -> Option<String> {
    let text = input.get(key)?.as_str()?.trim();
    (!text.is_empty()).then(|| text[..text.floor_char_boundary(PERMISSION_DETAIL_BYTES)].to_owned())
}

fn cap_diff(text: &str) -> String {
    // Let the ACP client apply its own redaction-aware truncation to both sides.
    text[..text.floor_char_boundary(DIFF_BYTES / 2 + char::MAX.len_utf8())].to_owned()
}

pub(super) struct ToolResult {
    pub(super) text: String,
    pub(super) failed: bool,
    links: Vec<Value>,
}

impl ToolResult {
    /// `sidecar` is the CLI's structured result beside the tool_result: for an MCP tool it
    /// lists the `resource_link` blocks the server returned, which the text only names.
    pub(super) fn new(content: ResultContent, failed: bool, sidecar: Option<&Value>) -> Self {
        // Allow one character beyond the client's output limit so the client can mark
        // its own truncation even when the CLI emits a much larger tool result.
        let limit = TOOL_OUTPUT_BYTES + char::MAX.len_utf8();
        let mut text = String::new();
        let mut add = |chunk: &str| {
            if text.len() < limit && !chunk.is_empty() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&chunk[..chunk.floor_char_boundary(limit - text.len())]);
            }
        };
        match content {
            ResultContent::Text(chunk) => add(&chunk),
            ResultContent::Blocks(blocks) => {
                for block in &blocks {
                    if let ResultBlock::Text { text } = block {
                        add(text);
                    }
                }
            }
            ResultContent::Other(value) => add(&value.to_string()),
        }
        Self {
            text,
            failed,
            links: resource_links(sidecar),
        }
    }

    pub(super) fn update(&self, id: &ClaudeToolUseId) -> Value {
        let status = if self.failed { "failed" } else { "completed" };
        let mut update =
            json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": status});
        let text = (!self.text.is_empty()).then(|| json!({"type": "text", "text": self.text}));
        let content: Vec<_> = text
            .into_iter()
            .chain(self.links.iter().cloned())
            .map(|block| json!({"type": "content", "content": block}))
            .collect();
        if !content.is_empty() {
            update["content"] = json!(content);
        }
        update
    }
}

/// The MCP `resource_link` blocks Claude Code keeps beside a tool's text, as ACP content.
fn resource_links(sidecar: Option<&Value>) -> Vec<Value> {
    sidecar
        .and_then(|sidecar| sidecar.get("resourceLinks"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|link| {
            let uri = link.get("uri")?.as_str()?;
            let name = link.get("name").and_then(Value::as_str).unwrap_or(uri);
            (!uri.is_empty() && uri.len() <= LINK_BYTES).then(|| {
                let mut block =
                    json!({"type": "resource_link", "uri": uri, "name": field_text(name)});
                if let Some(title) = link.get("title").and_then(Value::as_str) {
                    block["title"] = json!(field_text(title));
                }
                block
            })
        })
        .take(TOOL_LINKS)
        .collect()
}

fn field_text(text: &str) -> &str {
    &text[..text.floor_char_boundary(PERMISSION_DETAIL_BYTES)]
}
