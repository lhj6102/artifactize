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
