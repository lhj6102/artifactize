//! Chat presents the recorder's existing messages, streamed delivery, and ACP rich events
//! folded into one canonical `Block` model (`F-PURE-CORE`, `C-ACP-EDGE-ISOLATION`).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rig_core::message::{AssistantContent, Message, UserContent};
use serde::{Deserialize, Serialize};

use crate::{
    acp::{
        PermissionOption, PermissionRecord, PermissionStatus, PlanStep, ToolLocation, ToolStatus,
    },
    agent::{
        error::Code,
        session::{
            AcpToolUpdateEvent, Answer, Conversation, DeliveryKind, DeliveryState, Event, Kind,
            TerminalOutput,
        },
    },
    types::DeliveryBlock,
};

use super::{
    Outcome,
    details::{self, ResultView, ToolKind},
};
use artifactize_chat_client::ToolContent;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Block {
    Text {
        text: String,
    },
    Thought {
        text: String,
    },
    Tool {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plugin_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        arguments: String,
        result: Option<ToolResult>,
        tool_kind: ToolKind,
        status: ToolStatus,
        summary: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        locations: Vec<ToolLocation>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        content: Vec<ToolContent>,
    },
    Plan {
        steps: Vec<PlanStep>,
    },
    Question {
        question_id: String,
        fields: Vec<artifactize_chat_client::QuestionField>,
        blocking: bool,
        status: artifactize_chat_client::QuestionStatus,
    },
    Permission {
        permission_id: String,
        title: String,
        tool_kind: ToolKind,
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        options: Vec<PermissionOption>,
        status: PermissionStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected_option_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        content: Vec<ToolContent>,
    },
    Notice {
        text: String,
    },
    Content {
        content: artifactize_chat_client::ContentBlock,
    },
    Task {
        task: artifactize_chat_client::Task,
    },
    Links {
        links: Vec<artifactize_chat_client::Link>,
    },
    Handoff {
        from: String,
        to: String,
        summary: String,
    },
}

