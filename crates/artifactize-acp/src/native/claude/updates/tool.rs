use std::path::{Path, PathBuf};

use artifactize_provider::claude_stream::{ClaudeToolUseId, ResultBlock, ResultContent};
use serde_json::{Map, Value, json};

use super::plan::TaskChange;
use crate::native::tool_title;
use crate::wire::{
    DIFF_BYTES, LINK_BYTES, MEDIA_BYTES, PERMISSION_DETAIL_BYTES, TOOL_CONTENT_ITEMS, TOOL_LINKS,
    TOOL_OUTPUT_BYTES,
};

pub(in crate::native::claude) const EXIT_PLAN_MODE: &str = "ExitPlanMode";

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
    /// The first line a read starts at.
    line: Option<u64>,
    fields: Map<String, Value>,
    diff: Option<Diff>,
    plan: Option<String>,
}

struct Diff {
    old: Option<String>,
    new: String,
}

impl Tool {
    pub(super) fn new(cwd: &Path, name: &str, input: &Value) -> Self {
        let (label, kind) = label_and_kind(name);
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
            "WebSearch" | "ToolSearch" => field(input, "query"),
            "WebFetch" => field(input, "url"),
            "Agent" | "Task" => field(input, "description"),
            _ => path.as_deref().map(crate::platform::path_text),
        };
        // A read from an offset names its lines, as Claude Code's own view of the call does.
        let (line, range) = match (
            name,
            input.get("offset").and_then(Value::as_u64),
            input.get("limit").and_then(Value::as_u64),
        ) {
            ("Read", Some(offset), Some(limit)) if limit > 0 => (
                Some(offset.max(1)),
                format!(
                    " (lines {}-{})",
                    offset.max(1),
                    offset.max(1).saturating_add(limit - 1)
                ),
            ),
            ("Read", Some(offset), _) => (
                Some(offset.max(1)),
                format!(" (from line {})", offset.max(1)),
            ),
            _ => (None, String::new()),
        };
        let name = name[..name.floor_char_boundary(PERMISSION_DETAIL_BYTES)].to_owned();
        let label =
            tool_title::qualified_mcp(&name).unwrap_or_else(|| field_text(label).to_owned());
        let title = match detail {
            Some(detail) => format!("{label}: {detail}{range}"),
            None => label,
        };
        let plan = match input.get("plan").and_then(Value::as_str) {
            Some(text) if name == EXIT_PLAN_MODE && !text.trim().is_empty() => {
                // Leave one character past the client's output bound to signal truncation.
                let limit = TOOL_OUTPUT_BYTES + char::MAX.len_utf8();
                Some(text[..text.floor_char_boundary(limit)].to_owned())
            }
            _ => None,
        };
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
            line,
            fields,
            diff,
            plan,
        }
    }

    pub(super) fn description(&self, id: &ClaudeToolUseId, status: &str) -> Value {
        let locations: Vec<_> = self
            .path
            .iter()
            .map(|path| {
                let mut location = json!({"path": crate::platform::path_text(path)});
                if let Some(line) = self.line {
                    location["line"] = json!(line);
                }
                location
            })
            .collect();
        let mut call = json!({
            "toolCallId": id, "title": self.title, "name": self.name, "kind": self.kind,
            "status": status, "locations": locations, "rawInput": self.fields,
        });
        if let Some(plan) = &self.plan {
            call["content"] =
                json!([{"type": "content", "content": {"type": "text", "text": plan}}]);
        }
        call
    }

    pub(super) fn started(&self, id: &ClaudeToolUseId, status: &str) -> Value {
        self.update(id, "tool_call", status)
    }

    pub(super) fn progress(&self, id: &ClaudeToolUseId) -> Value {
        self.update(id, "tool_call_update", "in_progress")
    }

    fn update(&self, id: &ClaudeToolUseId, session_update: &str, status: &str) -> Value {
        let mut update = self.description(id, status);
        update["sessionUpdate"] = json!(session_update);
        if let Some((path, diff)) = self.path.as_deref().zip(self.diff.as_ref()) {
            update["content"] = json!([{"type": "diff", "path": crate::platform::path_text(path), "oldText": diff.old, "newText": diff.new}]);
        }
        update
    }
}

