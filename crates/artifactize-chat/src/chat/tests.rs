use super::*;

fn acp(agent: &str) -> ChatTarget {
    ChatTarget::Acp {
        agent: agent.parse().unwrap(),
        config: Vec::new(),
    }
}

#[test]
fn a_saved_target_runs_on_the_agent_catalogs_names() {
    // Retired ACP preset IDs name their agent now.
    assert_eq!(acp("claude-acp").current(), acp("claude"));
    assert_eq!(acp("codex-acp").current(), acp("codex"));
    assert_eq!(acp("my-agent").current(), acp("my-agent"));
    // Codex runs Chat as an agent over ACP, never directly.
    let codex = ChatTarget::Direct {
        backend: DirectBackend::Builtin {
            provider: HttpProvider::Codex,
        },
        model: "gpt-6-luna".parse().unwrap(),
        effort: None,
    };
    assert_eq!(codex.current(), acp("codex"));
    let openai = ChatTarget::Direct {
        backend: DirectBackend::Builtin {
            provider: HttpProvider::Openai,
        },
        model: "gpt-6".parse().unwrap(),
        effort: Some("high".into()),
    };
    assert_eq!(openai.clone().current(), openai);
}

#[tokio::test]
async fn removing_chat_joins_preparation_before_deleting_the_session() {
    let root = tempfile::tempdir().unwrap();
    let owner = StateOwner::take(&root.path().join("chat"), None).unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let chat = Chat::at(owner);
    let session = chat
        .create_for_branch(&workspace, None, None)
        .await
        .unwrap();
    let (completion, done) = tokio::sync::watch::channel(());
    let cancel = CancellationToken::new();
    chat.active.state.lock().unwrap().warming.insert(
        session.id.clone(),
        prespawn::Warming {
            done,
            cancel: cancel.clone(),
        },
    );

    let remove = chat.remove(&session.id);
    tokio::pin!(remove);
    assert!(futures_util::poll!(&mut remove).is_pending());
    assert!(
        cancel.is_cancelled(),
        "the pending startup was asked to stop"
    );
    assert!(
        chat.open_snapshot(&session.id).await.is_ok(),
        "the row cannot close before startup has stopped"
    );
    assert!(
        chat.claim(&session.id).is_err(),
        "a turn cannot start while closure owns the session"
    );
    {
        // Let the fixture's preparation finish its cleanup and notify its joiners.
        chat.active
            .state
            .lock()
            .unwrap()
            .warming
            .remove(&session.id);
        drop(completion);
    }
    assert!(remove.await.unwrap());
    assert!(chat.open_snapshot(&session.id).await.is_err());
    chat.close().await.unwrap();
}

