//! Cursor-based replay preserves recorder order even when a client is slow to read.
use super::{Daemon, cast, view};
use crate::{
    agent::session::{self, Answer, DeliveryKind, Kind},
    types::SessionId,
};
use artifactize_chat_client::{self as client, Block, Follow, Item, Reply, wire};
use rig_core::message::{AssistantContent, Message, ToolResultContent, UserContent};
use std::io;
use tokio::io::AsyncWrite;

pub(super) async fn follow(
    daemon: &Daemon,
    output: &mut (impl AsyncWrite + Unpin),
    id: &SessionId,
    revision: u16,
) -> io::Result<()> {
    let changed = daemon.chat.changed.notified();
    tokio::pin!(changed);
    changed.as_mut().enable();
    let (saved, mut cursor) = match daemon.chat.open_snapshot(id).await {
        Ok(saved) => saved,
        Err(error) => return daemon.write(output, Reply::Failed(error)).await,
    };
    let replay = for_revision(view(saved).map_err(io::Error::other)?, revision);
    if replay_requires_update(&replay, revision) {
        return daemon.write(output, update_client()).await;
    }
    let mut previous = state_key(&replay.session, &replay.live_config_options, &replay.agent)?;
    write_replay(daemon, output, replay, cursor).await?;
    let owner = daemon.chat.owner();
    loop {
        (&mut changed).await;
        changed.set(daemon.chat.changed.notified());
        changed.as_mut().enable();
        let saved = match daemon.chat.open_snapshot(id).await {
            Ok((saved, _)) => saved,
            Err(error) if error.starts_with("No Chat session") => {
                return daemon
                    .write(output, Reply::Follow(Box::new(Follow::Removed)))
                    .await;
            }
            Err(error) => return daemon.write(output, Reply::Failed(error)).await,
        };
        let changes = session::after(owner, id, cursor).map_err(io::Error::other)?;
        for (offset, event) in changes {
            let turn = event.send.unwrap_or(0);
            for item in items(event.kind).map_err(io::Error::other)? {
                let item = item_for_revision(item, revision);
                if item_requires_update(&item, revision) {
                    return daemon.write(output, update_client()).await;
                }
                daemon
                    .write(
                        output,
                        Reply::Follow(Box::new(Follow::Change {
                            sequence: offset,
                            turn,
                            item,
                        })),
                    )
                    .await?;
            }
            cursor = offset;
        }
        let agent: client::AgentState =
            cast(&saved.session.agent_state).map_err(io::Error::other)?;
        let session = super::session(saved.session).map_err(io::Error::other)?;
        let live_config_options: Vec<client::ConfigOption> =
            cast(saved.live_config_options).map_err(io::Error::other)?;
        let next = state_key(&session, &live_config_options, &agent)?;
        if next != previous {
            previous = next;
            daemon
                .write(
                    output,
                    Reply::Follow(Box::new(Follow::State {
                        session: Box::new(session),
                        live_config_options,
                        agent,
                    })),
                )
                .await?;
        }
    }
}

pub(super) async fn write_pages(
    daemon: &Daemon,
    output: &mut (impl AsyncWrite + Unpin),
    replay: client::View,
    cursor: u64,
    revision: u16,
) -> io::Result<()> {
    let replay = for_revision(replay, revision);
    if replay_requires_update(&replay, revision) {
        return daemon.write(output, update_client()).await;
    }
    write_replay(daemon, output, replay, cursor).await
}

/// What a client at `revision` reads of a conversation: a kind it cannot decode reads as the
/// kind it would have read before (CD-VERSIONS).
fn for_revision(mut replay: client::View, revision: u16) -> client::View {
    for turn in &mut replay.turns {
        turn.blocks = std::mem::take(&mut turn.blocks)
            .into_iter()
            .map(|block| block_for_revision(block, revision))
            .collect();
    }
    replay
}

fn item_for_revision(item: Item, revision: u16) -> Item {
    match item {
        Item::Block { block } => Item::Block {
            block: Box::new(block_for_revision(*block, revision)),
        },
        item => item,
    }
}

/// Before [`wire::SWITCH_MODE_REVISION`] a client knew no `switchMode` kind: such a tool call or
/// permission reads as `other`, as it did, and is answered the same way.
fn block_for_revision(mut block: Block, revision: u16) -> Block {
    if revision < wire::SWITCH_MODE_REVISION
        && let Block::Tool { tool_kind, .. } | Block::Permission { tool_kind, .. } = &mut block
        && *tool_kind == client::ToolKind::SwitchMode
    {
        *tool_kind = client::ToolKind::Other;
    }
    block
}

/// Give an older client an update message rather than omitting history or sending an
/// unknown item it cannot decode.
fn update_client() -> Reply {
    Reply::Failed("Update the Chat client to read this conversation.".into())
}

fn replay_requires_update(replay: &client::View, revision: u16) -> bool {
    revision < wire::ATTACHMENTS_REVISION
        && replay.turns.iter().any(|turn| {
            !turn.attachments.is_empty()
                || turn
                    .blocks
                    .iter()
                    .any(|block| block_requires_update(block, revision))
        })
}

