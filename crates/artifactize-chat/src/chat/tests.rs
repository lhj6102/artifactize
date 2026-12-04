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
        tool_kind: None,
        status: Some(ToolStatus::Completed),
        summary: None,
        locations: None,
        output: Some("{\"run\":\"run-acp\"}".into()),
        diff: None,
        output_truncated: false,
        links,
    };
    let history = vec![
        SessionEvent::UserMessageChunk {
            text: "Verify the docs".into(),
        },
        SessionEvent::ToolCall {
            call_id: "verify".into(),
            title: "verify (artifactize)".into(),
            tool_kind: artifactize_acp::ToolKind::Other,
            status: ToolStatus::Running,
            summary: "verify (artifactize)".into(),
            locations: Vec::new(),
            output: None,
            diff: None,
            output_truncated: false,
            links: Vec::new(),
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