/// An ACP agent's own tool call returns the links its tool gave, once each, whether the turn
/// runs live or its history is replayed from the agent; a link the plugin relay also reported
/// shows once.
#[test]
fn an_acp_tool_calls_links_show_once_in_its_turn() {
    use artifactize_acp::{ToolLink, ToolStatus, transport::SessionEvent};
    use artifactize_chat_client::Link;
    let root = tempfile::tempdir().unwrap();
    let owner =
        artifactize_chat_client::platform::Owner::take(&root.path().join("chat"), None).unwrap();
    let id: SessionId = "chat-00000000-0000-4000-8000-000000000577".parse().unwrap();
    let run = ToolLink {
        uri: "artifactize:run/run-acp".into(),
        label: Some("Run run-acp".into()),
    };
    let update = |links: Vec<ToolLink>| SessionEvent::ToolCallUpdate {
        call_id: "verify".into(),
        title: None,
        name: None,
        tool_kind: None,
        status: Some(ToolStatus::Completed),
        summary: None,
        locations: None,
        input: None,
        content: Some(vec![artifactize_acp::ToolContent::Content {
            content: artifactize_acp::ContentBlock::Text {
                text: "{\"run\":\"run-acp\"}".into(),
                truncated: false,
            },
        }]),
        links,
        exit: None,
    };
    let history = vec![
        SessionEvent::UserMessageChunk {
            text: "Verify the docs".into(),
        },
        SessionEvent::ToolCall {
            call_id: "verify".into(),
            title: "verify (artifactize)".into(),
            name: None,
            tool_kind: artifactize_acp::ToolKind::Other,
            status: ToolStatus::Running,
            summary: "verify (artifactize)".into(),
            locations: Vec::new(),
            input: None,
            content: Vec::new(),
            links: Vec::new(),
            exit: None,
        },
        update(vec![run.clone()]),
        update(vec![run.clone()]),
        SessionEvent::AgentMessageChunk {
            text: "Verify started.".into(),
        },
    ];
    let sends =
        crate::acp::engine::record_replay(&owner, &id, "Fixture agent", history, false).unwrap();
    assert_eq!(sends, 1);
    let mut relay = Recorder::chat(&owner, &id, 1).unwrap();
    let other = Link {
        uri: "file:///notes.md".into(),
        label: None,
    };
    relay.event(Kind::Links {
        links: vec![
            Link {
                uri: run.uri.clone(),
                label: None,
            },
            other.clone(),
        ],
    });
    let conversation = Conversation::load(&owner, &id).unwrap();
    let turns = transcript::turns(conversation.as_ref(), false, &[]);
    let links: Vec<_> = turns[0]
        .blocks
        .iter()
        .filter_map(|block| match block {
            transcript::Block::Links { links } => Some(links.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        links,
        [
            vec![Link {
                uri: run.uri,
                label: run.label,
            }],
            vec![other],
        ]
    );
}

/// What an ACP agent reports about its tool calls shows whole, the same live and when the
/// history is replayed: every diff in order, an update for a call it never announced, a
/// command's output as it is written with its exit code, a result it clears, and a permission
/// request with the tool call it is about. A conversation recorded before still reads.
#[test]
fn an_acp_tool_calls_reports_show_whole_in_its_turn() {
    use crate::agent::session::{AcpPermissionEvent, AcpToolUpdateEvent, LegacyToolContent};
    use artifactize_acp::{
        ContentBlock as Edge, ToolContent as EdgeContent, ToolDiff, ToolExit, ToolStatus,
        transport::SessionEvent,
    };
    use artifactize_chat_client::{ContentBlock, ToolContent};
    let root = tempfile::tempdir().unwrap();
    let owner =
        artifactize_chat_client::platform::Owner::take(&root.path().join("chat"), None).unwrap();
    let id: SessionId = "chat-00000000-0000-4000-8000-000000000585".parse().unwrap();
    let text = |text: &str| EdgeContent::Content {
        content: Edge::Text {
            text: text.into(),
            truncated: false,
        },
    };
    let diff = |path: &str, new_text: &str| {
        EdgeContent::Diff(ToolDiff {
            path: path.into(),
            old_text: Some("old".into()),
            new_text: new_text.into(),
            truncated: false,
        })
    };
    let call = |call_id: &str, kind, content| SessionEvent::ToolCall {
        call_id: call_id.into(),
        title: format!("{call_id} title"),
        name: Some(format!("{call_id}-tool")),
        tool_kind: kind,
        status: ToolStatus::Running,
        summary: format!("{call_id} title"),
        locations: Vec::new(),
        input: None,
        content,
        links: Vec::new(),
        exit: None,
    };
    let update = |call_id: &str, status, content, exit| SessionEvent::ToolCallUpdate {
        call_id: call_id.into(),
        title: None,
        name: None,
        tool_kind: None,
        status,
        summary: None,
        locations: None,
        input: None,
        content,
        links: Vec::new(),
        exit,
    };
    let output = |text: &str| SessionEvent::TerminalOutput {
        call_id: "cmd".into(),
        terminal_id: "cmd".into(),
        text: text.into(),
        truncated: false,
    };
    let history = vec![
        SessionEvent::UserMessageChunk {
            text: "Edit, test and clean up".into(),
        },
        call(
            "edit",
            artifactize_acp::ToolKind::Edit,
            vec![text("planning"), diff("a.rs", "a2"), diff("b.rs", "b2")],
        ),
        update(
            "late",
            Some(ToolStatus::Completed),
            Some(vec![text("late result")]),
            None,
        ),
        call(
            "cmd",
            artifactize_acp::ToolKind::Command,
            vec![EdgeContent::Terminal {
                terminal_id: "cmd".into(),
            }],
        ),
        output("line 1\n"),
        output("line 2\n"),
        update(
            "cmd",
            Some(ToolStatus::Failed),
            None,
            Some(ToolExit {
                exit_code: Some(2),
                signal: None,
            }),
        ),
        update("edit", Some(ToolStatus::Completed), Some(Vec::new()), None),
        SessionEvent::AgentMessageChunk {
            text: "Done.".into(),
        },
    ];
    crate::acp::engine::record_replay(&owner, &id, "Fixture agent", history, false).unwrap();
    let mut live = Recorder::chat(&owner, &id, 1).unwrap();
    // A request about the command shows what the command shows; an older record still reads.
    live.event(Kind::AcpPermission(AcpPermissionEvent {
        permission_id: "perm".into(),
        title: "Run cargo test again".into(),
        tool_kind: crate::chat::ToolKind::Command,
        summary: "Run cargo test again".into(),
        detail: None,
        options: Vec::new(),
        status: crate::acp::PermissionStatus::Pending,
        selected_option_id: None,
        call_id: Some("cmd".into()),
        content: Vec::new(),
    }));
    live.event(Kind::AcpToolUpdate(AcpToolUpdateEvent {
        call_id: "late".into(),
        legacy: LegacyToolContent {
            output: Some("recorded text".into()),
            diff: Some(crate::acp::ToolDiff {
                path: "c.rs".into(),
                old_text: None,
                new_text: "c".into(),
                truncated: false,
            }),
            output_truncated: false,
        },
        ..Default::default()
    }));
    let conversation = Conversation::load(&owner, &id).unwrap();
    let turns = transcript::turns(conversation.as_ref(), false, &[]);
    let tools: Vec<_> = turns[0]
        .blocks
        .iter()
        .filter_map(|block| match block {
            transcript::Block::Tool {
                call_id,
                tool_name,
                status,
                content,
                result,
                ..
            } => Some((
                call_id.clone().unwrap(),
                tool_name.clone(),
                *status,
                content.clone(),
                result.as_ref().and_then(|result| result.exit_code),
            )),
            _ => None,
        })
        .collect();
    let plain = |text: &str| ToolContent::Content {
        content: ContentBlock::Text {
            text: text.into(),
            truncated: false,
        },
    };
    let (_, name, status, content, _) = &tools[0];
    assert_eq!(name.as_deref(), Some("edit-tool"), "the agent's tool name");
    assert_eq!(*status, crate::acp::ToolStatus::Completed);
    assert!(content.is_empty(), "an empty content clears the result");
    let (late, _, status, content, _) = &tools[1];
    assert_eq!(late, "late", "a call the agent never announced still shows");
    assert_eq!(*status, crate::acp::ToolStatus::Completed);
    assert_eq!(
        content,
        &[
            plain("recorded text"),
            ToolContent::Diff(artifactize_chat_client::ToolDiff {
                path: "c.rs".into(),
                old_text: None,
                new_text: "c".into(),
                truncated: false,
            })
        ],
        "a record from before ordered content reads as its text and its diff"
    );
    let (_, _, status, content, exit_code) = &tools[2];
    assert_eq!(*status, crate::acp::ToolStatus::Failed);
    assert_eq!(*exit_code, Some(2), "the command's exit code");
    assert_eq!(
        content,
        &[ToolContent::Terminal {
            terminal_id: "cmd".into(),
            output: "line 1\nline 2\n".into(),
            truncated: false
        }],
        "the command's output as it was written"
    );
    let permission = turns[0].blocks.iter().find_map(|block| match block {
        transcript::Block::Permission {
            call_id, content, ..
        } => Some((call_id.clone(), content.clone())),
        _ => None,
    });
    assert_eq!(
        permission,
        Some((Some("cmd".into()), content.clone())),
        "the permission request shows the tool call it is about"
    );

    // Every diff of a call shows, in the agent's order, before it is cleared.
    let id: SessionId = "chat-00000000-0000-4000-8000-000000000586".parse().unwrap();
    crate::acp::engine::record_replay(
        &owner,
        &id,
        "Fixture agent",
        vec![call(
            "edit",
            artifactize_acp::ToolKind::Edit,
            vec![text("planning"), diff("a.rs", "a2"), diff("b.rs", "b2")],
        )],
        false,
    )
    .unwrap();
    let conversation = Conversation::load(&owner, &id).unwrap();
    let turns = transcript::turns(conversation.as_ref(), false, &[]);
    let Some(transcript::Block::Tool { content, .. }) = turns[0].blocks.first() else {
        panic!("expected the edit");
    };
    let paths: Vec<_> = content
        .iter()
        .map(|item| match item {
            ToolContent::Content { .. } => "text",
            ToolContent::Diff(diff) => diff.path.as_str(),
            ToolContent::Terminal { .. } => "terminal",
        })
        .collect();
    assert_eq!(paths, ["text", "a.rs", "b.rs"]);
}

/// An agent's saved conversation, opened in Chat: a user's images stay with the message they
/// came with, the agent's content shows in its place, and two messages of one role the agent told
/// apart stay two, a user's as two turns and the agent's as two texts.
#[test]
fn an_opened_conversation_keeps_images_and_tells_messages_apart() {
    use artifactize_acp::{ContentBlock, MessageRole, ToolLink, transport::SessionEvent};
    use artifactize_chat_client::ContentBlock as Shown;
    let root = tempfile::tempdir().unwrap();
    let owner =
        artifactize_chat_client::platform::Owner::take(&root.path().join("chat"), None).unwrap();
    let id: SessionId = "chat-00000000-0000-4000-8000-000000000590".parse().unwrap();
    let image = |data: &str| ContentBlock::Image {
        mime_type: "image/png".into(),
        data: Some(data.into()),
        uri: None,
    };
    let text = |text: &str| SessionEvent::UserMessageChunk { text: text.into() };
    let said = |text: &str| SessionEvent::AgentMessageChunk { text: text.into() };
    let history = vec![
        text("Look at this"),
        SessionEvent::MessageContent {
            role: MessageRole::User,
            content: image("aW1n"),
        },
        SessionEvent::NewMessage {
            role: MessageRole::User,
        },
        text("And this"),
        said("One answer."),
        SessionEvent::NewMessage {
            role: MessageRole::Agent,
        },
        said("Another answer."),
        SessionEvent::MessageContent {
            role: MessageRole::Agent,
            content: ContentBlock::ResourceLink(ToolLink {
                uri: "https://example.com/guide".into(),
                label: Some("guide".into()),
            }),
        },
    ];
    let sends =
        crate::acp::engine::record_replay(&owner, &id, "Fixture agent", history, false).unwrap();
    assert_eq!(sends, 2, "the user's two messages are two turns");
    let conversation = Conversation::load(&owner, &id).unwrap();
    let turns = transcript::turns(conversation.as_ref(), false, &[]);
    assert_eq!(turns[0].user, "Look at this");
    assert_eq!(
        turns[0].attachments,
        [Shown::Image {
            mime_type: "image/png".into(),
            data: Some("aW1n".into()),
            uri: None,
        }]
    );
    assert!(turns[0].blocks.is_empty());
    assert_eq!(turns[1].user, "And this");
    let shown: Vec<_> = turns[1]
        .blocks
        .iter()
        .map(|block| match block {
            transcript::Block::Text { text } => text.clone(),
            transcript::Block::Content { content } => serde_json::to_string(content).unwrap(),
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(
        shown,
        [
            "One answer.",
            "Another answer.",
            r#"{"type":"resource_link","uri":"https://example.com/guide","label":"guide"}"#,
        ]
    );
}