fn item_requires_update(item: &Item, revision: u16) -> bool {
    match item {
        Item::User { attachments, .. } => {
            revision < wire::ATTACHMENTS_REVISION && !attachments.is_empty()
        }
        Item::Block { block } => block_requires_update(block, revision),
        Item::QuestionSettled { .. } => revision < wire::QUESTIONS_REVISION,
        _ => false,
    }
}

fn block_requires_update(block: &Block, revision: u16) -> bool {
    match block {
        Block::Question { .. } => revision < wire::QUESTIONS_REVISION,
        Block::Content { .. } => revision < wire::ATTACHMENTS_REVISION,
        _ => false,
    }
}

async fn write_replay(
    daemon: &Daemon,
    output: &mut (impl AsyncWrite + Unpin),
    replay: client::View,
    cursor: u64,
) -> io::Result<()> {
    daemon
        .write(
            output,
            Reply::ReplayStart {
                session: Box::new(replay.session),
                live_config_options: replay.live_config_options,
                agent: replay.agent,
                handoff_from: replay.handoff_from,
                cursor,
            },
        )
        .await?;
    for turn in replay.turns {
        daemon
            .write(output, Reply::ReplayTurn(Box::new(turn)))
            .await?;
    }
    daemon.write(output, Reply::ReplayEnd).await
}

fn state_key(
    session: &client::Session,
    options: &[client::ConfigOption],
    agent: &client::AgentState,
) -> io::Result<Vec<u8>> {
    serde_json::to_vec(&(session, options, agent)).map_err(io::Error::other)
}