fn label_and_kind(name: &str) -> (&str, &'static str) {
    match name {
        "Read" => ("Read", "read"),
        "NotebookRead" => ("Read notebook", "read"),
        "Glob" => ("Find files", "search"),
        "Grep" => ("Search files", "search"),
        "ToolSearch" => ("Find tools", "search"),
        "WebSearch" => ("Search the web", "search"),
        "WebFetch" => ("Fetch page", "fetch"),
        "Edit" | "MultiEdit" => ("Edit file", "edit"),
        "Write" => ("Write file", "edit"),
        "NotebookEdit" => ("Edit notebook", "edit"),
        "Bash" => ("Run command", "execute"),
        "PowerShell" => ("Run PowerShell command", "execute"),
        "EnterPlanMode" => ("Enter plan mode", "think"),
        EXIT_PLAN_MODE => ("Leave plan mode", "switch_mode"),
        "TodoWrite" => ("Update tasks", "think"),
        "Agent" | "Task" => ("Run subagent", "other"),
        "TaskOutput" => ("Read task output", "read"),
        "TaskStop" => ("Stop task", "other"),
        "EnterWorktree" => ("Enter worktree", "other"),
        "ExitWorktree" => ("Leave worktree", "other"),
        "LSP" => ("Inspect code", "search"),
        "AskUserQuestion" => ("Ask a question", "other"),
        "Skill" => ("Load skill", "other"),
        "ListMcpResourcesTool" => ("List MCP resources", "read"),
        "ReadMcpResourceTool" => ("Read MCP resource", "fetch"),
        _ => (name, "other"),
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
    /// The diffs Claude Code applied, which can differ from the edit it was asked for.
    diffs: Vec<Value>,
    images: Vec<Value>,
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
        let mut images = Vec::new();
        match content {
            ResultContent::Text(chunk) => add(&chunk),
            ResultContent::Blocks(blocks) => {
                for block in &blocks {
                    match block {
                        ResultBlock::Text { text } => add(text),
                        // Larger images are left to the client's own bound.
                        ResultBlock::Image { source } if source.data.len() <= MEDIA_BYTES => images
                            .push(json!({"type": "image", "mimeType": field_text(&source.media_type), "data": source.data})),
                        _ => {}
                    }
                }
            }
            ResultContent::Other(value) => add(&value.to_string()),
        }
        Self {
            text,
            failed,
            diffs: if failed {
                Vec::new()
            } else {
                applied_diffs(sidecar)
            },
            images,
            links: resource_links(sidecar),
        }
    }

    pub(super) fn update(&self, id: &ClaudeToolUseId) -> Value {
        let status = if self.failed { "failed" } else { "completed" };
        let mut update =
            json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": status});
        let text = (!self.text.is_empty()).then(|| json!({"type": "text", "text": self.text}));
        let content: Vec<_> = self
            .diffs
            .iter()
            .cloned()
            .chain(
                text.into_iter()
                    .chain(self.images.iter().cloned())
                    .chain(self.links.iter().cloned())
                    .map(|block| json!({"type": "content", "content": block})),
            )
            .collect();
        if !content.is_empty() {
            update["content"] = json!(content);
        }
        update
    }
}

/// The diff Claude Code reports once an edit or write is applied: one per hunk of its
/// `structuredPatch`, or a created file's whole content.
fn applied_diffs(sidecar: Option<&Value>) -> Vec<Value> {
    let Some(sidecar) = sidecar else {
        return Vec::new();
    };
    let Some(path) = sidecar
        .get("filePath")
        .and_then(Value::as_str)
        .and_then(|path| crate::platform::external_path(path).ok())
        .map(|path| crate::platform::path_text(&path))
    else {
        return Vec::new();
    };
    let diff = |old: Option<&str>, new: &str| json!({"type": "diff", "path": path, "oldText": old.map(cap_diff), "newText": cap_diff(new)});
    match sidecar.get("structuredPatch").and_then(Value::as_array) {
        Some(hunks) if !hunks.is_empty() => hunks
            .iter()
            .filter_map(|hunk| hunk.get("lines")?.as_array())
            .map(|lines| {
                let (old, new) =
                    super::super::super::diff::sides(lines.iter().filter_map(Value::as_str));
                diff(Some(&old), &new)
            })
            .take(TOOL_CONTENT_ITEMS)
            .collect(),
        _ => match (
            sidecar.get("type").and_then(Value::as_str),
            sidecar.get("content").and_then(Value::as_str),
        ) {
            (Some("create"), Some(content)) => vec![diff(None, content)],
            _ => Vec::new(),
        },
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
