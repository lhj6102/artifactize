//! Translate CLI text, thought and tool activity into ACP updates. Tool fields are
//! display hints only; the bridge does not open a path or run a command from them.

mod plan;
mod tool;

use std::{
    collections::{HashMap, VecDeque},
    path::Path,
};

use artifactize_provider::claude_stream::{
    Block, ClaudeToolUseId, Delta, Line, ResultContent, StreamEvent, System, UserBlock, UserContent,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use self::tool::{Call, Tool, ToolResult};
pub(super) use self::{plan::Plans, tool::EXIT_PLAN_MODE};
use super::{Result, question};
use crate::wire::{FINAL_ANSWER_BYTES, TURN_DISPLAY_EVENTS};

#[derive(Default)]
pub(super) struct Updates {
    // Streams of subagents can interleave with the outer model's own stream.
    prefixes: HashMap<Option<ClaudeToolUseId>, VecDeque<Prefix>>,
    prefix_count: usize,
    calls: HashMap<ClaudeToolUseId, Call>,
    pub(super) questions: question::Calls,
    sequence: usize,
    plans: Plans,
    delivered_answer_text: bool,
}

type Emit<'a> = &'a mut dyn FnMut(Value) -> Result<()>;

impl Updates {
    pub(super) fn with_plans(plans: Plans) -> Self {
        Self {
            plans,
            ..Default::default()
        }
    }

    pub(super) fn into_plans(self) -> Plans {
        self.plans
    }

    pub(super) fn line(
        &mut self,
        line: Line,
        cwd: &Path,
        mut emit: impl FnMut(Value) -> Result<()>,
    ) -> Result<()> {
        match line {
            Line::StreamEvent {
                event,
                parent_tool_use_id,
            } => self.stream(event, parent_tool_use_id, &mut emit),
            Line::Assistant(assistant) if assistant.error.is_none() => {
                let parent = assistant.parent_tool_use_id;
                for block in assistant.message.content {
                    match block {
                        Block::Text { text } => {
                            self.assembled(&parent, Kind::Text, &text, &mut emit)?
                        }
                        Block::Thinking { thinking, .. } => {
                            self.assembled(&parent, Kind::Thought, &thinking, &mut emit)?
                        }
                        Block::ToolUse { id, name, input } => {
                            self.questions.observe(&id, &name);
                            self.tool(cwd, &id, &name, &input, &mut emit)?;
                        }
                        Block::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                        } => self.tool_result(&tool_use_id, content, is_error, None, &mut emit)?,
                        Block::Other => {}
                    }
                }
                Ok(())
            }
            Line::System(System::LocalCommandOutput { content }) => {
                self.emit_text(&None, Kind::Text, &content, &mut emit)
            }
            Line::User(user) => {
                let UserContent::Blocks(blocks) = user.message.content else {
                    return Ok(());
                };
                let sidecar = (blocks
                    .iter()
                    .filter(|block| matches!(block, UserBlock::ToolResult { .. }))
                    .count()
                    == 1)
                    .then_some(user.tool_use_result.as_ref())
                    .flatten();
                for block in blocks {
                    if let UserBlock::ToolResult {
                        tool_use_id,
                        content,
                        is_error,
                    } = block
                    {
                        self.tool_result(&tool_use_id, content, is_error, sidecar, &mut emit)?;
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub(super) fn permission(
        &mut self,
        cwd: &Path,
        id: &ClaudeToolUseId,
        name: &str,
        input: &Value,
        mut emit: impl FnMut(Value) -> Result<()>,
    ) -> Result<Value> {
        let tool = Tool::new(cwd, name, input);
        // Permissions can race the consolidated assistant message. Present the call first
        // if necessary so the ACP request always refers to a tool the client knows about.
        let call = tool.description(id, "pending");
        if !self.calls.contains_key(id) {
            emit(tool.started(id, "pending"))?;
            self.track(id, &tool, input, true, true)?;
        }
        Ok(call)
    }

    fn track(
        &mut self,
        id: &ClaudeToolUseId,
        tool: &Tool,
        input: &Value,
        shown: bool,
        pending: bool,
    ) -> Result<()> {
        if self.calls.len() >= TURN_DISPLAY_EVENTS {
            return Err("Claude Code reported too many unfinished tool calls.".into());
        }
        self.sequence += 1;
        self.calls.insert(
            id.clone(),
            Call::new(self.sequence, tool, input, shown, pending),
        );
        Ok(())
    }

    fn tool(
        &mut self,
        cwd: &Path,
        id: &ClaudeToolUseId,
        name: &str,
        input: &Value,
        emit: Emit<'_>,
    ) -> Result<()> {
        let tool = Tool::new(cwd, name, input);
        if let Some(call) = self.calls.get_mut(id) {
            if call.start() {
                emit(tool.progress(id))?;
            }
            return Ok(());
        }
        if let Some(update) = plan::todo_write(name, input) {
            emit(update)?;
            return self.track(id, &tool, input, false, false);
        }
        let shown = !plan::is_task(name);
        if shown {
            emit(tool.started(id, "in_progress"))?;
        }
        self.track(id, &tool, input, shown, false)
    }

    fn tool_result(
        &mut self,
        id: &ClaudeToolUseId,
        content: ResultContent,
        is_error: bool,
        sidecar: Option<&Value>,
        emit: Emit<'_>,
    ) -> Result<()> {
        self.questions.take(id);
        let Some(call) = self.calls.remove(id) else {
            return Ok(());
        };
        let result = ToolResult::new(content, is_error, sidecar);
        if let Some(update) = self.plans.apply(&call.plan, &result, sidecar) {
            emit(update)?;
        }
        if call.shown {
            emit(result.update(id))?;
        }
        Ok(())
    }

    /// A completed result may carry the entire answer, or just repeat one already delivered.
    pub(super) fn result_text(
        &mut self,
        text: &str,
        mut emit: impl FnMut(Value) -> Result<()>,
    ) -> Result<()> {
        if !self.delivered_answer_text {
            self.emit_text(&None, Kind::Text, text, &mut emit)?;
        }
        Ok(())
    }

    pub(super) fn finish(
        &mut self,
        ending: &str,
        mut emit: impl FnMut(Value) -> Result<()>,
    ) -> Result<()> {
        let status = if ending == "cancelled" {
            "cancelled"
        } else {
            "failed"
        };
        let mut remaining: Vec<_> = self.calls.drain().filter(|(_, call)| call.shown).collect();
        remaining.sort_unstable_by_key(|(_, call)| call.sequence);
        remaining.into_iter().try_for_each(|(id, _)| {
            emit(json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": status}))
        })
    }

    fn stream(
        &mut self,
        event: StreamEvent,
        parent: Option<ClaudeToolUseId>,
        emit: Emit<'_>,
    ) -> Result<()> {
        let (index, kind, text) = match event {
            StreamEvent::MessageStart { .. } => {
                if let Some(blocks) = self.prefixes.remove(&parent) {
                    self.prefix_count -= blocks.len();
                }
                return Ok(());
            }
            StreamEvent::ContentBlockStart {
                content_block: Block::ToolUse { id, name, .. },
                ..
            } => {
                self.questions.observe(&id, &name);
                return Ok(());
            }
            StreamEvent::ContentBlockStart {
                index,
                content_block: Block::Text { text },
            }
            | StreamEvent::ContentBlockDelta {
                index,
                delta: Delta::Text { text },
            } => (index, Kind::Text, text),
            StreamEvent::ContentBlockStart {
                index,
                content_block: Block::Thinking { thinking, .. },
            }
            | StreamEvent::ContentBlockDelta {
                index,
                delta: Delta::Thinking { thinking },
            } => (index, Kind::Thought, thinking),
            _ => return Ok(()),
        };
        if text.is_empty() {
            return Ok(());
        }
        let blocks = self.prefixes.entry(parent.clone()).or_default();
        if let Some(prefix) = blocks
            .back_mut()
            .filter(|prefix| prefix.index == index && prefix.kind == kind)
        {
            prefix.extend(&text);
        } else {
            if self.prefix_count >= TURN_DISPLAY_EVENTS {
                return Err("Claude Code reported too many unassembled content blocks.".into());
            }
            blocks.push_back(Prefix::new(index, kind, &text));
            self.prefix_count += 1;
        }
        self.emit_text(&parent, kind, &text, emit)
    }

    fn assembled(
        &mut self,
        parent: &Option<ClaudeToolUseId>,
        kind: Kind,
        text: &str,
        emit: Emit<'_>,
    ) -> Result<()> {
        let remainder = self.prefixes.get_mut(parent).map_or(text, |blocks| {
            if let Some(prefix) = blocks
                .front()
                .filter(|prefix| prefix.kind == kind && prefix.matches(text))
            {
                let remainder = &text[prefix.bytes..];
                blocks.pop_front();
                self.prefix_count -= 1;
                remainder
            } else {
                text
            }
        });
        if self.prefixes.get(parent).is_some_and(VecDeque::is_empty) {
            self.prefixes.remove(parent);
        }
        self.emit_text(parent, kind, remainder, emit)
    }

    fn emit_text(
        &mut self,
        parent: &Option<ClaudeToolUseId>,
        kind: Kind,
        text: &str,
        emit: Emit<'_>,
    ) -> Result<()> {
        kind.emit(text, emit)?;
        self.delivered_answer_text |=
            parent.is_none() && kind == Kind::Text && !text.trim().is_empty();
        Ok(())
    }
}

/// Prefix matching keeps streamed text once, plus any tail the consolidated
/// message supplies after a partial stream. Keep a digest, not a copy of the text.
struct Prefix {
    index: usize,
    kind: Kind,
    bytes: usize,
    digest: Sha256,
}

impl Prefix {
    fn new(index: usize, kind: Kind, text: &str) -> Self {
        let mut prefix = Self {
            index,
            kind,
            bytes: 0,
            digest: Sha256::new(),
        };
        prefix.extend(text);
        prefix
    }

    fn extend(&mut self, text: &str) {
        self.bytes = self.bytes.saturating_add(text.len());
        self.digest.update(text.as_bytes());
    }

    fn matches(&self, text: &str) -> bool {
        text.get(..self.bytes).is_some_and(|prefix| {
            Sha256::digest(prefix.as_bytes()) == self.digest.clone().finalize()
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Thought,
}

impl Kind {
    fn emit(self, mut text: &str, emit: Emit<'_>) -> Result<()> {
        let update = match self {
            Self::Text => "agent_message_chunk",
            Self::Thought => "agent_thought_chunk",
        };
        while !text.is_empty() {
            // Large consolidated blocks must leave headroom for the outer JSON-RPC envelope.
            let (chunk, rest) = text.split_at(text.floor_char_boundary(FINAL_ANSWER_BYTES));
            emit(json!({"sessionUpdate": update, "content": {"type": "text", "text": chunk}}))?;
            text = rest;
        }
        Ok(())
    }
}

pub(super) fn thought(text: &str) -> Value {
    json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": text}})
}