fn items(kind: Kind) -> Result<Vec<Item>, String> {
    use client::{ToolStatus, TurnState};
    let block = |block| Item::Block {
        block: Box::new(block),
    };
    Ok(match kind {
        Kind::Send(send) => vec![Item::User {
            text: send.text.unwrap_or_default(),
            attachments: send.attachments,
        }],
        Kind::Answer(answer) => vec![Item::TurnEnded {
            state: match answer {
                Answer::Completed(_) => TurnState::Completed,
                Answer::Failed {
                    code: Some(artifactize_provider::llm::Code::Cancelled),
                    ..
                } => TurnState::Stopped,
                Answer::Failed { message, .. } => TurnState::Failed {
                    message: message.unwrap_or_default(),
                },
                Answer::Empty => TurnState::Interrupted,
            },
        }],
        Kind::Delivery(delivery) => vec![Item::TextDelta {
            text: delivery.text,
            thought: delivery.kind == DeliveryKind::Summary,
        }],
        Kind::AcpPlan(plan) => vec![block(Block::Plan {
            steps: cast(plan.steps)?,
        })],
        Kind::AcpQuestion {
            question_id,
            fields,
            blocking,
        } => vec![block(Block::Question {
            question_id,
            fields,
            blocking,
            status: client::QuestionStatus::Pending,
        })],
        Kind::AcpQuestionSettled {
            question_id,
            status,
        } => vec![Item::QuestionSettled {
            question_id,
            status,
        }],
        Kind::AcpPermission(permission) => vec![block(Block::Permission {
            permission_id: permission.permission_id,
            title: permission.title,
            tool_kind: cast(permission.tool_kind)?,
            summary: permission.summary,
            detail: permission.detail,
            options: cast(permission.options)?,
            status: cast(permission.status)?,
            selected_option_id: permission.selected_option_id,
            call_id: permission.call_id,
            content: permission.content,
        })],
        Kind::AcpToolCall(call) => {
            let status: ToolStatus = cast(call.status)?;
            let mut content = call.content;
            call.legacy.apply(&mut content);
            vec![block(Block::Tool {
                call_id: Some(call.call_id),
                name: call.name,
                plugin_name: call.plugin_name,
                tool_name: call.tool_name,
                title: (!call.title.is_empty()).then_some(call.title),
                arguments: call.arguments,
                tool_kind: cast(call.tool_kind)?,
                status,
                summary: call.summary,
                locations: cast(call.locations)?,
                content,
                result: call.exit_code.map(|code| client::ToolResult {
                    output: String::new(),
                    failed: Some(status == ToolStatus::Failed),
                    exit_code: Some(code),
                    omitted_lines: 0,
                    output_truncated: false,
                }),
            })]
        }
        Kind::AcpToolUpdate(call) => {
            // This event's change only: replaced content, or the next part of a terminal's output.
            let mut content = call.content.unwrap_or_default();
            call.legacy.apply(&mut content);
            content.extend(
                call.terminal_output
                    .map(|part| client::ToolContent::Terminal {
                        terminal_id: part.terminal_id,
                        output: part.text,
                        truncated: part.truncated,
                    }),
            );
            vec![block(Block::Tool {
                call_id: Some(call.call_id),
                name: String::new(),
                plugin_name: None,
                tool_name: call.tool_name,
                title: call.title,
                arguments: call.arguments.unwrap_or_default(),
                tool_kind: cast::<_, Option<client::ToolKind>>(call.tool_kind)?
                    .unwrap_or(client::ToolKind::Other),
                status: cast::<_, Option<ToolStatus>>(call.status)?.unwrap_or(ToolStatus::Running),
                summary: call.summary.unwrap_or_default(),
                locations: cast(call.locations.unwrap_or_default())?,
                content,
                result: (call.failed.is_some() || call.exit_code.is_some()).then(|| {
                    client::ToolResult {
                        output: String::new(),
                        failed: call.failed,
                        exit_code: call.exit_code,
                        omitted_lines: 0,
                        output_truncated: false,
                    }
                }),
            })]
        }
        Kind::Handoff(data) => vec![block(Block::Handoff {
            from: data.from,
            to: data.to,
            summary: data.summary,
        })],
        Kind::Notice { text } => vec![block(Block::Notice { text })],
        Kind::AcpContent { content } => vec![block(Block::Content { content })],
        Kind::Links { links } => vec![block(Block::Links { links })],
        Kind::Task(task) => vec![block(Block::Task { task })],
        Kind::Message(message) | Kind::ToolOutcome(message) => match message.message() {
            Message::Assistant { content, .. } => content
                .iter()
                .enumerate()
                .filter_map(|(index, item)| match item {
                    AssistantContent::ToolCall(call) => {
                        let (plugin_name, tool_name) =
                            message.tool_identity(index, &call.function.name);
                        Some(block(Block::Tool {
                            call_id: Some(call.id.to_string()),
                            name: call.function.name.to_string(),
                            plugin_name,
                            tool_name,
                            title: None,
                            arguments: String::new(),
                            result: None,
                            tool_kind: client::ToolKind::Other,
                            status: ToolStatus::Running,
                            summary: call.function.name.to_string(),
                            locations: Vec::new(),
                            content: Vec::new(),
                        }))
                    }
                    _ => None,
                })
                .collect(),
            Message::User { content } => content
                .iter()
                .filter_map(|part| match part {
                    UserContent::ToolResult(result) => Some(result),
                    _ => None,
                })
                .enumerate()
                .map(|(index, result)| {
                    let output = result
                        .content
                        .iter()
                        .filter_map(|content| match content {
                            ToolResultContent::Text(text) => Some(text.text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    let (output, output_truncated) = artifactize_acp::transport::bound_text(
                        &output,
                        artifactize_acp::transport::TOOL_OUTPUT_BYTES,
                    );
                    let failed = message.is_error.get(index).copied();
                    block(Block::Tool {
                        call_id: Some(result.call.wire().to_string()),
                        name: String::new(),
                        plugin_name: None,
                        tool_name: None,
                        title: None,
                        arguments: String::new(),
                        result: Some(client::ToolResult {
                            output,
                            failed,
                            exit_code: None,
                            omitted_lines: 0,
                            output_truncated,
                        }),
                        tool_kind: client::ToolKind::Other,
                        status: if failed == Some(true) {
                            ToolStatus::Failed
                        } else {
                            ToolStatus::Completed
                        },
                        summary: String::new(),
                        locations: Vec::new(),
                        content: Vec::new(),
                    })
                })
                .collect(),
            _ => Vec::new(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use client::{PermissionStatus, ToolKind};

    fn permission(tool_kind: ToolKind) -> Block {
        Block::Permission {
            permission_id: "leave-plan".into(),
            title: "Leave plan mode".into(),
            tool_kind,
            summary: "Leave plan mode".into(),
            detail: None,
            options: Vec::new(),
            status: PermissionStatus::Pending,
            selected_option_id: None,
            call_id: Some("leave-plan".into()),
            content: Vec::new(),
        }
    }

    fn kind(block: &Block) -> ToolKind {
        match block {
            Block::Permission { tool_kind, .. } | Block::Tool { tool_kind, .. } => *tool_kind,
            _ => panic!("not a tool or permission"),
        }
    }

    /// CD-VERSIONS: a client from before `switchMode` reads it as `other`; a current one keeps it.
    #[test]
    fn switch_mode_reads_as_other_before_its_revision() {
        let older = wire::SWITCH_MODE_REVISION - 1;
        let current = wire::SWITCH_MODE_REVISION;
        assert_eq!(
            kind(&block_for_revision(permission(ToolKind::SwitchMode), older)),
            ToolKind::Other
        );
        assert_eq!(
            kind(&block_for_revision(
                permission(ToolKind::SwitchMode),
                current
            )),
            ToolKind::SwitchMode
        );
        assert_eq!(
            kind(&block_for_revision(permission(ToolKind::Edit), older)),
            ToolKind::Edit
        );
        let Item::Block { block } = item_for_revision(
            Item::Block {
                block: Box::new(permission(ToolKind::SwitchMode)),
            },
            older,
        ) else {
            panic!("the item stays a block");
        };
        assert_eq!(kind(&block), ToolKind::Other);
    }
}
