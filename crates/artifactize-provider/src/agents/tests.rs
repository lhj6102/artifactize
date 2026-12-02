use super::*;

#[test]
fn every_built_in_agent_has_one_id_and_one_program() {
    let mut ids = AGENTS.iter().map(|agent| agent.id).collect::<Vec<_>>();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), AGENTS.len());
    for agent in AGENTS {
        assert!(!agent.program.is_empty() && !agent.kept_by.is_empty());
        assert!(agent.install_url.starts_with("https://"));
    }
}

#[test]
fn former_names_reach_the_agent_they_became() {
    assert_eq!(agent("claude-agent").map(|agent| agent.id), Some("claude"));
    assert_eq!(agent("claude-acp").map(|agent| agent.id), Some("claude"));
    assert_eq!(agent("codex-acp").map(|agent| agent.id), Some("codex"));
    assert_eq!(agent("gemini-cli"), None);
}

#[test]
fn only_claude_and_codex_review_and_antigravity_says_why_it_cannot() {
    let reviewers = AGENTS
        .iter()
        .filter(|agent| matches!(agent.review, Review::Harness(_)))
        .map(|agent| agent.id)
        .collect::<Vec<_>>();
    assert_eq!(reviewers, ["claude", "codex"]);
    assert_eq!(reviewer(Harness::ClaudeCode).id, "claude");
    assert_eq!(reviewer(Harness::Codex).id, "codex");
    assert_eq!(
        agent("antigravity").map(|agent| agent.review),
        Some(Review::ChatOnly {
            reason: "Antigravity allows no third-party harness."
        })
    );
}

#[test]
fn pi_chats_through_its_registry_adapter() {
    assert_eq!(
        agent("pi").map(|agent| agent.chat),
        Some(Chat::Adapter {
            program: "pi-acp",
            registry: "pi-acp"
        })
    );
}

#[test]
fn codex_is_an_agent_and_not_an_api_provider() {
    assert!(
        API_PROVIDERS
            .iter()
            .all(|api| api.provider != HttpProvider::Codex)
    );
}
