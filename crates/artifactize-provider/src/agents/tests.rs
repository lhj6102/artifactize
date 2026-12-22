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
fn claude_codex_and_experimental_antigravity_review_and_the_others_say_why_not() {
    let reviewers = AGENTS
        .iter()
        .filter_map(|agent| match agent.review {
            Review::Harness(harness) => Some((agent.id, harness.experimental())),
            Review::ChatOnly { reason } => {
                assert!(reason.contains(agent.name), "{reason}");
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(
        reviewers,
        [("claude", false), ("codex", false), ("antigravity", true)]
    );
    assert_eq!(reviewer(Harness::ClaudeCode).id, "claude");
    assert_eq!(reviewer(Harness::Codex).id, "codex");
    assert_eq!(reviewer(Harness::Antigravity).id, "antigravity");
}

#[test]
fn pi_chats_through_its_registry_adapter() {
    assert_eq!(agent("pi").map(|agent| agent.chat), Some(Chat::Bundled));
}

#[test]
fn codex_is_an_agent_and_not_an_api_provider() {
    assert!(
        API_PROVIDERS
            .iter()
            .all(|api| api.provider != HttpProvider::Codex)
    );
}
