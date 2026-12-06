//! Chat's plugin contract with an admitted native Pi RPC peer, not an external ACP adapter.

use std::fs;

use artifactize_chat_client::{
    AgentId, Block, Request, Target, TaskStatus, TurnState,
    settings::{Plugin, Skill},
};

use crate::support::{Fixture, LIMIT, executable_name, native_fixture};

#[tokio::test]
async fn cd_pi_uses_chat_plugins_in_its_admitted_workspace() {
    // Node runs the fixture host, not Pi or Chat; the host executes exactly the staged module.
    // Discover the absolute executable before giving the daemon its restricted fixture PATH.
    let node = std::process::Command::new("node")
        .args(["-p", "process.execPath"])
        .output()
        .expect("Node is required for the Pi extension contract");
    assert!(node.status.success());
    let node = std::path::PathBuf::from(String::from_utf8(node.stdout).unwrap().trim());
    assert!(node.is_absolute());
    const PI_SKILL: &str = "This checkout uses the Pi contract fixture skill.";
    let fixture = Fixture::start_prepared(
        tempfile::tempdir().unwrap(),
        "pi-chat",
        |command, root, _| {
            let bin = root.join("commands");
            fs::create_dir(&bin).unwrap();
            fs::copy(native_fixture(), bin.join(executable_name("pi"))).unwrap();
            let config = root.join("pi-config");
            fs::create_dir(&config).unwrap();
            fs::write(config.join("mcp.json"), r#"{"mcpServers":{}}"#).unwrap();
            fs::write(
                config.join("pi_extension.mjs"),
                include_bytes!("../../fixture/pi_extension.mjs"),
            )
            .unwrap();
            command
                .env("PATH", std::env::join_paths([bin]).unwrap())
                .env("PI_CODING_AGENT_DIR", &config)
                .env("CHAT_FIXTURE_NODE", &node)
                .env("CHAT_FIXTURE_PI", root.join("mock-observations.jsonl"));
        },
    )
    .await;
    let root = fixture.root.path();
    let config = root.join("pi-config");
    let gate = root.join("finished-task");
    fs::write(&gate, "ready").unwrap();
    let plugin = Plugin {
        name: "fixture".into(),
        command: native_fixture(),
        args: vec![
            "mcp".into(),
            gate.to_str().unwrap().into(),
            fixture.observations.to_str().unwrap().into(),
            "task".into(),
            "artifactize:run/70".into(),
        ],
        env: Default::default(),
        skills: vec![Skill {
            name: "pi-checkout".into(),
            instructions: format!(
                "---\ndescription: Show Pi checkout instructions\n---\n{PI_SKILL}"
            ),
        }],
    };
    fixture
        .client
        .call(Request::ConfigurePlugins {
            plugins: vec![plugin],
        })
        .await
        .unwrap();
    let agent: AgentId = "pi".parse().unwrap();
    let session = fixture
        .session(Some(Target::Acp {
            agent: agent.clone(),
            config: Vec::new(),
        }))
        .await;
    fixture.allow(&agent, &fixture.worktree).await;

    for (index, message) in ["first plugin call", "second plugin call"]
        .into_iter()
        .enumerate()
    {
        let calls = fixture.observations().len();
        fixture.post(&session.id, message).await;
        let view = fixture.settled(&session.id, index + 1).await;
        let turn = &view.turns[index];
        assert_eq!(
            turn.state,
            TurnState::Completed,
            "{turn:?}; observations: {:?}",
            fixture.observations()
        );
        assert!(
            turn.blocks.iter().any(|block| matches!(block,
                Block::Task { task } if task.status == TaskStatus::Completed
                    && task.links.iter().any(|link| link.uri == "artifactize:run/70")
            )),
            "the real daemon relay settles the MCP Task and retains its Run link"
        );
        assert!(
            turn.blocks.iter().any(|block| matches!(block,
                Block::Text { text } if text.contains("durable tool result")
            )),
            "the MCP result reached Pi and its answer reached Chat"
        );
        assert!(
            fixture.observations()[calls..]
                .iter()
                .any(|row| row["role"] == "pi-skill-result"
                    && row["text"]
                        .as_str()
                        .is_some_and(|text| text.contains(PI_SKILL))),
            "CD-PLUGINS: Pi obtains the configured skill's instructions from its real registered MCP relay"
        );
        assert!(
            turn.blocks
                .iter()
                .any(|block| matches!(block, Block::Text { text } if text.contains(PI_SKILL))),
            "the skill that reached Pi also appears in its answer"
        );
        fixture.assert_plugin_workspace(calls, &fixture.worktree);
        let probe = tokio::time::timeout(
            LIMIT,
            tokio::process::Command::new(native_fixture())
                .arg("pi-retired-relay")
                .arg(fixture.observations.with_extension("pi-relay"))
                .kill_on_drop(true)
                .output(),
        )
        .await
        .expect("the relay must reject the expired connection")
        .unwrap();
        assert!(
            probe.status.success(),
            "CD-PLUGINS: completed Pi turns retire their relay: {}",
            String::from_utf8_lossy(&probe.stderr)
        );
    }
    let prior = fixture.observations().len();
    fs::write(config.join("old-pi-fixture"), "MCP extension unsupported").unwrap();
    fixture.post(&session.id, "unavailable plugin call").await;
    let view = fixture.settled(&session.id, 3).await;
    assert!(
        matches!(&view.turns[2].state, TurnState::Failed { message, .. }
        if message.contains("Chat plugins are unavailable in this Pi session")),
        "{:?}",
        view.turns[2]
    );
    assert!(
        !fixture.observations()[prior..]
            .iter()
            .any(|row| row["role"] == "pi-prompt"),
        "CD-PLUGINS: the turn never reaches Pi when its extension is unavailable"
    );
}