/// A completed or failed tool result; a pending/running call has no result yet.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResult {
    pub output: String,
    pub failed: Option<bool>,
    pub exit_code: Option<i32>,
    pub omitted_lines: usize,
    pub output_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TurnState {
    Running,
    /// Derived live from `session.running && has_pending_permission`; never persisted in `Activity`.
    WaitingPermission,
    Completed,
    Stopped,
    Interrupted,
    Failed {
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Turn {
    pub user: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<artifactize_chat_client::ContentBlock>,
    pub blocks: Vec<Block>,
    pub state: TurnState,
}

struct Fold {
    turn: Turn,
    delivered: BTreeSet<usize>,
    delivery_blocks: BTreeMap<(usize, usize, DeliveryKind, DeliveryBlock), usize>,
    calls: HashMap<String, usize>,
    permissions: HashMap<String, usize>,
    questions: HashMap<String, usize>,
    plan_block: Option<usize>,
}

impl Fold {
    fn new(user: String, attachments: Vec<artifactize_chat_client::ContentBlock>) -> Self {
        Self {
            turn: Turn {
                user,
                attachments,
                blocks: Vec::new(),
                state: TurnState::Interrupted,
            },
            delivered: BTreeSet::new(),
            delivery_blocks: BTreeMap::new(),
            calls: HashMap::new(),
            permissions: HashMap::new(),
            questions: HashMap::new(),
            plan_block: None,
        }
    }

    fn event(&mut self, event: &Event) {
        let blocks = &mut self.turn.blocks;
        match &event.kind {
            Kind::Delivery(delivery) if !delivery.block.is_attempt() => {
                let key = (
                    delivery.turn,
                    delivery.attempt,
                    delivery.kind,
                    delivery.block.clone(),
                );
                let index = *self.delivery_blocks.entry(key).or_insert_with(|| {
                    let index = blocks.len();
                    match delivery.kind {
                        DeliveryKind::Text => blocks.push(Block::Text {
                            text: String::new(),
                        }),
                        DeliveryKind::Summary => blocks.push(Block::Thought {
                            text: String::new(),
                        }),
                    }
                    index
                });
                match &mut blocks[index] {
                    Block::Text { text } | Block::Thought { text } => {
                        if delivery.state == DeliveryState::Delta {
                            text.push_str(&delivery.text);
                        } else {
                            text.clone_from(&delivery.text);
                        }
                    }
                    _ => unreachable!("recorded delivery block"),
                }
                if delivery.kind == DeliveryKind::Text {
                    self.delivered.insert(delivery.turn);
                }
            }
            Kind::AcpToolCall(call) => {
                let index = blocks.len();
                self.calls.insert(call.call_id.clone(), index);
                let mut content = call.content.clone();
                call.legacy.apply(&mut content);
                blocks.push(Block::Tool {
                    call_id: Some(call.call_id.clone()),
                    name: call.name.clone(),
                    plugin_name: call.plugin_name.clone(),
                    tool_name: call.tool_name.clone(),
                    title: (!call.title.is_empty()).then(|| call.title.clone()),
                    arguments: call.arguments.clone(),
                    result: call.exit_code.map(|code| ToolResult {
                        output: String::new(),
                        failed: Some(call.status == ToolStatus::Failed),
                        exit_code: Some(code),
                        omitted_lines: 0,
                        output_truncated: false,
                    }),
                    tool_kind: call.tool_kind,
                    status: call.status,
                    summary: call.summary.clone(),
                    locations: call.locations.clone(),
                    content,
                });
            }
            Kind::AcpToolUpdate(update) => {
                // An agent may report on a call it never announced: it shows all the same.
                let index = *self.calls.entry(update.call_id.clone()).or_insert_with(|| {
                    blocks.push(unannounced(update));
                    blocks.len() - 1
                });
                let Some(Block::Tool {
                    title,
                    tool_name,
                    arguments,
                    tool_kind,
                    status,
                    summary,
                    locations,
                    content,
                    result,
                    ..
                }) = blocks.get_mut(index)
                else {
                    return;
                };
                if let Some(new_title) = &update.title {
                    *title = Some(new_title.clone());
                }
                if let Some(name) = &update.tool_name {
                    *tool_name = Some(name.clone());
                }
                if let Some(input) = &update.arguments {
                    arguments.clone_from(input);
                }
                if let Some(kind) = update.tool_kind {
                    *tool_kind = kind;
                }
                if let Some(new_status) = update.status {
                    *status = new_status;
                }
                if let Some(new_summary) = &update.summary {
                    *summary = new_summary.clone();
                }
                if let Some(new_locations) = &update.locations {
                    *locations = new_locations.clone();
                }
                if let Some(replacement) = &update.content {
                    *content = replace_content(std::mem::take(content), replacement);
                }
                update.legacy.apply(content);
                if let Some(output) = &update.terminal_output {
                    append_output(content, output);
                }
                let legacy_output = update.legacy.output.is_some();
                if legacy_output || update.failed.is_some() || update.exit_code.is_some() {
                    let failed = update
                        .failed
                        .or_else(|| Some(*status == ToolStatus::Failed));
                    let previous = result.take();
                    *result = Some(ToolResult {
                        output: String::new(),
                        failed,
                        exit_code: update
                            .exit_code
                            .or(previous.and_then(|previous| previous.exit_code)),
                        omitted_lines: 0,
                        output_truncated: false,
                    });
                }
            }
            Kind::AcpPlan(plan) => {
                if let Some(index) = self.plan_block
                    && let Some(Block::Plan { steps }) = blocks.get_mut(index)
                {
                    *steps = plan.steps.clone();
                } else {
                    let index = blocks.len();
                    blocks.push(Block::Plan {
                        steps: plan.steps.clone(),
                    });
                    self.plan_block = Some(index);
                }
            }
            Kind::AcpQuestion { question_id, fields, blocking } => {
                self.questions.insert(question_id.clone(), blocks.len());
                blocks.push(Block::Question {
                    question_id: question_id.clone(), fields: fields.clone(), blocking: *blocking,
                    status: artifactize_chat_client::QuestionStatus::Pending,
                });
            }
            Kind::AcpQuestionSettled { question_id, status } => {
                if let Some(&index) = self.questions.get(question_id)
                    && let Some(Block::Question { status: current, .. }) = blocks.get_mut(index)
                {
                    *current = *status;
                }
            }
            Kind::AcpPermission(perm) => {
                if let Some(&index) = self.permissions.get(&perm.permission_id)
                    && let Some(Block::Permission {
                        status,
                        selected_option_id,
                        ..
                    }) = blocks.get_mut(index)
                {
                    *status = perm.status;
                    if perm.selected_option_id.is_some() {
                        *selected_option_id = perm.selected_option_id.clone();
                    }
                } else {
                    // The request shows what it sent of its tool call, else what the call shows.
                    let content = if perm.content.is_empty() {
                        perm.call_id
                            .as_ref()
                            .and_then(|id| self.calls.get(id))
                            .and_then(|index| match blocks.get(*index) {
                                Some(Block::Tool { content, .. }) => Some(content.clone()),
                                _ => None,
                            })
                            .unwrap_or_default()
                    } else {
                        perm.content.clone()
                    };
                    let index = blocks.len();
                    self.permissions.insert(perm.permission_id.clone(), index);
                    blocks.push(Block::Permission {
                        permission_id: perm.permission_id.clone(),
                        title: perm.title.clone(),
                        tool_kind: perm.tool_kind,
                        summary: perm.summary.clone(),
                        detail: perm.detail.clone(),
                        options: perm.options.clone(),
                        status: perm.status,
                        selected_option_id: perm.selected_option_id.clone(),
                        call_id: perm.call_id.clone(),
                        content,
                    });
                }
            }
            Kind::Notice { text } => {
                blocks.push(Block::Notice { text: text.clone() });
            }
            Kind::AcpContent { content } => {
                blocks.push(Block::Content {
                    content: content.clone(),
                });
            }
            Kind::Handoff(handoff) => {
                blocks.push(Block::Handoff {
                    from: handoff.from.clone(),
                    to: handoff.to.clone(),
                    summary: handoff.summary.clone(),
                });
            }
            Kind::Message(message) | Kind::ToolOutcome(message) => match message.message() {
                Message::Assistant { content, .. } => {
                    for (part_index, part) in content.iter().enumerate() {
                        match part {
                            AssistantContent::Text(text)
                                if !self.delivered.contains(&message.turn) =>
                            {
                                blocks.push(Block::Text {
                                    text: text.text.clone(),
                                });
                            }
                            AssistantContent::ToolCall(call) => {
                                let index = blocks.len();
                                let wire_id = call.id.wire().into_owned();
                                self.calls.insert(wire_id.clone(), index);
                                let name = call.function.name.as_str();
                                let tool_kind = ToolKind::for_name(name);
                                let summary = if tool_kind == ToolKind::Read {
                                    let (path, pattern) = message.builtin_target_parts(part_index);
                                    details::read_summary(name, path, pattern)
                                } else {
                                    details::summary(name, &call.function.arguments)
                                };
                                let (plugin_name, tool_name) = message.tool_identity(part_index, name);
                                blocks.push(Block::Tool {
                                    call_id: Some(wire_id),
                                    name: name.to_owned(),
                                    plugin_name,
                                    tool_name,
                                    title: None,
                                    arguments: details::display_arguments(
                                        name,
                                        &call.function.arguments,
                                    ),
                                    result: None,
                                    tool_kind,
                                    status: ToolStatus::Running,
                                    summary,
                                    locations: Vec::new(),
                                    content: Vec::new(),
                                });
                            }
                            _ => {}
                        }
                    }
                }
                Message::User { content } => {
                    for (index, result) in content
                        .iter()
                        .filter_map(|part| match part {
                            UserContent::ToolResult(result) => Some(result),
                            _ => None,
                        })
                        .enumerate()
                    {
                        let Some(Block::Tool {
                            result: saved,
                            tool_kind,
                            status,
                            summary,
                            ..
                        }) = self
                            .calls
                            .get(result.call.wire().as_ref())
                            .and_then(|index| blocks.get_mut(*index))
                        else {
                            continue;
                        };
                        let failed = message.is_error.get(index).copied();
                        *status = if failed == Some(true) {
                            ToolStatus::Failed
                        } else {
                            ToolStatus::Completed
                        };
                        if let Some(saved) = saved {
                            saved.failed = failed;
                            continue;
                        }
                        let view = ResultView::new(*tool_kind, result.content.iter());
                        if let Some(code) = view.exit_code {
                            summary.push_str(&format!(" (exit {code})"));
                        }
                        *saved = Some(ToolResult {
                            output: view.output,
                            failed,
                            exit_code: view.exit_code,
                            omitted_lines: view.omitted_lines,
                            output_truncated: view.truncated,
                        });
                    }
                }
                Message::System { .. } => {}
            },
            Kind::Task(task) => {
                if let Some(Block::Task { task: previous }) = blocks.iter_mut().find(|block| matches!(block, Block::Task { task: previous } if previous.id == task.id)) {
                    *previous = task.clone();
                } else {
                    blocks.push(Block::Task { task: task.clone() });
                }
            }
            Kind::Links { links } => {
                // An agent and the plugin relay it called through can both report one link.
                let new: Vec<_> = {
                    let shown: BTreeSet<&str> = blocks
                        .iter()
                        .flat_map(|block| match block {
                            Block::Links { links } => links.as_slice(),
                            Block::Task { task } => task.links.as_slice(),
                            _ => &[],
                        })
                        .map(|link| link.uri.as_str())
                        .collect();
                    links
                        .iter()
                        .filter(|link| !shown.contains(link.uri.as_str()))
                        .cloned()
                        .collect()
                };
                if !new.is_empty() {
                    blocks.push(Block::Links { links: new });
                }
            }
            Kind::Answer(answer) => {
                self.turn.state = match outcome(answer) {
                    Outcome::Completed => {
                        let Answer::Completed(text) = answer else {
                            unreachable!("completed answer")
                        };
                        if !text.is_empty()
                            && !blocks
                                .iter()
                                .any(|block| matches!(block, Block::Text { .. }))
                        {
                            blocks.push(Block::Text { text: text.clone() });
                        }
                        TurnState::Completed
                    }
                    Outcome::Stopped => TurnState::Stopped,
                    Outcome::Failed => {
                        let Answer::Failed { message, .. } = answer else {
                            unreachable!("failed answer")
                        };
                        TurnState::Failed {
                            message: message
                                .clone()
                                .unwrap_or_else(|| "The Chat turn failed.".into()),
                        }
                    }
                    Outcome::Interrupted => TurnState::Interrupted,
                    Outcome::Running => unreachable!("an answer ends the turn"),
                };
            }
            _ => {}
        }
    }
}

pub(super) fn turns(
    conversation: Option<&Conversation>,
    running: bool,
    live_permissions: &[PermissionRecord],
) -> Vec<Turn> {
    let mut turns = BTreeMap::new();
    for event in conversation
        .iter()
        .flat_map(|conversation| conversation.events())
    {
        let Some(send) = event.send else { continue };
        if let Kind::Send(start) = &event.kind {
            turns.insert(
                send,
                Fold::new(
                    start.text.clone().unwrap_or_default(),
                    start.attachments.clone(),
                ),
            );
        } else if let Some(fold) = turns.get_mut(&send) {
            fold.event(event);
        }
    }

    // Reconcile live SQLite permission rows into the newest turn so remote windows always see
    // authoritative CAS status even before the next JSONL event flushes.
    if let Some((_, last_fold)) = turns.iter_mut().next_back() {
        for perm in live_permissions {
            if let Some(&idx) = last_fold.permissions.get(&perm.permission_id)
                && let Some(Block::Permission {
                    status,
                    selected_option_id,
                    ..
                }) = last_fold.turn.blocks.get_mut(idx)
            {
                *status = perm.status;
                if perm.selected_option_id.is_some() {
                    *selected_option_id = perm.selected_option_id.clone();
                }
            } else if matches!(
                perm.status,
                PermissionStatus::Pending
                    | PermissionStatus::Selected
                    | PermissionStatus::Delivering
            ) {
                let idx = last_fold.turn.blocks.len();
                last_fold
                    .permissions
                    .insert(perm.permission_id.clone(), idx);
                last_fold.turn.blocks.push(Block::Permission {
                    permission_id: perm.permission_id.clone(),
                    title: perm.title.clone(),
                    tool_kind: perm.tool_kind,
                    summary: perm.summary.clone(),
                    detail: perm.detail.clone(),
                    options: perm.options.clone(),
                    status: perm.status,
                    selected_option_id: perm.selected_option_id.clone(),
                    call_id: None,
                    content: Vec::new(),
                });
            }
        }
    }

    let has_pending_permission = live_permissions
        .iter()
        .any(|perm| perm.status == PermissionStatus::Pending);
    if running
        && let Some(mut last) = turns.last_entry()
        && matches!(last.get().turn.state, TurnState::Interrupted)
    {
        let has_pending_question = last.get().turn.blocks.iter().any(|block| {
            matches!(
                block,
                Block::Question {
                    status: artifactize_chat_client::QuestionStatus::Pending,
                    blocking: true,
                    ..
                }
            )
        });
        last.get_mut().turn.state = if has_pending_permission || has_pending_question {
            TurnState::WaitingPermission
        } else {
            TurnState::Running
        };
    }

    // Mark any unfinished tools and open permissions on settled turns as Cancelled rather than
    // active.
    for fold in turns.values_mut() {
        if !matches!(
            fold.turn.state,
            TurnState::Running | TurnState::WaitingPermission
        ) {
            for block in &mut fold.turn.blocks {
                match block {
                    Block::Tool { status, .. }
                        if matches!(status, ToolStatus::Pending | ToolStatus::Running) =>
                    {
                        *status = ToolStatus::Cancelled;
                    }
                    Block::Question { status, .. }
                        if *status == artifactize_chat_client::QuestionStatus::Pending =>
                    {
                        *status = artifactize_chat_client::QuestionStatus::Cancelled;
                    }
                    Block::Permission { status, .. }
                        if matches!(
                            status,
                            PermissionStatus::Pending
                                | PermissionStatus::Selected
                                | PermissionStatus::Delivering
                        ) =>
                    {
                        *status = PermissionStatus::Cancelled;
                    }
                    _ => {}
                }
            }
        }
    }

    turns.into_values().map(|fold| fold.turn).collect()
}

/// A tool an update names before the agent announced it.
fn unannounced(update: &AcpToolUpdateEvent) -> Block {
    let title = update
        .title
        .clone()
        .filter(|title| !title.trim().is_empty());
    Block::Tool {
        call_id: Some(update.call_id.clone()),
        name: title.clone().unwrap_or_default(),
        plugin_name: None,
        tool_name: None,
        summary: update
            .summary
            .clone()
            .or_else(|| title.clone())
            .unwrap_or_else(|| "Tool call".into()),
        title,
        arguments: String::new(),
        result: None,
        tool_kind: ToolKind::Other,
        status: ToolStatus::Running,
        locations: Vec::new(),
        content: Vec::new(),
    }
}

/// The agent's new content in place of the old, keeping the output a terminal it still names
/// has written so far.
fn replace_content(previous: Vec<ToolContent>, replacement: &[ToolContent]) -> Vec<ToolContent> {
    let mut written: HashMap<String, (String, bool)> = previous
        .into_iter()
        .filter_map(|item| match item {
            ToolContent::Terminal {
                terminal_id,
                output,
                truncated,
            } => Some((terminal_id, (output, truncated))),
            _ => None,
        })
        .collect();
    replacement
        .iter()
        .cloned()
        .map(|item| match item {
            ToolContent::Terminal { terminal_id, .. } => {
                let (output, truncated) = written.remove(&terminal_id).unwrap_or_default();
                ToolContent::Terminal {
                    terminal_id,
                    output,
                    truncated,
                }
            }
            item => item,
        })
        .collect()
}

/// The next part of a command's output, at the end of its terminal; only the newest output a
/// tool keeps is shown.
fn append_output(content: &mut Vec<ToolContent>, part: &TerminalOutput) {
    let at = content
        .iter()
        .position(|item| matches!(item, ToolContent::Terminal { terminal_id, .. } if *terminal_id == part.terminal_id))
        .unwrap_or_else(|| {
            content.push(ToolContent::Terminal {
                terminal_id: part.terminal_id.clone(),
                output: String::new(),
                truncated: false,
            });
            content.len() - 1
        });
    let ToolContent::Terminal {
        output, truncated, ..
    } = &mut content[at]
    else {
        unreachable!("terminal item")
    };
    output.push_str(&part.text);
    *truncated |= part.truncated;
    let limit = artifactize_acp::transport::TOOL_OUTPUT_BYTES;
    if output.len() > limit {
        let mut start = output.len() - limit;
        while !output.is_char_boundary(start) {
            start += 1;
        }
        output.drain(..start);
        *truncated = true;
    }
}

pub(super) fn outcome(answer: &Answer) -> Outcome {
    match answer {
        Answer::Completed(_) => Outcome::Completed,
        Answer::Failed {
            code: Some(Code::Cancelled),
            ..
        } => Outcome::Stopped,
        Answer::Failed { .. } => Outcome::Failed,
        Answer::Empty => Outcome::Interrupted,
    }
}

pub(super) fn last_outcome(conversation: &Conversation) -> Option<Outcome> {
    conversation
        .events()
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            Kind::Answer(answer) => Some(outcome(answer)),
            Kind::Send(_) => Some(Outcome::Interrupted),
            _ => None,
        })
}
