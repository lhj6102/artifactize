use artifactize_chat_client::{
    Block, Follow, Item, Reply, Request, TaskStatus, TurnState,
    settings::{Plugin, Skill},
};
use serde_json::Value;
#[path = "support/agent_settings.rs"]
mod agent_settings;
#[path = "support/pi_plugins.rs"]
mod pi_plugins;
mod support;
use support::{Fixture, LIMIT, next, observed};

macro_rules! as_value {
    ($value:expr) => {
        serde_json::to_value($value).unwrap()
    };
}

#[tokio::test]
async fn cc_agent_modes_are_live_and_apply_to_the_next_turn() {
    use artifactize_chat_client::{ConfigCategory, ConfigSelection, Target};

    let fixture = Fixture::start().await;
    std::fs::write(fixture.worktree.join("native-modes"), "").unwrap();
    let target = fixture.configure_agent().await;
    let Target::Acp { agent, .. } = target.clone() else {
        unreachable!()
    };
    let session = fixture.session(Some(target)).await;
    for (index, expected) in ["local-only", "permission-profile:team"]
        .into_iter()
        .enumerate()
    {
        if index > 0 {
            let selected = fixture
                .client
                .call(Request::Choose {
                    id: session.id.clone(),
                    target: Target::Acp {
                        agent: agent.clone(),
                        config: vec![ConfigSelection {
                            id: "mode".into(),
                            category: Some(ConfigCategory::Mode),
                            value: expected.into(),
                        }],
                    },
                })
                .await
                .unwrap();
            assert!(matches!(selected, Reply::Session(_)));
        }
        fixture.post(&session.id, "Report your active mode").await;
        let view = fixture.settled(&session.id, index + 1).await;
        let mode = view
            .live_config_options
            .iter()
            .find(|option| option.category == ConfigCategory::Mode)
            .unwrap();
        assert_eq!(
            mode.current_value, expected,
            "CC-AGENT-MODES: the view displays the agent's current mode"
        );
        assert_eq!(
            mode.choices
                .iter()
                .map(|choice| choice.value.as_str())
                .collect::<Vec<_>>(),
            ["local-only", "permission-profile:team"]
        );
        assert!(
            view.turns[index].blocks.iter().any(|block| matches!(block,
                Block::Text { text } if text.contains(&format!("Active mode: {expected}"))
            )),
            "CC-AGENT-MODES: the agent uses the selected mode for its next turn"
        );
    }

    // In another checkout the same agent reports no modes: neither checkout takes the other's.
    let other = fixture.root.path().join("other-checkout");
    std::fs::create_dir_all(&other).unwrap();
    fixture.allow(&agent, &other).await;
    let Reply::Session(elsewhere) = fixture
        .client
        .call(Request::Create {
            workspace: other,
            branch: None,
            target: Some(Target::Acp {
                agent: agent.clone(),
                config: Vec::new(),
            }),
        })
        .await
        .unwrap()
    else {
        panic!("a session in the other checkout")
    };
    fixture.post(&elsewhere.id, "Report your active mode").await;
    let modes = |view: &artifactize_chat_client::View| {
        view.live_config_options
            .iter()
            .find(|option| option.category == ConfigCategory::Mode)
            .map(|mode| mode.current_value.clone())
    };
    let there = fixture.settled(&elsewhere.id, 1).await;
    assert_eq!(
        modes(&there),
        None,
        "CC-AGENT-MODES: another checkout's options stay with it"
    );
    let here = fixture.settled(&session.id, 2).await;
    assert_eq!(
        modes(&here).as_deref(),
        Some("permission-profile:team"),
        "CC-AGENT-MODES: this checkout keeps its options and selection"
    );
}

#[tokio::test]
async fn prepared_chat_uses_trust_opens_once_and_keeps_its_model_catalogue() {
    use artifactize_chat_client::{Target, settings::AgentAvailability};

    let mut fixture = Fixture::start().await;
    for marker in ["session-state", "prepared-session", "try-prepare-tool"] {
        std::fs::write(fixture.worktree.join(marker), "").unwrap();
    }
    assert!(matches!(
        fixture
            .client
            .call(Request::ConfigurePlugins {
                plugins: vec![Plugin {
                    name: "prepare_peer".into(),
                    command: support::native_fixture(),
                    args: vec![
                        "mcp".into(),
                        fixture
                            .root
                            .path()
                            .join("unused-mcp-gate")
                            .to_str()
                            .unwrap()
                            .into(),
                        fixture.observations.to_str().unwrap().into(),
                        "ordinary".into()
                    ],
                    env: Default::default(),
                    skills: Vec::new(),
                }],
            })
            .await
            .unwrap(),
        Reply::Accepted
    ));
    let target = fixture.configure_agent().await;
    let Target::Acp { agent, .. } = &target else {
        unreachable!()
    };
    let scope = {
        let Reply::TrustList(records) = fixture.client.call(Request::TrustList).await.unwrap()
        else {
            panic!("workspace trust list")
        };
        records
            .into_iter()
            .find(|record| record.agent_id == *agent)
            .unwrap()
            .scope
    };
    let revoke = || Request::TrustRevoke {
        agent: agent.clone(),
        scope: scope.clone(),
    };
    assert!(matches!(
        fixture.client.call(revoke()).await.unwrap(),
        Reply::Flag(true)
    ));
    let session = fixture.session(Some(target.clone())).await;
    let prepare = || Request::Prespawn {
        id: session.id.clone(),
    };
    assert!(matches!(
        fixture.client.call(prepare()).await.unwrap(),
        Reply::Accepted
    ));
    let refused = fixture
        .client
        .call(Request::Send {
            id: session.id.clone(),
            text: "Not trusted".into(),
            target: None,
            attachments: Vec::new(),
        })
        .await
        .unwrap();
    assert!(matches!(refused, Reply::TrustRequired(_)));
    assert!(
        !fixture
            .observations()
            .iter()
            .any(|row| row["role"] == "agent"),
        "neither preparing nor sending starts an untrusted agent"
    );

    fixture.allow(agent, &fixture.worktree).await;
    assert!(matches!(
        fixture.client.call(prepare()).await.unwrap(),
        Reply::Accepted
    ));
    let opening = support::wait_for_view(&fixture.client, &session.id, |view| {
        view.agent
            .commands
            .iter()
            .any(|command| command.name == "compact")
            && view
                .live_config_options
                .iter()
                .any(|option| option.id == "model" && option.current_value == "small")
    })
    .await;
    assert!(opening.turns.is_empty());
    let cache = || async {
        let Reply::AgentCatalogues(catalogues) = fixture
            .client
            .call(Request::CachedAgentCatalogues)
            .await
            .unwrap()
        else {
            panic!("cached ACP catalogue")
        };
        let AgentAvailability::Ready {
            models,
            config_options,
            ..
        } = &catalogues[agent]
        else {
            panic!("ready agent catalogue")
        };
        (
            models
                .iter()
                .map(|model| model.slug.to_string())
                .collect::<Vec<_>>(),
            config_options
                .iter()
                .find(|option| option.id == "model")
                .unwrap()
                .current_value
                .clone(),
        )
    };
    assert_eq!(
        cache().await,
        (vec!["small".to_owned(), "large".to_owned()], "small".into()),
        "CC-CATALOGUE: the session open populates the cache before any later update"
    );
    let tool_admission = support::wait_for(|| {
        fixture
            .observations()
            .into_iter()
            .find(|row| row["role"] == "agent-prepare-tool-result")
    })
    .await;
    assert_eq!(
        tool_admission["denied"], true,
        "CD-PREPARED-CHAT: the prepared agent's MCP tool call was refused"
    );
    assert!(
        !fixture
            .observations()
            .iter()
            .any(|row| row["method"] == "session/prompt" || row["role"] == "plugin-call"),
        "neither a prompt nor the tool call reached its peer in preparation"
    );
    std::fs::write(fixture.worktree.join("release-prepared-catalogue"), "").unwrap();
    let ready = |view: &artifactize_chat_client::View| {
        view.agent
            .commands
            .iter()
            .any(|command| command.name == "compact")
            && view
                .live_config_options
                .iter()
                .any(|option| option.id == "model" && option.current_value == "large")
    };
    let view = support::wait_for_view(&fixture.client, &session.id, ready).await;
    assert!(
        view.turns.is_empty(),
        "commands and updated config arrive without any prompt"
    );
    assert_eq!(
        cache().await,
        (
            vec!["large".to_owned(), "review".to_owned()],
            "large".into()
        ),
        "CC-CATALOGUE: a distinct later update replaces the opening model choices"
    );
    fixture
        .post(&session.id, "/compact keep the plan plugin fixture")
        .await;
    let first = fixture.settled(&session.id, 1).await;
    assert_eq!(first.turns[0].state, TurnState::Completed);
    let observations = fixture.observations();
    assert_eq!(
        observations
            .iter()
            .filter(|row| row["method"] == "session/new")
            .count(),
        1,
        "the first prompt reuses the opened session"
    );
    assert!(!observations.iter().any(|row| matches!(
        row["method"].as_str(),
        Some("session/load" | "session/resume")
    )));
    assert_eq!(
        observations
            .iter()
            .filter(|row| row["role"] == "prompt")
            .map(|row| row["text"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["/compact keep the plan plugin fixture"],
        "CD-PREPARED-CHAT: the sole agent prompt is the real first Send"
    );
    assert_eq!(
        observations
            .iter()
            .filter(|row| row["role"] == "plugin-call")
            .count(),
        1,
        "positive control: the same plugin is callable during the agent's first prompt"
    );

    // Revoking trust releases an unused prepared session without sending it anything.
    let unused = fixture.session(Some(target.clone())).await;
    assert!(matches!(
        fixture
            .client
            .call(Request::Prespawn {
                id: unused.id.clone()
            })
            .await
            .unwrap(),
        Reply::Accepted
    ));
    let view = support::wait_for_view(&fixture.client, &unused.id, ready).await;
    assert!(view.turns.is_empty());
    let unused_pid = fixture
        .observations()
        .into_iter()
        .rev()
        .find(|row| row["role"] == "agent")
        .unwrap()["pid"]
        .as_u64()
        .unwrap() as u32;
    assert!(
        support::running(unused_pid),
        "the unused session holds a process before revocation"
    );
    assert!(matches!(
        fixture.client.call(revoke()).await.unwrap(),
        Reply::Flag(true)
    ));
    support::wait_for(|| (!support::running(unused_pid)).then_some(())).await;

    fixture.restart().await;
    let Reply::AgentCatalogues(catalogues) = fixture
        .client
        .call(Request::CachedAgentCatalogues)
        .await
        .unwrap()
    else {
        panic!("persisted catalogue")
    };
    let Some(AgentAvailability::Ready {
        models,
        config_options,
        ..
    }) = catalogues.get(agent)
    else {
        panic!("ready agent")
    };
    assert_eq!(
        models
            .iter()
            .map(|model| model.slug.as_str())
            .collect::<Vec<_>>(),
        ["large", "review"]
    );
    assert_eq!(
        config_options
            .iter()
            .find(|option| option.id == "model")
            .unwrap()
            .current_value,
        "large"
    );
    let Reply::Session(created) = fixture
        .client
        .call(Request::CreateDefault {
            workspace: fixture.worktree.clone(),
            branch: None,
        })
        .await
        .unwrap()
    else {
        panic!("created with saved target")
    };
    assert_eq!(as_value!(created.target), as_value!(Some(target)));
    assert_eq!(
        fixture
            .observations()
            .iter()
            .filter(|row| row["role"] == "agent")
            .count(),
        2,
        "cache and Create are read without launching agents, even after restart"
    );
}

async fn queue_preparation(fixture: &Fixture, id: &artifactize_chat_client::SessionId) {
    assert!(matches!(
        fixture
            .client
            .call(Request::Prespawn { id: id.clone() })
            .await
            .unwrap(),
        Reply::Accepted
    ));
}

fn agent_pid(row: &Value) -> Option<u32> {
    row["pid"].as_u64()?.try_into().ok()
}

#[tokio::test]
async fn cd_prepared_chat_closes_ready_and_pending_agents() {
    let fixture = Fixture::start().await;
    std::fs::write(fixture.worktree.join("session-state"), "").unwrap();
    let target = fixture.configure_agent().await;
    for pending in [false, true] {
        let before = fixture.observations().len();
        if pending {
            std::fs::write(fixture.worktree.join("hold-agent-open"), "").unwrap();
        }
        let session = fixture.session(Some(target.clone())).await;
        queue_preparation(&fixture, &session.id).await;
        let signal = if pending {
            "agent-open-waiting"
        } else {
            "agent"
        };
        let pid = support::wait_for(|| {
            fixture
                .observations()
                .iter()
                .skip(before)
                .find(|row| row["role"] == signal)
                .and_then(agent_pid)
        })
        .await;
        if !pending {
            support::wait_for_view(&fixture.client, &session.id, |view| {
                view.agent
                    .commands
                    .iter()
                    .any(|command| command.name == "compact")
                    && view.turns.is_empty()
            })
            .await;
        }
        assert!(support::running(pid));
        let removed = tokio::time::timeout(
            LIMIT,
            fixture.client.call(Request::Remove {
                id: session.id.clone(),
            }),
        )
        .await
        .expect("closing Chat does not leave the agent hung on an unanswered open")
        .unwrap();
        assert!(
            matches!(removed, Reply::Flag(true)),
            "the public close succeeds with an agent preparing or ready"
        );
        if pending {
            std::fs::write(fixture.worktree.join("release-agent-open"), "").unwrap();
        }
        support::wait_for(|| (!support::running(pid)).then_some(())).await;
        assert!(
            fixture
                .client
                .call(Request::Read {
                    id: session.id.clone()
                })
                .await
                .is_err(),
            "CD-PREPARED-CHAT: neither the ready nor the late open can republish the closed session"
        );
        assert!(
            !fixture
                .observations()
                .iter()
                .skip(before)
                .any(|row| row["method"] == "session/prompt")
        );
    }
}

#[tokio::test]
async fn cc_archive_retires_a_prepared_agent_and_prepares_none_while_archived() {
    use artifactize_chat_client::Shelf;

    let fixture = Fixture::start().await;
    std::fs::write(fixture.worktree.join("session-state"), "").unwrap();
    let target = fixture.configure_agent().await;
    for pending in [false, true] {
        let before = fixture.observations().len();
        if pending {
            std::fs::write(fixture.worktree.join("hold-agent-open"), "").unwrap();
        }
        let session = fixture.session(Some(target.clone())).await;
        queue_preparation(&fixture, &session.id).await;
        let signal = if pending {
            "agent-open-waiting"
        } else {
            "agent"
        };
        let pid = support::wait_for(|| {
            fixture
                .observations()
                .iter()
                .skip(before)
                .find(|row| row["role"] == signal)
                .and_then(agent_pid)
        })
        .await;
        if !pending {
            support::wait_for_view(&fixture.client, &session.id, |view| {
                view.agent
                    .commands
                    .iter()
                    .any(|command| command.name == "compact")
            })
            .await;
        }
        assert!(support::running(pid));
        let archived = tokio::time::timeout(
            LIMIT,
            fixture.client.call(Request::Shelve {
                id: session.id.clone(),
                shelf: Shelf::Archived,
            }),
        )
        .await
        .expect("archiving does not wait on an agent still opening")
        .unwrap();
        assert!(
            matches!(&archived, Reply::Session(saved) if saved.shelf == Shelf::Archived),
            "the session is archived with its agent preparing or ready"
        );
        if pending {
            std::fs::write(fixture.worktree.join("release-agent-open"), "").unwrap();
            std::fs::remove_file(fixture.worktree.join("hold-agent-open")).unwrap();
        }
        support::wait_for(|| (!support::running(pid)).then_some(())).await;
        let view =
            support::wait_for_view(&fixture.client, &session.id, |view| !view.session.running)
                .await;
        assert!(
            view.turns.is_empty() && view.session.shelf == Shelf::Archived,
            "CC-ARCHIVE: the prepared agent ended, the session kept and still archived"
        );

        // Asked to prepare while archived, Chat starts no agent for it.
        let agents = || {
            fixture
                .observations()
                .iter()
                .filter(|row| row["role"] == "agent")
                .count()
        };
        let started = agents();
        queue_preparation(&fixture, &session.id).await;
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        assert_eq!(
            agents(),
            started,
            "CC-ARCHIVE: no preparation starts an agent for an archived session"
        );
        assert!(
            !fixture
                .observations()
                .iter()
                .skip(before)
                .any(|row| row["method"] == "session/prompt")
        );
    }
}

#[tokio::test]
async fn cd_prepared_chat_retires_the_unused_agent_after_idle_expiry() {
    use std::time::Duration;
    // External watchdog: the real daemon retires unused prepared agents after a minute.
    // Give its ordinary timer and process teardown time; no client request drives expiry.
    const EXPIRY_WATCHDOG: Duration = Duration::from_secs(85);
    const PROCESS_CHECK: Duration = Duration::from_millis(100);
    let fixture = Fixture::start().await;
    std::fs::write(fixture.worktree.join("session-state"), "").unwrap();
    let target = fixture.configure_agent().await;
    let session = fixture.session(Some(target)).await;
    queue_preparation(&fixture, &session.id).await;
    support::wait_for_view(&fixture.client, &session.id, |view| {
        view.agent
            .commands
            .iter()
            .any(|command| command.name == "compact")
            && view.turns.is_empty()
    })
    .await;
    let pid = fixture
        .observations()
        .iter()
        .find(|row| row["role"] == "agent")
        .and_then(agent_pid)
        .unwrap();
    assert!(
        support::running(pid),
        "CD-PREPARED-CHAT: the real prepared agent started before idle expiry"
    );
    tokio::time::timeout(EXPIRY_WATCHDOG, async {
        while support::running(pid) {
            tokio::time::sleep(PROCESS_CHECK).await;
        }
    })
    .await
    .expect("CD-PREPARED-CHAT: the unused prepared process must exit while the user is idle");
    assert!(
        !fixture
            .observations()
            .iter()
            .any(|row| row["method"] == "session/prompt")
    );
    assert!(
        read(&fixture, &session.id).await.turns.is_empty(),
        "expiry does not add or remove a Chat turn"
    );
    fixture
        .post(&session.id, "First real prompt after expiry")
        .await;
    assert_eq!(
        fixture.settled(&session.id, 1).await.turns[0].state,
        TurnState::Completed
    );
}

#[tokio::test]
async fn cc_an_opened_folder_is_a_project_before_any_session_and_after_a_restart() {
    use artifactize_chat_client::{Branch, Head, Place};
    let mut fixture = Fixture::start().await;
    let checkout = fixture.worktree.clone();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(&checkout)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "Git fixture setup: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-b", "release"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "-c",
        "core.hooksPath=",
        "commit",
        "--no-gpg-sign",
        "--allow-empty",
        "-m",
        "Fixture initial branch",
    ]);
    let inside = checkout.join("docs");
    std::fs::create_dir_all(&inside).unwrap();
    let plain = fixture.root.path().join("notes");
    std::fs::create_dir_all(&plain).unwrap();
    let same = |a: &std::path::Path, b: &std::path::Path| {
        a.canonicalize().unwrap() == b.canonicalize().unwrap()
    };
    let listed = |fixture: &Fixture| {
        let client = fixture.client.clone();
        async move {
            let Reply::Projects(listing) = client
                .call(Request::Projects { launch: None })
                .await
                .unwrap()
            else {
                panic!("CC-OPERATIONS: projects are listed");
            };
            assert!(
                listing.sessions.is_empty(),
                "CC-OPERATIONS: no session works in an opened project yet"
            );
            listing.branches
        }
    };
    let open = |folder: std::path::PathBuf| fixture.client.call(Request::OpenProject { folder });
    assert!(
        listed(&fixture).await.is_empty(),
        "no project before one is opened"
    );

    let Reply::Project(Branch {
        place,
        workspace,
        name,
        ..
    }) = open(inside.clone()).await.unwrap()
    else {
        panic!("CC-OPERATIONS: opening a folder answers with its branch");
    };
    assert!(
        same(&workspace, &checkout),
        "CC-OPERATIONS: a folder inside a Git checkout opens that checkout"
    );
    assert_eq!(name, "release");
    assert_eq!(
        place,
        Place::Git {
            common: checkout.join(".git").canonicalize().unwrap(),
            head: Head::Branch("release".into()),
        }
    );
    let Reply::Project(Branch {
        place, workspace, ..
    }) = open(plain.clone()).await.unwrap()
    else {
        panic!("CC-OPERATIONS: opening a folder answers with its branch");
    };
    assert!(
        same(&workspace, &plain) && matches!(&place, Place::Folder(folder) if same(folder, &plain)),
        "CC-OPERATIONS: a folder outside Git is a project of its own"
    );
    assert!(
        matches!(
            open(plain.join("missing")).await,
            Err(artifactize_chat_client::Error::Refused(_))
        ),
        "CC-OPERATIONS: a path that is not a folder is refused"
    );

    for moment in ["opened", "after a daemon restart"] {
        let branches = listed(&fixture).await;
        assert_eq!(
            branches.len(),
            2,
            "CC-OPERATIONS: both projects are listed {moment}"
        );
        assert!(
            branches
                .iter()
                .any(|branch| same(&branch.workspace, &checkout))
                && branches
                    .iter()
                    .any(|branch| same(&branch.workspace, &plain)),
            "CC-OPERATIONS: the opened checkout and folder are listed {moment}"
        );
        if moment == "opened" {
            fixture.restart().await;
        }
    }
}

#[tokio::test]
async fn cc_catalogue_create_uses_the_latest_target_of_the_exact_branch() {
    use artifactize_chat_client::{ConfigCategory, ConfigSelection, Head, Place, Target};
    let fixture = Fixture::start().await;
    let workspace = &fixture.worktree;
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(workspace)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "Git fixture setup: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-b", "topic-a"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "-c",
        "core.hooksPath=",
        "commit",
        "--no-gpg-sign",
        "--allow-empty",
        "-m",
        "Fixture initial branch",
    ]);
    git(&["branch", "topic-b"]);
    git(&["branch", "unused"]);
    let branch = |name: &str| Place::Git {
        common: workspace.join(".git").canonicalize().unwrap(),
        head: Head::Branch(name.into()),
    };
    let create_default = |name: &str| {
        fixture.client.call(Request::CreateDefault {
            workspace: workspace.clone(),
            branch: Some(branch(name)),
        })
    };
    let Target::Acp { agent, .. } = fixture.configure_agent().await else {
        unreachable!()
    };
    let target = |model: &str| Target::Acp {
        agent: agent.clone(),
        config: vec![ConfigSelection {
            id: "model".into(),
            value: model.into(),
            category: Some(ConfigCategory::Model),
        }],
    };
    let save = |name: &str, model: &str| {
        fixture.client.call(Request::Create {
            workspace: workspace.clone(),
            branch: Some(branch(name)),
            target: Some(target(model)),
        })
    };
    assert!(matches!(
        save("topic-a", "a-older").await.unwrap(),
        Reply::Session(_)
    ));
    git(&["switch", "topic-b"]);
    assert!(matches!(
        save("topic-b", "b-only").await.unwrap(),
        Reply::Session(_)
    ));
    git(&["switch", "topic-a"]);
    assert!(matches!(
        save("topic-a", "a-newer").await.unwrap(),
        Reply::Session(_)
    ));
    // Same directory, different branches. The newest target in the other branch must not
    // leak into this one, and the old target in topic-a must not win either.
    for (name, expected) in [
        ("topic-b", Some(target("b-only"))),
        ("topic-a", Some(target("a-newer"))),
        ("unused", None),
    ] {
        git(&["switch", name]);
        let Reply::Session(created) = create_default(name).await.unwrap() else {
            panic!("create on {name}")
        };
        assert_eq!(
            as_value!(created.target),
            as_value!(expected),
            "CC-CATALOGUE: exact branch default for {name}"
        );
    }
    assert!(
        fixture.observations().is_empty(),
        "choosing a saved branch target does not start the agent"
    );
}

#[tokio::test]
async fn cc_catalogue_create_uses_none_then_a_known_default_without_discovery() {
    let provider = support::provider::Discovery::hold_models().await;
    let fixture = Fixture::start_prepared(
        tempfile::tempdir().unwrap(),
        "held-catalogue",
        |command, root, _| {
            let empty_path = root.join("no-agent-commands");
            std::fs::create_dir(&empty_path).unwrap();
            command
                .env("PATH", std::env::join_paths([empty_path]).unwrap())
                .env_remove("OPENAI_API_KEY")
                .env_remove("ANTHROPIC_API_KEY")
                .env("ARTIFACTIZE_GEMINI_BASE_URL", &provider.endpoint);
        },
    )
    .await;
    let discover = tokio::spawn({
        let client = fixture.client.clone();
        let workspace = fixture.worktree.clone();
        async move {
            client
                .call(Request::DefaultTarget {
                    workspace,
                    branch: None,
                })
                .await
        }
    });
    support::wait_for(|| (provider.requests() != 0).then_some(())).await;
    let create = || {
        fixture.client.call(Request::CreateDefault {
            workspace: fixture.worktree.clone(),
            branch: None,
        })
    };
    let Reply::Session(cold) = tokio::time::timeout(LIMIT, create())
        .await
        .unwrap()
        .unwrap()
    else {
        panic!("create while the model discovery request is gated")
    };
    assert!(
        cold.target.is_none(),
        "CC-CATALOGUE: a cold session can be created with no known target"
    );
    assert!(
        !discover.is_finished(),
        "CreateDefault finishes while the independent discovery remains held"
    );
    assert_eq!(
        provider.requests(),
        1,
        "only the explicitly requested model discovery reached the provider"
    );
    provider.release();
    let Reply::DefaultTarget(Some(discovered)) = tokio::time::timeout(LIMIT, discover)
        .await
        .unwrap()
        .unwrap()
        .unwrap()
    else {
        panic!("positive control: the provider discovery returns its model")
    };
    let expected = as_value!(direct_target());
    assert_eq!(as_value!(discovered), expected);
    let Reply::Session(warm) = create().await.unwrap() else {
        panic!("create with known default")
    };
    assert_eq!(
        as_value!(warm.target),
        as_value!(Some(direct_target())),
        "CC-CATALOGUE: the previous discovery's default is used without any saved branch target"
    );
    assert_eq!(
        provider.requests(),
        1,
        "using the known default does not discover it again"
    );
}

#[tokio::test]
async fn cc_agent_state_and_slash_commands_reach_the_session() {
    let fixture = Fixture::start().await;
    std::fs::write(fixture.worktree.join("session-state"), "").unwrap();
    let target = fixture.configure_agent().await;
    let session = fixture.session(Some(target)).await;
    fixture.post(&session.id, "/compact keep the plan").await;
    fixture.settled(&session.id, 1).await;
    fixture.post(&session.id, "What changed?").await;
    let view = support::wait_for_view(&fixture.client, &session.id, |view| {
        support::turn_settled(view, 2)
            && view
                .agent
                .usage
                .as_ref()
                .is_some_and(|usage| usage.used == 900)
    })
    .await;
    let commands: Vec<_> = view
        .agent
        .commands
        .iter()
        .map(|command| (command.name.as_str(), command.hint.as_deref()))
        .collect();
    assert_eq!(
        commands,
        [("compact", Some("[instructions]"))],
        "CC-AGENT-STATE: the view offers the commands the agent advertised"
    );
    assert_eq!(
        view.agent.usage.as_ref().map(|usage| usage.size),
        Some(100_000),
        "CC-AGENT-STATE: usage reported after a turn reaches the view"
    );
    assert_eq!(
        view.session.title, "Agent named title",
        "CC-AGENT-STATE: the agent's title names the session"
    );
    let model = view
        .live_config_options
        .iter()
        .find(|option| option.id == "model")
        .expect("CC-AGENT-MODES: the agent's model option");
    let groups: Vec<_> = model
        .choices
        .iter()
        .map(|choice| (choice.value.as_str(), choice.group.as_deref()))
        .collect();
    assert_eq!(
        groups,
        [("small", Some("Fast")), ("large", Some("Deep"))],
        "CC-AGENT-MODES: grouped values keep the agent's groups"
    );
    let fast = view
        .live_config_options
        .iter()
        .find(|option| option.id == "fast")
        .expect("CC-AGENT-MODES: the agent's on/off option");
    assert_eq!(
        (fast.kind, fast.current_value.as_str()),
        (artifactize_chat_client::ConfigKind::Boolean, "true"),
        "CC-AGENT-MODES: an on/off option is one, as the agent described it"
    );
    std::fs::write(fixture.root.path().join("release-agent.agent-state"), "").unwrap();
    let latest = support::wait_for_view(&fixture.client, &session.id, |view| {
        !view.session.running
            && view
                .agent
                .commands
                .iter()
                .any(|command| command.name == "recent")
            && view
                .agent
                .usage
                .as_ref()
                .is_some_and(|usage| usage.used == 3210)
    })
    .await;
    assert_eq!(latest.agent.commands.len(), 1);
    assert_eq!(latest.agent.commands[0].hint.as_deref(), Some("[count]"));
    assert_eq!(
        latest.agent.usage.as_ref().unwrap().size,
        200_000,
        "CC-AGENT-STATE: the agent can change usage and replace its commands while idle"
    );
    let prompts: Vec<_> = fixture
        .observations()
        .into_iter()
        .filter(|row| row["role"] == "prompt")
        .map(|row| row["text"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        prompts[0], "/compact keep the plan",
        "CC-COMMANDS: a slash command reaches the agent as typed"
    );
    assert!(
        prompts[1].ends_with("What changed?") && prompts[1].len() > "What changed?".len(),
        "CC-COMMANDS: the preamble the command's session owed goes with the next prompt: {:?}",
        prompts[1]
    );
}

#[tokio::test]
async fn cc_usage_sums_what_agents_reported_they_cost() {
    use artifactize_chat_client::{SessionUsage, Spent, Target, UsageCost};

    let fixture = Fixture::start().await;
    std::fs::write(fixture.worktree.join("session-state"), "").unwrap();
    // This agent names its running cost in this checkout: 0.25 USD after one turn, 0.5 after two.
    std::fs::write(fixture.worktree.join("session-cost"), "0").unwrap();
    let target = fixture.configure_agent().await;
    let Target::Acp { agent, .. } = target.clone() else {
        unreachable!()
    };
    let costed = fixture.session(Some(target.clone())).await;
    for (turn, text) in [(1, "First turn"), (2, "Second turn")] {
        fixture.post(&costed.id, text).await;
        fixture.settled(&costed.id, turn).await;
    }
    let cost = |view: &artifactize_chat_client::View| {
        view.agent
            .usage
            .as_ref()
            .and_then(|usage| usage.cost.as_ref())
            .map(|cost| cost.amount)
    };
    support::wait_for_view(&fixture.client, &costed.id, |view| cost(view) == Some(0.5)).await;
    // In another checkout the same agent reports its context but names no cost.
    let other = fixture.root.path().join("uncosted-checkout");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("session-state"), "").unwrap();
    fixture.allow(&agent, &other).await;
    let Reply::Session(uncosted) = fixture
        .client
        .call(Request::Create {
            workspace: other,
            branch: None,
            target: Some(target),
        })
        .await
        .unwrap()
    else {
        panic!("a session in the other checkout")
    };
    fixture.post(&uncosted.id, "Report your usage").await;
    support::wait_for_view(&fixture.client, &uncosted.id, |view| {
        support::turn_settled(view, 1) && view.agent.usage.is_some()
    })
    .await;

    let usd = |amount: f64| Spent {
        cost: vec![UsageCost {
            amount,
            currency: "USD".into(),
        }],
    };
    let Reply::SessionUsage(popover) = fixture
        .client
        .call(Request::SessionUsage {
            id: costed.id.clone(),
        })
        .await
        .unwrap()
    else {
        panic!("a session's usage")
    };
    assert_eq!(
        *popover,
        SessionUsage {
            session: usd(0.5),
            today: usd(0.5),
            project: costed.label.project.clone(),
            project_spent: usd(0.5),
        },
        "CC-USAGE: a running cost of 0.25 then 0.5 adds up to 0.5, for the session, today and its project"
    );
    let report = async || {
        let Reply::Usage(report) = fixture.client.call(Request::Usage).await.unwrap() else {
            panic!("the usage report")
        };
        *report
    };
    let before = report().await;
    let named = |totals: &[artifactize_chat_client::UsageTotal]| {
        let mut named: Vec<_> = totals
            .iter()
            .map(|total| (total.name.clone(), total.spent.clone()))
            .collect();
        named.sort_by(|a, b| a.0.cmp(&b.0));
        named
    };
    assert_eq!(
        named(&before.agents),
        [("Fixture agent".to_owned(), usd(0.5))],
        "CC-USAGE: per agent, by its name"
    );
    let mut projects = vec![
        (costed.label.project.clone(), usd(0.5)),
        (uncosted.label.project.clone(), Spent::default()),
    ];
    projects.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        named(&before.projects),
        projects,
        "CC-USAGE: per project, a project whose agent named no cost listed without one"
    );
    // The turns may straddle midnight: the days, together, hold what the totals hold.
    assert!(
        !before.days.is_empty() && before.days.iter().all(|day| day.day <= before.today),
        "CC-USAGE: per day, up to today: {:?}",
        before.days
    );
    let daily: f64 = before
        .days
        .iter()
        .flat_map(|day| &day.spent.cost)
        .map(|cost| cost.amount)
        .sum();
    let mut entries: Vec<_> = before
        .days
        .iter()
        .flat_map(|day| &day.entries)
        .map(|entry| (entry.agent.clone(), entry.project.clone()))
        .collect();
    entries.sort();
    entries.dedup();
    assert_eq!(
        (daily, entries),
        (0.5, {
            let mut both = vec![
                ("Fixture agent".to_owned(), costed.label.project.clone()),
                ("Fixture agent".to_owned(), uncosted.label.project.clone()),
            ];
            both.sort();
            both
        }),
        "CC-USAGE: per day, each agent and project apart"
    );

    let removed = fixture
        .client
        .call(Request::Remove {
            id: costed.id.clone(),
        })
        .await
        .unwrap();
    assert!(matches!(removed, Reply::Flag(true)));
    assert_eq!(
        report().await,
        before,
        "CC-USAGE: what a removed session cost stays counted"
    );
}

#[tokio::test]
async fn cd_agent_sessions_loads_paged_history_and_resumes_without_replaying_twice() {
    let fixture = Fixture::start().await;
    std::fs::write(fixture.worktree.join("native-sessions"), "").unwrap();
    let target = fixture.configure_agent().await;
    let artifactize_chat_client::Target::Acp { agent, .. } = target else {
        unreachable!()
    };
    let list = || {
        fixture.client.call(Request::AgentSessions {
            workspace: fixture.worktree.clone(),
        })
    };
    let Reply::AgentSessions(recent) = list().await.unwrap() else {
        panic!("agent session listing")
    };
    assert_eq!(
        recent.sessions.len(),
        1,
        "listing excludes other workspaces and follows the cursor"
    );
    let listed = &recent.sessions[0];
    assert_eq!(listed.title, "Terminal planning");
    assert_eq!(listed.agent, agent);
    assert_ne!(
        listed.id.as_str(),
        "fixture",
        "the native identifier remains inside the daemon"
    );

    let open = || {
        fixture.client.call(Request::OpenAgentSession {
            workspace: fixture.worktree.clone(),
            agent: agent.clone(),
            id: listed.id.clone(),
        })
    };
    let Reply::Session(imported) = open().await.unwrap() else {
        panic!("saved Chat after replay")
    };
    let replay = fixture.settled(&imported.id, 1).await;
    assert_eq!(replay.turns[0].user, "From the terminal");
    assert_eq!(
        replay.turns[0].attachments,
        [artifactize_chat_client::ContentBlock::Image {
            mime_type: "image/png".into(),
            data: Some("c2F2ZWQ=".into()),
            uri: None,
        }],
        "CD-ATTACHMENTS: an opened conversation keeps the image its message carried"
    );
    let texts: Vec<_> = replay.turns[0]
        .blocks
        .iter()
        .filter_map(|block| match block {
            Block::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        matches!(texts.as_slice(), [first, "Second terminal message."] if first.starts_with("Terminal answer. ")),
        "CD-ATTACHMENTS: the agent's two saved messages stay apart: {texts:?}"
    );
    assert!(
        !replay.turns[0]
            .blocks
            .iter()
            .any(|block| matches!(block, Block::Notice { .. })),
        "CD-AGENT-SESSIONS: a history shown whole says nothing about a part"
    );
    support::scrubbed(&serde_json::to_string(&replay).unwrap());
    assert_eq!(
        message_content(&replay.turns[0]),
        reported_content(),
        "CD-ATTACHMENTS: opened history retains the actual assistant payloads in order"
    );
    assert_eq!(
        tool(&replay.turns[0], "command"),
        (Some(2), [command_terminal()].as_slice()),
        "CD-TOOL-REPORTS: an opened conversation keeps command bytes and exit code"
    );
    assert_eq!(
        tool(&replay.turns[0], "edit").1,
        reported_diffs(),
        "CD-TOOL-REPORTS: an opened conversation keeps every diff's old and new text in order"
    );
    assert_eq!(
        tool(&replay.turns[0], "media").1,
        reported_tool_content(),
        "CC-TYPED: tool images, links and embedded resources survive an opened history"
    );

    fixture
        .post(&imported.id, "Continue my terminal conversation.")
        .await;
    let view = fixture.settled(&imported.id, 2).await;
    assert_eq!(view.turns[1].user, "Continue my terminal conversation.");
    assert!(
        fixture
            .observations()
            .iter()
            .any(|row| row["role"] == "prompt"
                && row["text"]
                    .as_str()
                    .is_some_and(|text| text.ends_with("Continue my terminal conversation."))
                && row["session"] == "fixture"),
        "CD-AGENT-SESSIONS: the follow-up reaches the agent's own session"
    );
}

#[tokio::test]
async fn cd_agent_sessions_require_workspace_trust_and_both_capabilities() {
    let fixture = Fixture::start().await;
    std::fs::write(fixture.worktree.join("native-sessions"), "").unwrap();
    let artifactize_chat_client::Target::Acp { agent, .. } = fixture.configure_agent().await else {
        unreachable!()
    };
    let list = || async {
        let Reply::AgentSessions(recent) = fixture
            .client
            .call(Request::AgentSessions {
                workspace: fixture.worktree.clone(),
            })
            .await
            .unwrap()
        else {
            panic!("agent session listing")
        };
        recent
    };
    let recent = list().await;
    let listed = recent
        .sessions
        .iter()
        .find(|listed| listed.agent == agent)
        .unwrap();
    let open = || {
        fixture.client.call(Request::OpenAgentSession {
            workspace: fixture.worktree.clone(),
            agent: agent.clone(),
            id: listed.id.clone(),
        })
    };
    let Reply::TrustList(trust) = fixture.client.call(Request::TrustList).await.unwrap() else {
        panic!("workspace trust list")
    };
    let scope = trust
        .into_iter()
        .find(|record| record.agent_id == agent)
        .unwrap()
        .scope;
    assert!(matches!(
        fixture
            .client
            .call(Request::TrustRevoke {
                agent: agent.clone(),
                scope
            })
            .await
            .unwrap(),
        Reply::Flag(true)
    ));

    let before = fixture.observations();
    let untrusted = list().await;
    assert!(
        untrusted
            .sessions
            .iter()
            .all(|listed| listed.agent != agent)
    );
    assert!(
        untrusted
            .trust_required
            .iter()
            .any(|entry| entry.agent_id == agent)
    );
    assert!(
        matches!(open().await, Ok(Reply::TrustRequired(_))),
        "CD-AGENT-SESSIONS: a known conversation cannot be opened after trust is revoked"
    );
    assert_eq!(
        fixture.observations(),
        before,
        "CD-AGENT-SESSIONS: neither untrusted operation starts or contacts the fixture agent"
    );

    fixture.allow(&agent, &fixture.worktree).await;
    std::fs::write(fixture.worktree.join("native-list-only"), "").unwrap();
    assert!(
        list()
            .await
            .sessions
            .iter()
            .all(|listed| listed.agent != agent)
    );
    assert!(open().await.is_err());
    let observed = fixture.observations();
    assert!(observed.len() > before.len(), "the trusted peer was probed");
    assert!(
        !observed[before.len()..].iter().any(|row| matches!(
            row["method"].as_str(),
            Some("session/list" | "session/load" | "session/resume")
        )),
        "CD-AGENT-SESSIONS: a list-only agent receives no discovery or open request"
    );
}

#[tokio::test]
async fn cd_agent_sessions_say_when_only_part_of_a_saved_history_shows() {
    let fixture = Fixture::start().await;
    for flag in ["native-sessions", "native-long-history"] {
        std::fs::write(fixture.worktree.join(flag), "").unwrap();
    }
    let target = fixture.configure_agent().await;
    let artifactize_chat_client::Target::Acp { agent, .. } = target else {
        unreachable!()
    };
    let Reply::AgentSessions(recent) = fixture
        .client
        .call(Request::AgentSessions {
            workspace: fixture.worktree.clone(),
        })
        .await
        .unwrap()
    else {
        panic!("agent session listing")
    };
    let Reply::Session(imported) = fixture
        .client
        .call(Request::OpenAgentSession {
            workspace: fixture.worktree.clone(),
            agent,
            id: recent.sessions[0].id.clone(),
        })
        .await
        .unwrap()
    else {
        panic!("saved Chat after replay")
    };
    let replay = fixture.settled(&imported.id, 1).await;
    assert_eq!(replay.turns[0].user, "From the terminal");
    assert!(
        replay.turns[0].blocks.iter().any(|block| matches!(block,
            Block::Notice { text } if text.contains("Only a bounded portion"))),
        "CD-AGENT-SESSIONS, CC-OPERATIONS: an opened conversation says only part of its history shows"
    );
}

#[tokio::test]
async fn cd_single_owner_and_cc_operations_with_private_state() {
    let fixture = Fixture::start().await;
    fixture.assert_duplicate_refused().await;
    let session = fixture.session(None).await;
    let moved = fixture.root.path().join("other-workspace");
    std::fs::create_dir(&moved).unwrap();
    let reply = fixture
        .client
        .call(Request::Move {
            id: session.id.clone(),
            workspace: moved.clone(),
        })
        .await
        .unwrap();
    let Reply::Session(moving) = reply else {
        panic!("CC-OPERATIONS: move returns the session")
    };
    assert!(
        std::fs::canonicalize(&moving.worktree).unwrap() == std::fs::canonicalize(&moved).unwrap(),
        "CD-SESSION-WORKSPACE / CC-OPERATIONS"
    );
    assert!(
        matches!(fixture.client.call(Request::Projects { launch: None }).await.unwrap(), Reply::Projects(list)
            if list.sessions.iter().any(|row| row.id == session.id)
                && list.branches.iter().any(|branch| branch.workspace.canonicalize().ok() == moved.canonicalize().ok())),
        "CC-OPERATIONS: projects and sessions"
    );
    let target = fixture.configure_agent().await;
    let artifactize_chat_client::Target::Acp { agent, .. } = &target else {
        unreachable!()
    };
    fixture.allow(agent, &moving.worktree).await;
    let selected = target.clone();
    assert!(
        matches!(fixture.client.call(Request::Choose { id: session.id.clone(), target }).await.unwrap(), Reply::Session(saved) if saved.target == Some(selected)),
        "CC-OPERATIONS: persist the selected target"
    );
    let mut attach = fixture.client.attach(session.id.clone()).await.unwrap();
    next(&mut attach).await;
    fixture.post(&session.id, "Use the moved workspace.").await;
    observed(&mut attach, |event| {
        matches!(
            event,
            Follow::Change {
                item: Item::TurnEnded {
                    state: TurnState::Completed
                },
                ..
            }
        )
    })
    .await;
    let seen = fixture
        .observations()
        .into_iter()
        .find(|row| row["role"] == "prompt")
        .unwrap();
    assert_eq!(
        std::fs::canonicalize(seen["cwd"].as_str().unwrap()).unwrap(),
        std::fs::canonicalize(&moving.worktree).unwrap(),
        "CD-SESSION-WORKSPACE: a move affects the next native turn"
    );
    observed(
        &mut attach,
        |event| matches!(event, Follow::State { session, .. } if !session.running),
    )
    .await;
    fixture.assert_duplicate_refused().await;
    let saved = fixture.settled(&session.id, 1).await;
    assert_eq!(
        saved.turns[0].user, "Use the moved workspace.",
        "CD-SINGLE-OWNER: the original owner still serves its conversation after the duplicate attempt"
    );
    assert!(
        matches!(
            fixture
                .client
                .call(Request::Remove {
                    id: session.id.clone()
                })
                .await
                .unwrap(),
            Reply::Flag(true)
        ),
        "CC-OPERATIONS: remove session"
    );
    assert!(
        matches!(
            fixture.client.call(Request::Read { id: session.id }).await,
            Err(artifactize_chat_client::Error::Refused(_))
        ),
        "CC-OPERATIONS: daemon refuses reads of a removed session"
    );
}

/// The sessions a client lists, by title in listed order, archived ones only when asked.
async fn listed(
    fixture: &Fixture,
    with_archived: bool,
) -> Vec<(String, artifactize_chat_client::Shelf)> {
    let Reply::Sessions(sessions) = fixture
        .client
        .call(Request::Sessions {
            worktree: None,
            query: None,
            with_archived,
        })
        .await
        .unwrap()
    else {
        panic!("session catalog");
    };
    sessions
        .into_iter()
        .map(|session| (session.title, session.shelf))
        .collect()
}

async fn shelve(
    fixture: &Fixture,
    id: &artifactize_chat_client::SessionId,
    shelf: artifactize_chat_client::Shelf,
) -> artifactize_chat_client::Session {
    let Reply::Session(session) = fixture
        .client
        .call(Request::Shelve {
            id: id.clone(),
            shelf,
        })
        .await
        .unwrap()
    else {
        panic!("shelve returns the saved session");
    };
    *session
}

async fn rename(
    fixture: &Fixture,
    id: &artifactize_chat_client::SessionId,
    name: Option<&str>,
) -> artifactize_chat_client::Session {
    let Reply::Session(session) = fixture
        .client
        .call(Request::Rename {
            id: id.clone(),
            name: name.map(str::to_owned),
        })
        .await
        .unwrap()
    else {
        panic!("rename returns the saved session");
    };
    *session
}

#[tokio::test]
async fn cc_a_clients_name_wins_over_the_agents_title_until_it_is_cleared() {
    let fixture = Fixture::start().await;
    std::fs::write(fixture.worktree.join("session-state"), "").unwrap();
    let target = fixture.configure_agent().await;
    let session = fixture.session(Some(target)).await;
    let named = rename(&fixture, &session.id, Some("Release notes check")).await;
    assert_eq!(
        (named.title.as_str(), named.name.as_deref()),
        ("Release notes check", Some("Release notes check")),
        "CC-OPERATIONS: a client renames a session"
    );
    // The agent names the session at the end of each turn, the second time after the name.
    for turn in 1..=2 {
        fixture.post(&session.id, "Check the notes.").await;
        let view = fixture.settled(&session.id, turn).await;
        assert_eq!(
            view.session.title, "Release notes check",
            "CC-AGENT-STATE: the agent's title does not replace a client's name (turn {turn})"
        );
    }
    let cleared = rename(&fixture, &session.id, None).await;
    assert_eq!(
        (cleared.title.as_str(), cleared.name),
        ("Agent named title", None),
        "CC-AGENT-STATE: with its name cleared, the agent's title names the session again"
    );
    assert_eq!(
        listed(&fixture, false).await,
        [(
            "Agent named title".to_owned(),
            artifactize_chat_client::Shelf::Listed
        )]
    );
}

/// The side chats of session `id`, as a client lists them.
async fn side_chats(
    fixture: &Fixture,
    id: &artifactize_chat_client::SessionId,
) -> Vec<artifactize_chat_client::Session> {
    let Reply::Sessions(sides) = fixture
        .client
        .call(Request::SideChats { id: id.clone() })
        .await
        .unwrap()
    else {
        panic!("side chats are listed");
    };
    sides
}

#[tokio::test]
async fn cc_side_chat_starts_from_a_summary_keeps_its_turns_and_goes_with_its_session() {
    let fixture = Fixture::start().await;
    let target = fixture.configure_agent().await;
    let main = fixture.session(Some(target)).await;
    fixture.post(&main.id, "Check the release notes.").await;
    fixture.settled(&main.id, 1).await;

    // The main session's next turn waits on a permission while its side chat starts and answers.
    let mut attached = fixture.client.attach(main.id.clone()).await.unwrap();
    assert!(matches!(next(&mut attached).await, Follow::Replay { .. }));
    fixture.post(&main.id, "permission fixture").await;
    let permission = loop {
        if let Some(Block::Permission {
            permission_id,
            status: artifactize_chat_client::PermissionStatus::Pending,
            ..
        }) = changed_block(&next(&mut attached).await)
        {
            break permission_id.clone();
        }
    };
    let Reply::Session(side) = fixture
        .client
        .call(Request::CreateSide {
            id: main.id.clone(),
        })
        .await
        .unwrap()
    else {
        panic!("a side chat is created");
    };
    assert_eq!(
        (side.side_of.as_ref(), &side.worktree, &side.target),
        (Some(&main.id), &main.worktree, &main.target),
        "CC-SIDE: a side chat is its session's, on its checkout with its agent"
    );
    fixture
        .post(&side.id, "What did the notes say? side fixture")
        .await;
    let answered = fixture.settled(&side.id, 1).await;
    assert_eq!(
        answered.turns[0].state,
        TurnState::Completed,
        "CC-SIDE: a side chat answers while its session's turn waits"
    );

    // Its first message carries the session's summary as an embedded text resource.
    let sent: Vec<Value> = fixture
        .observations()
        .into_iter()
        .filter(|row| row["role"] == "prompt-blocks")
        .collect();
    let summary = &sent[0]["blocks"][1]["resource"];
    assert_eq!(
        summary["uri"],
        artifactize_chat_client::side_summary_uri(&main.id),
        "CC-SIDE: the summary names the session it summarizes"
    );
    let text = summary["text"].as_str().unwrap();
    assert!(
        text.contains("User: Check the release notes.") && text.contains("Assistant: begin."),
        "CC-SIDE: the summary is the session's conversation as a handoff summarizes it: {text}"
    );
    assert!(
        matches!(answered.turns[0].attachments.as_slice(),
            [artifactize_chat_client::ContentBlock::Resource { uri, .. }] if uri == &artifactize_chat_client::side_summary_uri(&main.id)),
        "CC-TYPED: the side chat's message keeps the summary it carried"
    );
    fixture.post(&side.id, "And the date? side fixture").await;
    fixture.settled(&side.id, 2).await;
    let later: Vec<Value> = fixture
        .observations()
        .into_iter()
        .filter(|row| row["role"] == "prompt-blocks")
        .collect();
    assert_eq!(
        later[1]["blocks"].as_array().map(Vec::len),
        Some(1),
        "CC-SIDE: only the first message carries the summary"
    );

    // Its turns stay its own, and it is listed only as its session's side chat.
    assert!(
        matches!(
            fixture
                .client
                .call(Request::Permission {
                    id: main.id.clone(),
                    request: permission,
                    choice: "yes".into(),
                })
                .await,
            Ok(Reply::Flag(true))
        ),
        "the main session's permission is still open"
    );
    let main_view = fixture.settled(&main.id, 2).await;
    assert!(
        !serde_json::to_string(&main_view.turns)
            .unwrap()
            .contains("What did the notes say?"),
        "CC-SIDE: a side chat's turns never enter its session's conversation"
    );
    assert_eq!(
        listed(&fixture, false).await.len(),
        1,
        "CC-SIDE: a side chat is not listed as a session"
    );
    let Reply::Sessions(every) = fixture
        .client
        .call(Request::Sessions {
            worktree: None,
            query: None,
            with_archived: true,
        })
        .await
        .unwrap()
    else {
        panic!("every session");
    };
    assert!(
        every
            .iter()
            .any(|session| session.id == side.id && session.side_of.as_ref() == Some(&main.id)),
        "CC-SIDE: a lookup across every session finds the side chat with its session"
    );
    assert_eq!(
        side_chats(&fixture, &main.id)
            .await
            .into_iter()
            .map(|session| session.id)
            .collect::<Vec<_>>(),
        std::slice::from_ref(&side.id),
        "CC-SIDE: a session lists its side chats"
    );
    assert!(
        matches!(
            fixture
                .client
                .call(Request::CreateSide {
                    id: side.id.clone()
                })
                .await,
            Err(artifactize_chat_client::Error::Refused(_))
        ),
        "CC-SIDE: a side chat has no side chat of its own"
    );

    // Removing the session removes its side chats.
    assert!(matches!(
        fixture
            .client
            .call(Request::Remove {
                id: main.id.clone()
            })
            .await
            .unwrap(),
        Reply::Flag(true)
    ));
    assert!(
        matches!(
            fixture.client.call(Request::Read { id: side.id }).await,
            Err(artifactize_chat_client::Error::Refused(_))
        ),
        "CC-SIDE: removing a session removes its side chats"
    );
}

#[tokio::test]
async fn cc_archive_closes_the_agent_takes_no_turn_and_unarchived_loads_it_again() {
    use artifactize_chat_client::Shelf;

    let fixture = Fixture::start().await;
    std::fs::write(fixture.worktree.join("session-lifecycle"), "").unwrap();
    let target = fixture.configure_agent().await;
    let older = fixture.session(Some(target.clone())).await;
    rename(&fixture, &older.id, Some("Older")).await;
    let session = fixture.session(Some(target)).await;
    rename(&fixture, &session.id, Some("Newer")).await;
    let lifecycle = || -> Vec<(String, u64)> {
        fixture
            .observations()
            .into_iter()
            .filter(|row| row["role"] == "lifecycle")
            .map(|row| {
                (
                    row["method"].as_str().unwrap().to_owned(),
                    row["pid"].as_u64().unwrap(),
                )
            })
            .collect()
    };

    // Pinned first, ahead of a newer session; unpinned, the list goes by age again.
    let pinned = shelve(&fixture, &older.id, Shelf::Pinned).await;
    assert_eq!(
        pinned.shelf,
        Shelf::Pinned,
        "CC-OPERATIONS: a client pins a session"
    );
    assert_eq!(
        listed(&fixture, false).await,
        [
            ("Older".to_owned(), Shelf::Pinned),
            ("Newer".to_owned(), Shelf::Listed)
        ],
        "CC-OPERATIONS: a pinned session is listed first"
    );
    shelve(&fixture, &older.id, Shelf::Listed).await;
    assert_eq!(
        listed(&fixture, false).await,
        [
            ("Newer".to_owned(), Shelf::Listed),
            ("Older".to_owned(), Shelf::Listed)
        ],
        "CC-OPERATIONS: a client unpins a session"
    );

    fixture.post(&session.id, "Plan the release.").await;
    fixture.settled(&session.id, 1).await;
    let opened = lifecycle();
    assert_eq!(
        opened
            .iter()
            .map(|(method, _)| method.as_str())
            .collect::<Vec<_>>(),
        ["session/new"]
    );
    let agent = opened[0].1 as u32;
    assert!(support::running(agent), "the agent stays between turns");

    let archived = shelve(&fixture, &session.id, Shelf::Archived).await;
    assert_eq!(
        archived.shelf,
        Shelf::Archived,
        "CC-OPERATIONS: a client archives a session"
    );
    support::wait_for(|| (!support::running(agent)).then_some(())).await;
    assert_eq!(
        lifecycle()
            .iter()
            .map(|(method, _)| method.as_str())
            .collect::<Vec<_>>(),
        ["session/new", "session/close"],
        "CC-ARCHIVE: archiving closes the agent's session before its process ends"
    );
    assert_eq!(
        listed(&fixture, false).await,
        [("Older".to_owned(), Shelf::Listed)],
        "CC-OPERATIONS: an archived session is not listed unless a client asks"
    );
    assert_eq!(
        listed(&fixture, true).await,
        [
            ("Newer".to_owned(), Shelf::Archived),
            ("Older".to_owned(), Shelf::Listed)
        ],
        "CC-OPERATIONS: asked, the listing includes archived sessions"
    );
    let refused = fixture
        .client
        .call(Request::Send {
            id: session.id.clone(),
            text: "One more thing.".into(),
            target: None,
            attachments: Vec::new(),
        })
        .await;
    assert!(
        matches!(refused, Err(artifactize_chat_client::Error::Refused(_))),
        "CC-ARCHIVE: an archived session takes no turn"
    );
    assert_eq!(fixture.settled(&session.id, 1).await.turns.len(), 1);

    let unarchived = shelve(&fixture, &session.id, Shelf::Listed).await;
    assert_eq!(
        unarchived.shelf,
        Shelf::Listed,
        "CC-OPERATIONS: a client unarchives a session"
    );
    fixture.post(&session.id, "Continue the plan.").await;
    let view = fixture.settled(&session.id, 2).await;
    assert_eq!(view.turns[1].user, "Continue the plan.");
    let continued = lifecycle();
    assert_eq!(
        continued
            .iter()
            .map(|(method, _)| method.as_str())
            .collect::<Vec<_>>(),
        ["session/new", "session/close", "session/load"],
        "CC-ARCHIVE: the next turn loads the agent's session again"
    );
    assert_ne!(continued[2].1 as u32, agent, "in a new agent process");
    let named: Vec<_> = fixture
        .observations()
        .into_iter()
        .filter(|row| row["role"] == "lifecycle" && row["method"] != "session/new")
        .map(|row| row["sessionId"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(
        named,
        [Some("fixture".to_owned()), Some("fixture".to_owned())],
        "CC-ARCHIVE: unarchived, the turn loads the agent session that archiving closed"
    );

    // Removing asks nothing of the agent: ACP cannot delete its record.
    let before = fixture.observations().len();
    assert!(matches!(
        fixture
            .client
            .call(Request::Remove {
                id: session.id.clone()
            })
            .await
            .unwrap(),
        Reply::Flag(true)
    ));
    let asked: Vec<_> = fixture
        .observations()
        .into_iter()
        .skip(before)
        .filter(|row| row["role"] == "peer-received" || row["role"] == "lifecycle")
        .filter(|row| row["method"].as_str() != Some("session/close"))
        .collect();
    assert!(
        asked.is_empty(),
        "CC-ARCHIVE: removing a session sends the agent no request: {asked:?}"
    );
    assert_eq!(
        listed(&fixture, true).await,
        [("Older".to_owned(), Shelf::Listed)]
    );
}

#[tokio::test]
async fn cd_survives_clients_and_stays_alive_until_a_detached_turn_finishes() {
    let fixture = Fixture::start().await;
    let target = fixture.configure_agent().await;
    let session = fixture.session(Some(target)).await;
    let daemon = fixture.daemon.id().unwrap();
    detached_turn(
        &fixture.client,
        fixture.root.path(),
        &fixture.observations,
        &session.id,
        async || {
            // No fixture clock exists for the public daemon. Keep the peer at its gate
            // through the normal three-minute daemon idle interval plus a polling margin.
            // Do not reconnect to Chat to check liveness; only inspect the original PID.
            const IDLE_DEADLINE_WITH_MARGIN: std::time::Duration = std::time::Duration::from_secs(190);
            tokio::time::sleep(IDLE_DEADLINE_WITH_MARGIN).await;
            assert!(support::running(daemon), "CD-LIFECYCLE: the original daemon is alive past its idle deadline with a detached active turn");
        },
    )
    .await;
}

async fn detached_turn(
    client: &artifactize_chat_client::Client,
    root: &std::path::Path,
    observations: &std::path::Path,
    id: &artifactize_chat_client::SessionId,
    before_release: impl AsyncFnOnce(),
) {
    let mut attached = client.attach(id.clone()).await.unwrap();
    assert!(
        matches!(next(&mut attached).await, Follow::Replay { .. }),
        "CC-ATTACH: establish a subscriber before starting the detached turn"
    );
    let sent = client
        .call(Request::Send {
            id: id.clone(),
            text: "disconnected fixture".into(),
            target: None,
            attachments: Vec::new(),
        })
        .await
        .unwrap();
    assert!(
        matches!(sent, Reply::Accepted),
        "CD-SURVIVES-CLIENTS: start the turn before disconnecting"
    );
    observed(&mut attached, |event| matches!(event, Follow::Change { item: Item::User { text, .. }, .. } if text == "disconnected fixture")).await;
    let saw = |role| {
        support::Observations::read(observations)
            .into_iter()
            .find(|row| row["role"] == role)
    };
    support::wait_for(|| saw("waiting-for-gate")).await;
    drop(attached);
    let gate = root.join("release-agent");
    std::fs::write(
        gate.with_extension("disconnected"),
        "progress with no clients",
    )
    .unwrap();
    // The agent received a reply to a request sent after its live update on the
    // same ACP stream. The final gate stays closed, and no Chat client reconnects.
    support::wait_for(|| saw("detached-progress-reply")).await;
    before_release().await;
    std::fs::write(gate, "allow the detached turn to end").unwrap();
    support::wait_for(|| saw("finished-detached")).await;
    let saved = support::settled(client, id, 1).await;
    let turn = &saved.turns[0];
    assert_eq!(
        turn.state,
        TurnState::Completed,
        "CD-SURVIVES-CLIENTS / CD-LIFECYCLE: the detached turn completed"
    );
    assert!(
        turn.blocks.iter().any(|block| matches!(block, Block::Tool { title: Some(title), .. } if title == "detached-progress-0")),
        "CD-SURVIVES-CLIENTS: the update before release remains in the conversation"
    );
    assert!(
        turn.blocks.iter().any(|block| matches!(block, Block::Text { text } if text.contains("progress after every client disconnected"))),
        "CD-SURVIVES-CLIENTS: the conversation also includes the end of the detached turn"
    );
}

fn direct_target() -> artifactize_chat_client::Target {
    artifactize_chat_client::Target::Direct {
        backend: serde_json::from_value(serde_json::json!({"kind":"builtin","provider":"gemini"}))
            .unwrap(),
        model: "gemini-2.5-flash".parse().unwrap(),
        effort: None,
    }
}

#[tokio::test]
async fn cd_direct_turn_continues_detached_and_retains_partial_output_after_a_crash() {
    let provider = support::provider::Provider::start_for_store_audit().await;
    let configure = |command: &mut tokio::process::Command| {
        command.env("ARTIFACTIZE_GEMINI_BASE_URL", &provider.endpoint);
    };
    let mut fixture = Fixture::start_for(Some(&provider.endpoint)).await;
    let session = fixture.session(Some(direct_target())).await;
    let detached = "detached held direct turn";
    let interrupted = "interrupted held direct turn";
    let follow_up = "explicit direct follow-up";
    let progress = |turn: &artifactize_chat_client::Turn, marker: &str| {
        turn.blocks
            .iter()
            .any(|block| matches!(block, Block::Text { text } if text.contains(marker)))
    };
    for (turn_number, prompt, crash) in [(1, detached, false), (2, interrupted, true)] {
        let mut stream = fixture.client.attach(session.id.clone()).await.unwrap();
        next(&mut stream).await;
        fixture.post(&session.id, prompt).await;
        let mut partial = String::new();
        while !partial.contains("visible direct progress.") {
            if let Follow::Change {
                item: Item::TextDelta { text, .. },
                ..
            } = next(&mut stream).await
            {
                partial.push_str(&text);
            }
        }
        if crash {
            // Live delivery and persistence are separate observations. Read the daemon's
            // saved view while the provider is still holding this turn open.
            support::wait_for_view(&fixture.client, &session.id, |view| {
                view.session.running
                    && view.turns.get(turn_number - 1).is_some_and(|turn| {
                        turn.user == prompt && progress(turn, "visible direct progress.")
                    })
            })
            .await;
        }
        drop(stream);
        if crash {
            fixture.daemon.kill().await.unwrap();
            provider.release();
            fixture.start_again_with(configure).await;
        } else {
            provider.release();
            provider.detached_response_read().await;
        }
        let view = fixture.settled(&session.id, turn_number).await;
        let turn = view.turns.last().unwrap();
        assert_eq!(turn.user, prompt);
        assert!(
            progress(turn, "visible direct progress."),
            "CD-RECOVERY / CD-SURVIVES-CLIENTS: the provider's partial output remains in the conversation"
        );
        if crash {
            assert_eq!(turn.state, TurnState::Interrupted, "CD-RECOVERY / CC-TYPED");
        } else {
            assert_eq!(
                turn.state,
                TurnState::Completed,
                "CD-SURVIVES-CLIENTS / CD-LIFECYCLE"
            );
            assert!(
                progress(turn, "Chat fixture reply"),
                "CD-SURVIVES-CLIENTS: output after disconnect is also saved"
            );
        }
    }
    fixture.post(&session.id, follow_up).await;
    let view = fixture.settled(&session.id, 3).await;
    assert_eq!(view.turns.len(), 3);
    assert_eq!(view.turns[1].state, TurnState::Interrupted);
    assert_eq!(view.turns[2].state, TurnState::Completed);
    assert_eq!(
        provider.prompts(),
        [detached, interrupted, follow_up],
        "CD-RECOVERY: restart did not resume or re-send the old direct provider request"
    );
}

/// The exit code of the tool call `id` in `turn`, and its content: each item's kind, a diff with
/// its path.
use artifactize_chat_client::{ContentBlock, Link, ToolContent, ToolDiff, ToolStatus};

fn reported_content() -> [ContentBlock; 3] {
    [
        ContentBlock::Image {
            mime_type: "image/png".into(),
            data: Some("aW1n".into()),
            uri: None,
        },
        ContentBlock::ResourceLink(Link {
            uri: "https://example.com/guide".into(),
            label: Some("guide".into()),
        }),
        ContentBlock::Resource {
            uri: "file:///notes.md".into(),
            mime_type: Some("text/markdown".into()),
            text: Some("notes".into()),
            blob: None,
            truncated: false,
        },
    ]
}

fn message_content(turn: &artifactize_chat_client::Turn) -> Vec<ContentBlock> {
    turn.blocks
        .iter()
        .filter_map(|block| match block {
            Block::Content { content } => Some(content.clone()),
            _ => None,
        })
        .collect()
}

fn reported_tool_content() -> [ToolContent; 3] {
    reported_content().map(|content| ToolContent::Content { content })
}

fn reported_diffs() -> [ToolContent; 2] {
    [("a.rs", "a", "b"), ("b.rs", "c", "d")].map(|(path, old, new)| {
        ToolContent::Diff(ToolDiff {
            path: path.into(),
            old_text: Some(old.into()),
            new_text: new.into(),
            truncated: false,
        })
    })
}

const COMMAND_PREFIX: &str = "testing the sample before continuing: ";
const COMMAND_OUTPUT: &str = "testing the sample before continuing: [REDACTED] failed\n";

fn command_terminal() -> ToolContent {
    ToolContent::Terminal {
        terminal_id: "command".into(),
        output: COMMAND_OUTPUT.into(),
        truncated: false,
    }
}

fn tool<'a>(turn: &'a artifactize_chat_client::Turn, id: &str) -> (Option<i32>, &'a [ToolContent]) {
    let Some(Block::Tool {
        result, content, ..
    }) = turn
        .blocks
        .iter()
        .find(|block| matches!(block, Block::Tool { call_id: Some(call), .. } if call == id))
    else {
        panic!("CD-TOOL-REPORTS: the tool call {id} shows");
    };
    (result.as_ref().and_then(|result| result.exit_code), content)
}

/// CC-TYPED, CD-SCRUBBED: a message's images, files and links reach the agent whole and in
/// order, a file's secret redacted; the message shows them live and when the conversation is read
/// again; the agent's message content shows in its place, and two of its messages stay two.
#[tokio::test]
async fn cc_attachments_reach_the_agent_and_every_message_shows_them() {
    use artifactize_chat_client::ContentBlock;
    use base64::Engine as _;
    let fixture = Fixture::start().await;
    let target = fixture.configure_agent().await;
    let session = fixture.session(Some(target)).await;
    let mut attached = fixture.client.attach(session.id.clone()).await.unwrap();
    let Follow::Replay { cursor, view } = next(&mut attached).await else {
        panic!("initial replay")
    };
    assert!(view.turns.is_empty());
    let send = |text: &str, attachments: Vec<ContentBlock>| Request::Send {
        id: session.id.clone(),
        text: text.into(),
        target: None,
        attachments,
    };

    // Media cannot be redacted: one whose bytes hold a managed secret is refused, never sent.
    let hidden =
        base64::engine::general_purpose::STANDARD.encode(format!("PNG {}", support::AGENT_SECRET));
    let refused = fixture
        .client
        .call(send(
            "Rejected secret image canary",
            vec![ContentBlock::Image {
                mime_type: "image/png".into(),
                data: Some(hidden),
                uri: None,
            }],
        ))
        .await;
    assert!(
        matches!(&refused, Err(artifactize_chat_client::Error::Refused(reason)) if reason.contains("secret")),
        "media holding a secret is refused"
    );

    let mut after_refusal = fixture.client.attach(session.id.clone()).await.unwrap();
    let Follow::Replay {
        cursor: after,
        view,
    } = next(&mut after_refusal).await
    else {
        panic!("replay after refusal")
    };
    assert!(
        view.turns.is_empty(),
        "CD-ATTACHMENTS: the rejected message is not recorded"
    );
    assert_eq!(
        after, cursor,
        "CD-ATTACHMENTS: rejection did not append a transcript change"
    );
    let image = ContentBlock::Image {
        mime_type: "image/png".into(),
        data: Some("aW1n".into()),
        uri: None,
    };
    let file = ContentBlock::Resource {
        uri: "notes.txt".into(),
        mime_type: Some("text/plain".into()),
        text: Some(format!("token = {}\n", support::AGENT_SECRET)),
        blob: None,
        truncated: false,
    };
    let link = ContentBlock::ResourceLink(artifactize_chat_client::Link {
        uri: "https://example.com/spec".into(),
        label: None,
    });
    assert!(matches!(
        fixture
            .client
            .call(send(
                "attachments fixture",
                vec![image.clone(), file, link.clone()]
            ))
            .await
            .unwrap(),
        Reply::Accepted
    ));
    let (user_sequence, attachments) = loop {
        match next(&mut attached).await {
            Follow::Change {
                sequence,
                turn,
                item: Item::User { text, attachments },
            } => {
                assert_eq!(turn, 1);
                assert_eq!(
                    text, "attachments fixture",
                    "CD-ATTACHMENTS: the first live user item is the accepted message, not the rejected one"
                );
                break (sequence, attachments);
            }
            Follow::Change { .. } => panic!(
                "CD-ATTACHMENTS: unexpected transcript change before the accepted user message"
            ),
            _ => {}
        }
    };
    assert!(user_sequence > cursor);
    let mut live_content = Vec::new();
    loop {
        let event = next(&mut attached).await;
        if let Some(Block::Content { content }) = changed_block(&event) {
            live_content.push(content.clone());
        }
        if matches!(
            event,
            Follow::Change {
                item: Item::TurnEnded { .. },
                ..
            }
        ) {
            break;
        }
    }
    assert_eq!(
        live_content,
        reported_content(),
        "the live stream keeps every assistant payload in order"
    );

    let view = fixture.settled(&session.id, 1).await;
    support::scrubbed(&serde_json::to_string(&view).unwrap());
    let turn = &view.turns[0];
    let [
        shown_image,
        ContentBlock::Resource {
            text: Some(text), ..
        },
        shown_link,
    ] = turn.attachments.as_slice()
    else {
        panic!("the attachments are kept in order: {:?}", turn.attachments);
    };
    assert_eq!((shown_image, shown_link), (&image, &link));
    assert_eq!(text, "token = [REDACTED]\n");
    assert_eq!(
        attachments, turn.attachments,
        "live user attachments carry the saved, scrubbed payloads"
    );
    assert_eq!(message_content(turn), reported_content());
    let shape: Vec<_> = turn
        .blocks
        .iter()
        .map(|block| match block {
            Block::Text { text } => format!("text: {text}"),
            Block::Content { content } => format!(
                "content: {}",
                serde_json::to_value(content).unwrap()["type"]
            ),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(
        shape[..5],
        [
            "text: begin. First message. ",
            "content: \"image\"",
            "text: Second message. ",
            "content: \"resource_link\"",
            "content: \"resource\"",
        ],
        "the agent's image, link and file in their places, and its two messages apart"
    );

    let sent: Vec<Value> = fixture
        .observations()
        .into_iter()
        .filter(|row| row["role"] == "prompt-blocks")
        .collect();
    assert_eq!(sent.len(), 1, "only the accepted message reached the agent");
    let prompts = fixture
        .observations()
        .into_iter()
        .filter(|row| row["role"] == "prompt")
        .collect::<Vec<_>>();
    assert_eq!(
        prompts.len(),
        1,
        "CD-ATTACHMENTS: no rejected prompt reached the agent even without its attachment"
    );
    let blocks = &sent[0]["blocks"];
    assert_eq!(
        blocks[1],
        serde_json::json!({"type":"image", "mimeType":"image/png", "data":"aW1n"})
    );
    assert_eq!(blocks[2]["resource"]["uri"], "notes.txt");
    assert!(
        blocks[2]["resource"]["text"]
            .as_str()
            .unwrap()
            .starts_with("token = ")
    );
    assert_eq!(
        blocks[3],
        serde_json::json!({"type":"resource_link", "uri":"https://example.com/spec", "name":"https://example.com/spec"})
    );
    support::scrubbed(&blocks.to_string());
}

/// The boundary values are independent expectations for ACP-PROMPT-CONTENT.
const ACP_ATTACHMENT_COUNT: usize = 10;
const ACP_BASE64_BYTES: usize = 4 * 1024 * 1024;
const ACP_FILE_TEXT_BYTES: usize = 256 * 1024;

#[tokio::test]
async fn cd_attachments_respect_acp_count_size_and_capabilities() {
    use artifactize_chat_client::Error;

    let fixture = Fixture::start().await;
    let target = fixture.configure_agent().await;
    let session = fixture.session(Some(target.clone())).await;
    let image = |data| ContentBlock::Image {
        mime_type: "image/png".into(),
        data: Some(data),
        uri: None,
    };
    let file = |text| ContentBlock::Resource {
        uri: "notes.txt".into(),
        mime_type: Some("text/plain".into()),
        text: Some(text),
        blob: None,
        truncated: false,
    };
    let link = || {
        ContentBlock::ResourceLink(Link {
            uri: "https://example.com/count".into(),
            label: None,
        })
    };
    let send = |id: artifactize_chat_client::SessionId, attachments| {
        fixture.client.call(Request::Send {
            id,
            text: "attachments fixture".into(),
            target: None,
            attachments,
        })
    };
    for (label, attachments) in [
        ("too many links", vec![link(); ACP_ATTACHMENT_COUNT + 1]),
        (
            "too many media bytes in total",
            vec![image("A".repeat(ACP_BASE64_BYTES)), image("AAAA".into())],
        ),
        (
            "too much file text in total",
            vec![file("x".repeat(ACP_FILE_TEXT_BYTES)), file("x".into())],
        ),
    ] {
        let response = send(session.id.clone(), attachments).await;
        assert!(
            matches!(response, Err(Error::Refused(_))),
            "CD-ATTACHMENTS: {label}"
        );
        assert!(read(&fixture, &session.id).await.turns.is_empty());
    }
    assert!(matches!(
        send(session.id.clone(), vec![link(); ACP_ATTACHMENT_COUNT]).await,
        Ok(Reply::Accepted)
    ));
    fixture.settled(&session.id, 1).await;

    let text_only = fixture.root.path().join("text-only-worktree");
    std::fs::create_dir(&text_only).unwrap();
    std::fs::write(text_only.join("native-text-only"), "").unwrap();
    let artifactize_chat_client::Target::Acp { agent, .. } = &target else {
        unreachable!()
    };
    fixture.allow(agent, &text_only).await;
    let Reply::Session(text_session) = fixture
        .client
        .call(Request::Create {
            workspace: text_only,
            target: Some(target),
            branch: None,
        })
        .await
        .unwrap()
    else {
        panic!("text-only ACP session")
    };
    let mut accepted = 0;
    let binary = ContentBlock::Resource {
        uri: "archive.bin".into(),
        mime_type: Some("application/octet-stream".into()),
        text: None,
        blob: Some("Ymlu".into()),
        truncated: false,
    };
    for unsupported in [image("aW1n".into()), binary] {
        match send(text_session.id.clone(), vec![unsupported]).await {
            Err(Error::Refused(reason)) if reason.contains("does not accept") => {}
            Ok(Reply::Accepted) => {
                accepted += 1;
                let view = fixture.settled(&text_session.id, accepted).await;
                assert!(
                    matches!(&view.turns[accepted - 1].state, TurnState::Failed { message }
                    if message.contains("does not accept")),
                    "CD-ATTACHMENTS: unsupported content failed: {:?}",
                    view.turns[accepted - 1].state
                );
            }
            Ok(reply) => panic!("CD-ATTACHMENTS: unexpected reply {}", as_value!(reply)),
            Err(error) => panic!("CD-ATTACHMENTS: unexpected refusal {error}"),
        }
    }
    assert!(
        matches!(
            send(text_session.id.clone(), vec![link()]).await,
            Ok(Reply::Accepted)
        ),
        "an ACP agent need not advertise links"
    );
    fixture.settled(&text_session.id, accepted + 1).await;
    let text_file = file("Independent fallback file body".into());
    assert!(matches!(
        send(text_session.id.clone(), vec![text_file.clone()]).await,
        Ok(Reply::Accepted)
    ));
    let view = fixture.settled(&text_session.id, accepted + 2).await;
    assert_eq!(view.turns.last().unwrap().state, TurnState::Completed);
    assert_eq!(
        view.turns.last().unwrap().attachments,
        [text_file],
        "CD-ATTACHMENTS: the typed file remains in Chat even when the peer only accepts text"
    );
    let delivered = fixture
        .observations()
        .into_iter()
        .filter(|row| row["role"] == "prompt-blocks")
        .collect::<Vec<_>>();
    assert_eq!(
        delivered.len(),
        3,
        "only the three legal prompts reach the peer"
    );
    assert_eq!(
        delivered[0]["blocks"].as_array().unwrap().len(),
        ACP_ATTACHMENT_COUNT + 1
    );
    assert_eq!(
        delivered[1]["blocks"][1]["uri"],
        "https://example.com/count"
    );
    assert_eq!(delivered[1]["blocks"].as_array().unwrap().len(), 2);
    let fallback = delivered[2]["blocks"].as_array().unwrap();
    assert!(
        fallback.iter().all(|block| block["type"] == "text"),
        "CD-ATTACHMENTS: no embedded resource crosses to the text-only peer"
    );
    assert!(
        fallback.iter().any(|block| block["text"]
            .as_str()
            .is_some_and(|text| text.contains("notes.txt")
                && text.contains("Independent fallback file body"))),
        "CD-ATTACHMENTS: the plain-text fallback includes both the file source and its body"
    );
}

async fn read(
    fixture: &Fixture,
    id: &artifactize_chat_client::SessionId,
) -> artifactize_chat_client::View {
    let Reply::View(view) = fixture
        .client
        .call(Request::Read { id: id.clone() })
        .await
        .unwrap()
    else {
        panic!("read the conversation")
    };
    *view
}

/// CD-ATTACHMENTS: a direct model takes text only.
#[tokio::test]
async fn cd_attachments_never_reach_a_direct_model() {
    use artifactize_chat_client::{ContentBlock, Error, Link};
    let link = || {
        vec![ContentBlock::ResourceLink(Link {
            uri: "https://example.com/spec".into(),
            label: None,
        })]
    };

    let provider = support::provider::Provider::start_for_store_audit().await;
    let fixture = Fixture::start_for(Some(&provider.endpoint)).await;
    let session = fixture.session(Some(direct_target())).await;
    let refused = fixture
        .client
        .call(Request::Send {
            id: session.id.clone(),
            text: "Read this".into(),
            target: None,
            attachments: link(),
        })
        .await;
    assert!(
        matches!(&refused, Err(Error::Refused(reason)) if reason.contains("agent")),
        "a direct model's message carries text only"
    );
    assert!(read(&fixture, &session.id).await.turns.is_empty());
    fixture.post(&session.id, "direct text still goes").await;
    assert_eq!(
        fixture.settled(&session.id, 1).await.turns[0].state,
        TurnState::Completed
    );
    let prompts = provider.prompts();
    assert_eq!(
        prompts.len(),
        1,
        "only the accepted text message reaches the direct model"
    );
    assert!(prompts[0].ends_with("direct text still goes"));
}

#[tokio::test]
async fn cd_tool_reports_keep_what_an_agent_reported_about_its_tool_calls() {
    let fixture = Fixture::start().await;
    let target = fixture.configure_agent().await;
    let session = fixture.session(Some(target)).await;
    let mut attached = fixture.client.attach(session.id.clone()).await.unwrap();
    next(&mut attached).await;
    fixture.post(&session.id, "tool reports fixture").await;
    let mut live = Vec::new();
    let gate = fixture.root.path().join("release-agent");
    let mut written = String::new();
    let mut exited = false;
    let (permission, call_id, permission_content) = loop {
        let event = next(&mut attached).await;
        match changed_block(&event) {
            Some(Block::Tool {
                call_id: Some(id),
                content,
                result,
                status,
                ..
            }) if id == "command" => {
                for item in content {
                    if let ToolContent::Terminal { output, .. } = item {
                        written.push_str(output);
                    }
                }
                if *status == ToolStatus::Running && result.is_none() {
                    if written.starts_with(COMMAND_PREFIX) {
                        std::fs::write(gate.with_extension("command-output"), "").unwrap();
                    }
                    if written == COMMAND_OUTPUT {
                        std::fs::write(gate.with_extension("command-exit"), "").unwrap();
                    }
                }
                if result.as_ref().and_then(|r| r.exit_code) == Some(2) {
                    assert_eq!(*status, ToolStatus::Failed);
                    exited = true;
                }
            }
            Some(block @ Block::Tool { .. }) => live.push(block.clone()),
            Some(Block::Permission {
                permission_id,
                call_id,
                content,
                ..
            }) => {
                break (permission_id.clone(), call_id.clone(), content.clone());
            }
            _ => {}
        }
    };
    assert_eq!(
        written, COMMAND_OUTPUT,
        "CD-TOOL-REPORTS: both chunks appeared before command exit"
    );
    assert!(
        exited,
        "CD-TOOL-REPORTS: the exit code and failed state reached the live client"
    );
    assert_eq!(call_id.as_deref(), Some("edit"));
    assert_eq!(
        permission_content,
        reported_diffs()[..1],
        "CD-TOOL-REPORTS: permission shows the reported tool content"
    );
    let live_content = |id: &str| {
        live.iter()
            .flat_map(|block| match block {
                Block::Tool {
                    call_id: Some(call),
                    content,
                    ..
                } if call == id => content.as_slice(),
                _ => &[],
            })
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(live_content("edit"), reported_diffs());
    assert_eq!(live_content("media"), reported_tool_content());
    assert!(matches!(
        fixture
            .client
            .call(Request::Permission {
                id: session.id.clone(),
                request: permission,
                choice: "yes".into(),
            })
            .await,
        Ok(Reply::Flag(true))
    ));
    observed(&mut attached, |event| {
        matches!(changed_block(event), Some(Block::Tool { call_id: Some(id), content, .. })
            if id == "unannounced" && !content.is_empty())
    })
    .await;
    let view = fixture.settled(&session.id, 1).await;
    support::scrubbed(&serde_json::to_string(&view).unwrap());
    let turn = &view.turns[0];
    assert!(turn.blocks.iter().any(|block| matches!(block, Block::Tool {
        call_id: Some(id), status: ToolStatus::Failed, ..
    } if id == "command")));
    assert_eq!(
        tool(turn, "command"),
        (Some(2), [command_terminal()].as_slice())
    );
    assert_eq!(tool(turn, "media").1, reported_tool_content());
    assert!(
        tool(turn, "edit").1.is_empty(),
        "CD-TOOL-REPORTS: a result the agent cleared is gone"
    );
    assert_eq!(
        tool(turn, "unannounced").1,
        [ToolContent::Content {
            content: ContentBlock::Text {
                text: "reported late".into(),
                truncated: false
            },
        }],
        "CD-TOOL-REPORTS: an unannounced call retains its content"
    );
    assert!(
        turn.blocks.iter().any(
            |block| matches!(block, Block::Permission { call_id: Some(id), content, .. }
        if id == "edit" && content == &permission_content)
        ),
        "CD-TOOL-REPORTS: the saved permission retains the tool content"
    );
    let disclosed = turn
        .blocks
        .iter()
        .find_map(|block| match block {
            Block::Permission {
                call_id: Some(id),
                options,
                ..
            } if id == "edit" => Some(
                options
                    .iter()
                    .map(|option| (option.option_id.as_str(), option.persists_in_agent_settings))
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .expect("the saved permission");
    assert_eq!(
        disclosed,
        [
            ("yes", false),
            ("always", true),
            ("no", false),
            ("never", true)
        ],
        "CC-TYPED: only an always option says the agent may save it in its settings"
    );
}

/// CC-TYPED: a permission that leaves plan mode keeps its standard `switch_mode` kind, the plan
/// the agent shows with it and the agent's own options, live and when read again, with the plan
/// steps before it; the option a client chooses is the agent's.
#[tokio::test]
async fn cc_plan_approval_keeps_its_kind_plan_and_options() {
    use artifactize_chat_client::{ContentBlock, PermissionOptionKind, ToolContent, ToolKind};
    let fixture = Fixture::start().await;
    let target = fixture.configure_agent().await;
    let session = fixture.session(Some(target)).await;
    let mut attached = fixture.client.attach(session.id.clone()).await.unwrap();
    next(&mut attached).await;
    fixture.post(&session.id, "plan approval fixture").await;
    let plan = vec![ToolContent::Content {
        content: ContentBlock::Text {
            text: "1. Edit `src/a.rs`".into(),
            truncated: false,
        },
    }];
    let permission = loop {
        if let Some(Block::Permission {
            permission_id,
            tool_kind,
            content,
            options,
            call_id,
            ..
        }) = changed_block(&next(&mut attached).await)
        {
            assert_eq!(
                *tool_kind,
                ToolKind::SwitchMode,
                "CC-TYPED: the kind is kept"
            );
            assert_eq!(content, &plan, "CC-TYPED: the plan the agent shows");
            assert_eq!(call_id.as_deref(), Some("leave-plan"));
            assert_eq!(
                options
                    .iter()
                    .map(|option| (option.option_id.as_str(), option.kind))
                    .collect::<Vec<_>>(),
                [
                    ("approve", PermissionOptionKind::AllowOnce),
                    ("reject", PermissionOptionKind::RejectOnce)
                ],
                "CC-TYPED: the agent's own options"
            );
            break permission_id.clone();
        }
    };
    assert!(matches!(
        fixture
            .client
            .call(Request::Permission {
                id: session.id.clone(),
                request: permission,
                choice: "approve".into(),
            })
            .await,
        Ok(Reply::Flag(true))
    ));
    let view = fixture.settled(&session.id, 1).await;
    let blocks = &view.turns[0].blocks;
    let plan_at = blocks
        .iter()
        .position(
            |block| matches!(block, Block::Plan { steps } if steps[0].content == "Edit src/a.rs"),
        )
        .expect("CC-TYPED: the plan steps are kept");
    let asked_at = blocks
        .iter()
        .position(|block| {
            matches!(block, Block::Permission { tool_kind: ToolKind::SwitchMode, content, selected_option_id, .. }
                if content == &plan && selected_option_id.as_deref() == Some("approve"))
        })
        .expect("CC-TYPED: the saved request keeps its kind, plan and choice");
    assert!(
        plan_at < asked_at,
        "CC-TYPED: the plan comes before the request"
    );
    assert!(blocks.iter().any(|block| matches!(block, Block::Tool {
        call_id: Some(id), tool_kind: ToolKind::SwitchMode, ..
    } if id == "leave-plan")));
}

#[tokio::test]
async fn cd_permission_once_the_first_answer_wins_and_only_it_reaches_the_agent() {
    let fixture = Fixture::start().await;
    let target = fixture.configure_agent().await;
    let other = artifactize_chat_client::Client::local(fixture.state.clone());
    for answers in [
        PermissionAnswers::YesFirst,
        PermissionAnswers::NoFirst,
        PermissionAnswers::Concurrent,
    ] {
        check_permission_answers(&fixture, target.clone(), &other, answers).await;
    }
}

enum PermissionAnswers {
    YesFirst,
    NoFirst,
    Concurrent,
}

async fn check_permission_answers(
    fixture: &Fixture,
    target: artifactize_chat_client::Target,
    other: &artifactize_chat_client::Client,
    answers: PermissionAnswers,
) {
    let previous_responses = fixture
        .observations()
        .into_iter()
        .filter(|row| row["role"] == "permission-response")
        .count();
    let session = fixture.session(Some(target)).await;
    let mut attached = fixture.client.attach(session.id.clone()).await.unwrap();
    next(&mut attached).await;
    let prompt = "gated permission fixture";
    fixture.post(&session.id, prompt).await;
    let mut prefix = Vec::new();
    let mut answer = String::new();
    let permission = loop {
        let event = next(&mut attached).await;
        match &event {
            Follow::Change {
                item: Item::User { text, .. },
                ..
            } if text == prompt => prefix.push("user"),
            Follow::Change {
                item: Item::TextDelta { text, .. },
                ..
            } => {
                if answer.is_empty() {
                    prefix.push("answer");
                }
                answer.push_str(text);
            }
            _ => match changed_block(&event) {
                Some(Block::Plan { .. }) => prefix.push("plan"),
                Some(Block::Permission { permission_id, .. }) => break permission_id.clone(),
                _ => {}
            },
        }
    };
    assert!(answer.contains("begin."));
    assert_eq!(
        prefix,
        ["user", "answer", "plan"],
        "CC-TYPED: separate plans and permission cards follow the user message"
    );
    observed(&mut attached, |event| matches!(event, Follow::State { session, .. } if session.running && session.waiting_permission)).await;
    let mut other_view = other.attach(session.id.clone()).await.unwrap();
    assert!(
        matches!(next(&mut other_view).await, Follow::Replay { view, .. } if view.session.running && view.session.waiting_permission)
    );
    let response = |choice: &str| Request::Permission {
        id: session.id.clone(),
        request: permission.clone(),
        choice: choice.into(),
    };
    // Both clients saw the same open request. In the ordered cases the acknowledgment
    // proves which reached the daemon first. For the race, poll both calls together.
    let yes = fixture.client.call(response("yes"));
    let no = other.call(response("no"));
    let (yes, no) = tokio::time::timeout(LIMIT, async {
        match answers {
            PermissionAnswers::YesFirst => (yes.await, no.await),
            PermissionAnswers::NoFirst => {
                let no = no.await;
                (yes.await, no)
            }
            PermissionAnswers::Concurrent => tokio::join!(yes, no),
        }
    })
    .await
    .expect("daemon acknowledges both permission answers");
    let winner = match (&yes, &no) {
        (Ok(Reply::Flag(true)), refused) if refused_permission(refused) => "yes",
        (refused, Ok(Reply::Flag(true))) if refused_permission(refused) => "no",
        _ => panic!(
            "CD-PERMISSION-ONCE: exactly one answer is accepted: yes={:?}, no={:?}",
            yes.as_ref().map(|reply| as_value!(reply)),
            no.as_ref().map(|reply| as_value!(reply)),
        ),
    };
    match answers {
        PermissionAnswers::YesFirst => assert_eq!(winner, "yes"),
        PermissionAnswers::NoFirst => assert_eq!(winner, "no"),
        PermissionAnswers::Concurrent => {}
    }
    // Hold the agent until both replies so the losing answer is refused while the turn
    // is still active, not just because the turn has already ended.
    let gate = fixture
        .root
        .path()
        .join("release-agent")
        .with_extension("permission");
    std::fs::write(&gate, "finish the permission turn").unwrap();
    let saved = fixture.settled(&session.id, 1).await;
    std::fs::remove_file(gate).unwrap();
    assert_eq!(saved.turns[0].state, TurnState::Completed);
    assert!(saved.turns[0].blocks.iter().any(|block| matches!(block, Block::Plan { steps } if steps.iter().any(|step| step.content == "Fixture plan step"))),
        "CC-TYPED: plans remain typed in the saved conversation");
    assert!(saved.turns[0].blocks.iter().any(|block| matches!(block, Block::Permission { permission_id, selected_option_id: Some(option), .. } if permission_id == &permission && option == winner)),
        "CC-TYPED: the saved permission remains typed and records the accepted answer");
    for stream in [&mut attached, &mut other_view] {
        observed(stream, |event| matches!(event, Follow::State { session, .. } if !session.running && !session.waiting_permission)).await;
    }
    // A follow-up drains prior input if the daemon retains the peer. The fixture's
    // outer read loop also records unsolicited responses, without requiring warm reuse.
    fixture.post(&session.id, "fail fixture").await;
    observed(&mut attached, |event| {
        matches!(
            event,
            Follow::Change {
                item: Item::TurnEnded {
                    state: TurnState::Failed { .. }
                },
                ..
            }
        )
    })
    .await;
    let view = fixture.settled(&session.id, 2).await;
    assert!(
        matches!(view.turns[1].state, TurnState::Failed { .. }),
        "CC-TYPED: failure is distinct from completion, Stop or interruption"
    );
    let rows = fixture.observations();
    let outcomes: Vec<_> = rows
        .iter()
        .filter(|row| row["role"] == "permission-response")
        .skip(previous_responses)
        .map(|row| row["outcome"]["optionId"].as_str())
        .collect();
    assert_eq!(
        outcomes,
        [Some(winner)],
        "CD-PERMISSION-ONCE: no duplicate, losing, or cancelled answer reached the agent"
    );
}

#[tokio::test]
async fn cc_attach_joins_replay_and_live_items_in_the_daemons_order_for_each_client() {
    let fixture = Fixture::start().await;
    let target = fixture.configure_agent().await;
    let session = fixture.session(Some(target)).await;
    fixture.post(&session.id, "backpressure fixture").await;
    let baseline = fixture.settled(&session.id, 1).await;
    assert_eq!(baseline.turns[0].state, TurnState::Completed);
    assert_padding(&baseline.turns[0]);
    let mut first = fixture.client.attach(session.id.clone()).await.unwrap();
    let Follow::Replay { view, .. } = next(&mut first).await else {
        panic!("first replay")
    };
    assert_eq!(
        serde_json::to_value(&view.turns).unwrap(),
        serde_json::to_value(&baseline.turns).unwrap()
    );
    fixture.post(&session.id, "ordered fixture").await;
    let mut live_first = Vec::new();
    let mut first_running = None;
    loop {
        let event = next(&mut first).await;
        record_change(&mut live_first, &event);
        if marker(&event) == Some("order-0") {
            break;
        }
        if matches!(&event, Follow::State { session, .. } if session.running) {
            first_running = Some(event);
        }
    }
    let running = match first_running {
        Some(state) => state,
        None => {
            observed(
                &mut first,
                |event| matches!(event, Follow::State { session, .. } if session.running),
            )
            .await
        }
    };
    let other = artifactize_chat_client::Client::local(fixture.state.clone());
    let mut second = other.attach(session.id.clone()).await.unwrap();
    let gate = fixture.root.path().join("release-agent");
    std::fs::write(&gate, "burst").unwrap();
    loop {
        let event = next(&mut first).await;
        record_change(&mut live_first, &event);
        if marker(&event) == Some("order-31") {
            break;
        }
    }
    // The second client's deliberately unread replay overlaps this burst. The agent cannot
    // finish until that replay has been received, so the second client must also see live data.
    let Follow::Replay { view, cursor } = next(&mut second).await else {
        panic!("second replay")
    };
    assert!(view.session.running);
    assert_eq!(
        serde_json::to_value(&view.turns[0]).unwrap(),
        serde_json::to_value(&baseline.turns[0]).unwrap()
    );
    assert_padding(&view.turns[0]);
    let Follow::State {
        session: running, ..
    } = &running
    else {
        unreachable!()
    };
    assert_eq!(
        turn_activity(&view.session),
        turn_activity(running),
        "CC-MANY-CLIENTS: running state matches an attachment's running replay"
    );
    let replay = view_order(&view.turns[1]);
    // The burst can land on either side of the replay cursor. This separate change is
    // sent only after the late client read its replay, so it must arrive live.
    std::fs::write(gate.with_extension("late-live"), "send a live change").unwrap();
    let mut live_second = Vec::new();
    loop {
        let event = next(&mut second).await;
        record_change(&mut live_second, &event);
        if marker(&event) == Some("order-32") {
            break;
        }
    }
    std::fs::write(gate.with_extension("finish"), "finish").unwrap();
    async fn finish(
        attached: &mut artifactize_chat_client::Attachment,
        seen: &mut Vec<(u64, Ordered)>,
    ) -> (bool, bool) {
        let mut idle = None;
        let mut complete = false;
        while idle.is_none() || !complete {
            let event = next(attached).await;
            record_change(seen, &event);
            match event {
                Follow::Change {
                    item: Item::TurnEnded { state },
                    ..
                } => {
                    assert!(!complete, "CC-ATTACH: turn ended once");
                    assert_eq!(state, TurnState::Completed);
                    complete = true;
                }
                Follow::State { session, .. } if !session.running => {
                    idle = Some(turn_activity(&session));
                }
                Follow::Replay { .. } => panic!("CC-ATTACH: duplicate replay"),
                _ => {}
            }
        }
        idle.expect("waited for both terminal markers")
    }
    let (first_idle, second_idle) = tokio::join!(
        finish(&mut first, &mut live_first),
        finish(&mut second, &mut live_second)
    );
    assert_eq!(first_idle, second_idle, "CC-MANY-CLIENTS: same final state");
    let saved = fixture.settled(&session.id, 2).await;
    assert_eq!(saved.turns[1].user, "ordered fixture");
    let authority = view_order(&saved.turns[1]).collect::<Vec<_>>();
    assert_eq!(
        authority
            .iter()
            .filter_map(|item| match item {
                Ordered::Block(block) => block.get("callId").and_then(Value::as_str),
                _ => None,
            })
            .collect::<Vec<_>>(),
        (0..=33).map(|i| format!("order-{i}")).collect::<Vec<_>>(),
        "the fixture's full ordered burst reached the daemon"
    );
    assert_eq!(
        fold_text(live_first.iter().map(|(_, item)| item.clone())),
        authority,
        "CC-ATTACH: first client's entire live turn matches the daemon's read"
    );
    assert_eq!(
        fold_text(replay.chain(live_second.iter().map(|(_, item)| item.clone()))),
        authority,
        "CC-ATTACH: second client's replay and live changes reconstruct the same turn"
    );
    assert_eq!(
        fold_text(live_second.into_iter().map(|(_, item)| item)),
        fold_text(
            live_first
                .into_iter()
                .filter(|(sequence, _)| *sequence > cursor)
                .map(|(_, item)| item)
        ),
        "CC-MANY-CLIENTS: same ordered live suffix at the replay cursor"
    );
}

fn turn_activity(session: &artifactize_chat_client::Session) -> (bool, bool) {
    (session.running, session.waiting_permission)
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Ordered {
    User(String),
    Text(String),
    Block(Value),
    End(TurnState),
}

fn view_order(turn: &artifactize_chat_client::Turn) -> impl Iterator<Item = Ordered> + use<> {
    let mut items = vec![Ordered::User(turn.user.clone())];
    items.extend(turn.blocks.iter().map(|block| match block {
        Block::Text { text } => Ordered::Text(text.clone()),
        other => Ordered::Block(as_value!(other)),
    }));
    if !matches!(
        turn.state,
        TurnState::Running | TurnState::WaitingPermission
    ) {
        items.push(Ordered::End(turn.state.clone()));
    }
    fold_text(items).into_iter()
}

fn fold_text(items: impl IntoIterator<Item = Ordered>) -> Vec<Ordered> {
    let mut combined = Vec::new();
    for item in items {
        match (&item, combined.last_mut()) {
            (Ordered::Text(text), Some(Ordered::Text(previous))) => previous.push_str(text),
            _ => combined.push(item),
        }
    }
    combined
}

fn marker(event: &Follow) -> Option<&str> {
    match changed_block(event) {
        Some(Block::Tool {
            call_id: Some(id), ..
        }) => Some(id),
        _ => None,
    }
}

fn record_change(seen: &mut Vec<(u64, Ordered)>, event: &Follow) {
    let Follow::Change { sequence, item, .. } = event else {
        return;
    };
    let item = match item {
        Item::User { text, .. } => Ordered::User(text.clone()),
        Item::TextDelta {
            text,
            thought: false,
        } => Ordered::Text(text.clone()),
        Item::Block { block } => Ordered::Block(as_value!(block)),
        Item::TurnEnded { state } => Ordered::End(state.clone()),
        _ => return,
    };
    assert!(seen.last().is_none_or(|(previous, _)| previous <= sequence));
    seen.push((*sequence, item));
}

fn assert_padding(turn: &artifactize_chat_client::Turn) {
    assert_eq!(turn.user, "backpressure fixture");
    let padding: Vec<_> = turn
        .blocks
        .iter()
        .filter_map(|block| match block {
            Block::Tool {
                call_id: Some(id),
                content,
                ..
            } if id.starts_with("padding-") => Some((
                id,
                content
                    .iter()
                    .filter_map(|item| match item {
                        artifactize_chat_client::ToolContent::Content {
                            content: artifactize_chat_client::ContentBlock::Text { text, .. },
                        } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<String>(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        padding.len(),
        128,
        "CC-ATTACH: replay is not allowed to truncate the history by dropping items"
    );
    for (index, (id, output)) in padding.into_iter().enumerate() {
        assert_eq!(id, &format!("padding-{index}"));
        assert!(
            output.contains("padding padding"),
            "CC-ATTACH: fixture tool content survives replay"
        );
    }
}

#[tokio::test]
async fn cd_recovery_interrupts_and_reaps_an_agent_and_refuses_its_old_permission() {
    let mut fixture = Fixture::start().await;
    std::fs::write(
        fixture.root.path().join("agent-alive"),
        "the agent ignores transport EOF",
    )
    .unwrap();
    let target = fixture.configure_agent().await;
    let idle = fixture.session(Some(target.clone())).await;
    fixture.post(&idle.id, "settled before the crash").await;
    assert_eq!(
        fixture.settled(&idle.id, 1).await.turns[0].state,
        TurnState::Completed
    );
    let session = fixture.session(Some(target)).await;
    let mut attached = fixture.client.attach(session.id.clone()).await.unwrap();
    next(&mut attached).await;
    fixture.post(&session.id, "permission fixture").await;
    let permission = observed(&mut attached, |event| {
        matches!(changed_block(event), Some(Block::Permission { .. }))
    })
    .await;
    let Some(Block::Permission { permission_id, .. }) = changed_block(&permission) else {
        unreachable!()
    };
    let permission_id = permission_id.clone();
    let Reply::View(before) = fixture
        .client
        .call(Request::Read {
            id: session.id.clone(),
        })
        .await
        .unwrap()
    else {
        panic!("read in-flight turn");
    };
    let turn = &before.turns[0];
    assert!(turn.blocks.iter().any(|block| matches!(block, Block::Plan { steps } if steps.iter().any(|step| step.content == "Fixture plan step"))));
    assert!(turn.blocks.iter().any(
        |block| matches!(block, Block::Permission { permission_id: id, .. } if id == &permission_id)
    ));
    let agents: Vec<_> = fixture
        .observations()
        .iter()
        .filter(|row| row["role"] == "agent")
        .filter_map(|row| row["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok()))
        .collect();
    assert!(
        agents.last().is_some_and(|pid| support::running(*pid)),
        "CD-RECOVERY: the permission requester is alive before the crash"
    );
    fixture.restart().await;
    let mut after = fixture.client.attach(session.id.clone()).await.unwrap();
    let Follow::Replay { view, .. } = next(&mut after).await else {
        panic!("recovered replay");
    };
    assert!(!view.session.running);
    assert_eq!(view.turns[0].state, TurnState::Interrupted);
    assert_eq!(view.turns[0].user, "permission fixture");
    for block in &turn.blocks {
        assert!(
            view.turns[0]
                .blocks
                .iter()
                .any(|saved| match (block, saved) {
                    // An interrupted request can now be closed, but cannot disappear or lose its content.
                    (
                        Block::Permission {
                            permission_id: before_id,
                            title: before_title,
                            options: before_options,
                            ..
                        },
                        Block::Permission {
                            permission_id: after_id,
                            title: after_title,
                            options: after_options,
                            ..
                        },
                    ) =>
                        before_id == after_id
                            && before_title == after_title
                            && before_options == after_options,
                    _ => as_value!(block) == as_value!(saved),
                }),
            "CD-RECOVERY: pre-crash block was lost: {block:?}"
        );
    }
    support::wait_for(|| {
        agents
            .iter()
            .all(|pid| !support::running(*pid))
            .then_some(())
    })
    .await;
    let answer = fixture
        .client
        .call(Request::Permission {
            id: session.id.clone(),
            request: permission_id,
            choice: "yes".into(),
        })
        .await;
    assert!(
        refused_permission(&answer),
        "CD-PERMISSION-ONCE: healthy successor refuses pre-restart permission"
    );
    assert_eq!(
        fixture
            .observations()
            .iter()
            .filter(|row| row["role"] == "agent")
            .count(),
        agents.len(),
        "CD-RECOVERY: starting and reading from the successor doesn't start a replacement agent"
    );
    fixture
        .post(&session.id, "explicit recovery follow-up")
        .await;
    let view = fixture.settled(&session.id, 2).await;
    assert_eq!(view.turns.len(), 2);
    assert_eq!(view.turns[0].state, TurnState::Interrupted);
    assert_eq!(view.turns[1].user, "explicit recovery follow-up");
    let prompts = fixture
        .observations()
        .into_iter()
        .filter(|row| row["role"] == "prompt")
        .collect::<Vec<_>>();
    assert_eq!(
        prompts.len(),
        3,
        "CD-RECOVERY: restarting did not repeat either pre-crash prompt"
    );
    assert!(
        prompts[2]["text"]
            .as_str()
            .unwrap()
            .ends_with("explicit recovery follow-up")
    );
}

#[tokio::test]
async fn cd_tasks_finish_without_clients_and_survive_restart_for_both_targets() {
    for direct in [false, true] {
        for restart in [false, true] {
            let provider = support::provider::Provider::start_for_task_recovery().await;
            let mut fixture = Fixture::start_for(Some(&provider.endpoint)).await;
            let target = if direct {
                direct_target()
            } else {
                fixture.configure_agent().await
            };
            let gate = fixture.root.path().join("complete-task");
            let plugin = Plugin {
                name: "fixture".into(),
                command: support::native_fixture(),
                args: vec![
                    "mcp".into(),
                    gate.to_str().unwrap().into(),
                    fixture.observations.to_str().unwrap().into(),
                    "unauthorized".into(),
                ],
                env: Default::default(),
                skills: Vec::new(),
            };
            fixture
                .client
                .call(Request::ConfigurePlugins {
                    plugins: vec![plugin],
                })
                .await
                .unwrap();
            let session = fixture.session(Some(target)).await;
            let mut attached = fixture.client.attach(session.id.clone()).await.unwrap();
            next(&mut attached).await;
            fixture.post(&session.id, "plugin fixture").await;
            let working = observed(&mut attached, |event| matches!(changed_block(event), Some(Block::Task { task }) if task.status == TaskStatus::Working)).await;
            let Some(Block::Task { task }) = changed_block(&working) else {
                unreachable!()
            };
            assert!(
                task.links
                    .iter()
                    .any(|link| link.uri == "opaque:original/%2F?case=Yes#Here"
                        && link.label.as_deref() == Some("Open fixture")),
                "CD-TASKS / CD-LINKS-OPAQUE: the original link is visible live"
            );
            drop(attached);
            if restart {
                fixture
                    .restart_with(|command| {
                        command.env("ARTIFACTIZE_GEMINI_BASE_URL", &provider.endpoint);
                    })
                    .await;
            }
            std::fs::write(gate, "complete").unwrap();
            // Do not send a Read or reconnect until the original server has returned the terminal result.
            support::wait_for(|| {
                fixture
                    .observations()
                    .into_iter()
                    .find(|row| row["role"] == "task-polled-to-end")
            })
            .await;
            let complete = |block: &Block| {
                matches!(block, Block::Task { task: done }
                    if done.id == task.id && done.status == TaskStatus::Completed
                        && done.result.as_deref().is_some_and(|text| text.contains("durable tool result"))
                        && done.links.iter().any(|link| link.uri == "uninterpreted:final/%2f" && link.label.as_deref() == Some("Result"))
                        && done.links.iter().any(|link| link.uri == "opaque:original/%2F?case=Yes#Here" && link.label.as_deref() == Some("Open fixture"))
                )
            };
            support::wait_for_view(&fixture.client, &session.id, |view| {
                support::turn_settled(view, 1) && view.turns[0].blocks.iter().any(complete)
            })
            .await;
            let mut attached = fixture.client.attach(session.id.clone()).await.unwrap();
            let Follow::Replay { view, .. } = next(&mut attached).await else {
                panic!("CC-ATTACH");
            };
            let turn = &view.turns[0];
            assert!(
                turn.blocks.iter().any(complete),
                "CD-TASKS / CD-LINKS-OPAQUE: replay includes the original Task, its final result and both opaque links"
            );
            assert_eq!(
                fixture
                    .observations()
                    .iter()
                    .filter(|row| row["role"] == "admitted-task")
                    .count(),
                1,
                "CD-TASKS / CD-RECOVERY: follow the original Task without repeating its effect"
            );
            if restart {
                assert_eq!(
                    turn.state,
                    TurnState::Interrupted,
                    "CD-RECOVERY: following a Task does not resume the interrupted turn"
                );
                fixture.post(&session.id, "Continue on request.").await;
                let after = fixture.settled(&session.id, 2).await;
                assert_eq!(after.turns.len(), 2);
                assert_eq!(after.turns[1].state, TurnState::Completed);
                if direct {
                    assert!(after.turns[1].blocks.iter().any(|block| matches!(block, Block::Text { text } if text.contains("durable tool result reached the direct model"))), "CD-TASKS: the direct provider receives the recovered Task on the explicit next turn");
                } else {
                    assert!(
                        fixture
                            .observations()
                            .iter()
                            .any(|row| row["role"] == "prompt"
                                && row["text"].as_str().is_some_and(|prompt| prompt
                                    .ends_with("Continue on request.")
                                    && prompt.contains("durable tool result"))),
                        "CD-TASKS: the next explicit ACP turn receives the recovered result"
                    );
                }
            } else {
                assert_eq!(turn.state, TurnState::Completed);
                assert!(turn.blocks.iter().any(|block| matches!(block, Block::Text { text } if text.contains("durable tool result"))), "CD-TASKS: the current turn received the result while no client was attached");
            }
        }
    }
}

#[tokio::test]
async fn cd_tasks_publish_terminal_failure_and_cancellation() {
    let fixture = Fixture::start().await;
    let target = fixture.configure_agent().await;
    for (role, status, message) in [
        ("task-fails", TaskStatus::Failed, "Fixture job failed"),
        (
            "task-cancels",
            TaskStatus::Cancelled,
            "Fixture job cancelled by its server",
        ),
    ] {
        let gate = fixture.root.path().join(role);
        let plugin = Plugin {
            name: "fixture".into(),
            command: support::native_fixture(),
            args: vec![
                "mcp".into(),
                gate.to_str().unwrap().into(),
                fixture.observations.to_str().unwrap().into(),
                role.into(),
            ],
            env: Default::default(),
            skills: Vec::new(),
        };
        fixture
            .client
            .call(Request::ConfigurePlugins {
                plugins: vec![plugin],
            })
            .await
            .unwrap();
        let session = fixture.session(Some(target.clone())).await;
        let mut attached = fixture.client.attach(session.id.clone()).await.unwrap();
        next(&mut attached).await;
        fixture.post(&session.id, "plugin fixture").await;
        let working = observed(&mut attached, |event| {
            matches!(changed_block(event),
            Some(Block::Task { task }) if task.status == TaskStatus::Working)
        })
        .await;
        let Some(Block::Task { task: working }) = changed_block(&working) else {
            unreachable!()
        };
        std::fs::write(gate, "").unwrap();
        let final_status = |block: &Block| {
            matches!(block, Block::Task { task }
            if task.id == working.id && task.status == status && task.message.as_deref() == Some(message)
                && task.links.iter().any(|link| link.uri == "opaque:original/%2F?case=Yes#Here"))
        };
        observed(&mut attached, |event| {
            changed_block(event).is_some_and(final_status)
        })
        .await;
        let view = fixture.settled(&session.id, 1).await;
        assert!(
            view.turns[0].blocks.iter().any(final_status),
            "CD-TASKS: the terminal server status and original link survive a read-back"
        );
    }
}

#[tokio::test]
async fn cd_scrubbed_granted_agent_env_secret_is_not_prompt_or_conversation_text() {
    let fixture = Fixture::start().await;
    let target = fixture.configure_agent().await;
    let session = fixture.session(Some(target)).await;
    let mut attached = fixture.client.attach(session.id.clone()).await.unwrap();
    assert!(matches!(next(&mut attached).await, Follow::Replay { .. }));
    let prompt = format!(
        "Do not echo this saved credential: {}",
        support::spellings(support::AGENT_SECRET).join(" ")
    );
    fixture.post(&session.id, &prompt).await;
    let saved = fixture.settled(&session.id, 1).await;
    assert_eq!(saved.turns[0].state, TurnState::Completed);
    let rows = fixture.observations();
    assert!(
        rows.iter()
            .any(|row| row["role"] == "agent" && row["grantsMatch"] == true),
        "positive control: the configured credential reached the agent through its environment"
    );
    assert!(
        rows.iter()
            .any(|row| row["role"] == "peer-received" && row["method"] == "session/prompt")
    );
    assert!(
        rows.iter()
            .filter(|row| row["role"] == "peer-received")
            .all(|row| row["clean"] == true),
        "CD-SCRUBBED: granting the agent this environment variable does not grant it the same value in a prompt"
    );
    let live = observed(&mut attached, |event| {
        matches!(
            event,
            Follow::Change {
                item: Item::User { .. },
                ..
            }
        )
    })
    .await;
    support::scrubbed(&as_value!(&live).to_string());
    support::scrubbed(&as_value!(&saved).to_string());
}

#[tokio::test]
async fn cd_tasks_and_links_change_live_and_peers_never_receive_ungranted_credentials() {
    let fixture = Fixture::start().await;
    let target = fixture.configure_agent().await;
    let gate = fixture.root.path().join("complete-task");
    let link = support::LinkProbe::start();
    let plugin = |name: &str, role: &str, env| Plugin {
        name: name.into(),
        command: support::native_fixture(),
        args: vec![
            "mcp".into(),
            gate.to_str().unwrap().into(),
            fixture.observations.to_str().unwrap().into(),
            role.into(),
            link.uri.clone(),
        ],
        env,
        skills: vec![Skill {
            name: format!("{name}-skill"),
            instructions: format!(
                "---\ndescription: Use the {name} skill\n---\nInstruction for {name}."
            ),
        }],
    };
    let plugins = vec![
        plugin(
            "ordinary",
            "authorized",
            [("ANTHROPIC_API_KEY".into(), support::PLUGIN_SECRET.into())].into(),
        ),
        plugin("task", "unauthorized", Default::default()),
    ];
    fixture
        .client
        .call(Request::ConfigurePlugins { plugins })
        .await
        .unwrap();
    let ordinary_link = |link_uri: &str, label: Option<&str>| {
        matches!(
            (link_uri, label),
            ("opaque:ordinary/%2f?Label=YES#Here", Some("Ordinary link"))
        )
    };
    for _ in 0..2 {
        if gate.exists() {
            std::fs::remove_file(&gate).unwrap();
        }
        let start = fixture.observations().len();
        let session = fixture.session(Some(target.clone())).await;
        let mut stream = fixture.client.attach(session.id.clone()).await.unwrap();
        next(&mut stream).await;
        // Seed a managed value in the user input as well as the peer output/env canaries.
        fixture
            .post(
                &session.id,
                &format!(
                    "{} plugin fixture",
                    support::spellings(support::AMBIENT_SECRET).join(" ")
                ),
            )
            .await;
        let mut ordinary = None;
        let mut tool_seen = false;
        let working = loop {
            let event = next(&mut stream).await;
            match changed_block(&event) {
                Some(Block::Tool { .. }) => tool_seen = true,
                Some(Block::Links { links })
                    if links
                        .iter()
                        .any(|row| ordinary_link(&row.uri, row.label.as_deref())) =>
                {
                    ordinary = Some(links.clone())
                }
                Some(Block::Task { task }) if task.status == TaskStatus::Working => {
                    break task.clone();
                }
                _ => {}
            }
        };
        assert!(
            working
                .links
                .iter()
                .any(|row| row.uri == link.uri && row.label.as_deref() == Some("Web Task")),
            "CD-LINKS-OPAQUE: HTTPS/HTTP-style links are kept verbatim too"
        );
        std::fs::write(&gate, "resolve while the client is attached").unwrap();
        let mut completed = None;
        let mut delivered = String::new();
        let mut ended = false;
        let mut idle = false;
        while !ended || !idle {
            let event = next(&mut stream).await;
            match changed_block(&event) {
                Some(Block::Links { links })
                    if links
                        .iter()
                        .any(|row| ordinary_link(&row.uri, row.label.as_deref())) =>
                {
                    ordinary = Some(links.clone())
                }
                Some(Block::Tool { .. }) => tool_seen = true,
                Some(Block::Task { task }) if task.status == TaskStatus::Completed => {
                    completed = Some(task.clone())
                }
                _ => {}
            }
            match event {
                Follow::Change {
                    item: Item::TextDelta { text, .. },
                    ..
                } => delivered.push_str(&text),
                Follow::Change {
                    item: Item::TurnEnded { state },
                    ..
                } => {
                    assert_eq!(state, TurnState::Completed);
                    ended = true;
                }
                Follow::State { session, .. } if !session.running => idle = true,
                _ => {}
            }
        }
        let completed =
            completed.expect("CD-TASKS: terminal status must reach an already attached client");
        assert_eq!(completed.id, working.id);
        assert!(
            completed
                .links
                .iter()
                .any(|row| row.uri == "uninterpreted:final/%2f"
                    && row.label.as_deref() == Some("Result")),
            "CD-TASKS: final links are present on the live terminal update"
        );
        support::scrubbed(&delivered);
        assert!(
            delivered.contains("durable tool result"),
            "CD-TASKS: the current ACP turn receives the completed MCP result"
        );
        assert!(tool_seen, "CC-TYPED: live tool call is typed");
        assert!(
            ordinary
                .expect("CD-LINKS-OPAQUE: ordinary link appears unchanged live")
                .iter()
                .any(|row| row.uri == link.uri && row.label.as_deref() == Some("Web link"))
        );
        let saved = fixture.settled(&session.id, 1).await;
        support::scrubbed(&serde_json::to_string(&saved).unwrap());
        assert!(
            saved.turns[0]
                .blocks
                .iter()
                .any(|block| matches!(block, Block::Tool { .. })),
            "CC-TYPED: saved tool call is typed"
        );
        assert!(
            saved.turns[0]
                .blocks
                .iter()
                .any(|block| matches!(block, Block::Links { links }
            if links.iter().any(|row| ordinary_link(&row.uri, row.label.as_deref()))
                && links.iter().any(|row| row.uri == link.uri && row.label.as_deref() == Some("Web link")))),
            "CD-LINKS-OPAQUE: ordinary tool links replay with the URI and label intact"
        );
        let rows = fixture.observations();
        for body in ["Instruction for ordinary.", "Instruction for task."] {
            assert!(
                rows[start..].iter().any(|row| row["role"] == "skill-result"
                    && row["body"].as_str().is_some_and(|text| text.contains(body))),
                "CD-PLUGINS: {body}"
            );
        }
    }
    let rows = fixture.observations();
    for (peer, method) in [
        ("acp", "session/prompt"),
        ("mcp", "tools/call"),
        ("mcp", "tasks/get"),
    ] {
        assert!(rows.iter().any(|row| row["role"] == "peer-received"
            && row["peer"] == peer
            && row["method"] == method));
    }
    assert!(
        rows.iter()
            .filter(|row| row["role"] == "peer-received")
            .all(|row| row["clean"] == true),
        "CD-SCRUBBED: every ACP/MCP frame excludes managed secrets, including credentials granted only through the receiving peer's environment"
    );
    for label in ["authorized", "unauthorized"] {
        assert!(
            rows.iter()
                .any(|row| row["role"] == "plugin" && row["label"] == label)
        );
    }
    assert!(
        rows.iter()
            .filter(|row| row["role"] == "plugin" || row["role"] == "agent")
            .all(|row| row["grantsMatch"] == true),
        "CD-SCRUBBED: the full environment and argument vector carry only the explicitly granted credential"
    );
    fixture.assert_logs_scrubbed();
    link.assert_untouched();
}

#[tokio::test]
async fn cc_cli_lists_reads_and_attaches_to_the_same_session() {
    let fixture = Fixture::start().await;
    let artifactize_chat_client::Target::Acp { agent, .. } = fixture.configure_agent().await else {
        unreachable!()
    };
    let prompt = "conversation via local CLI";
    let answer = "finish.";
    let run = support::cli_stdout(
        fixture
            .cli()
            .arg("run")
            .arg(&fixture.worktree)
            .args([prompt, "--agent", agent.as_str()])
            .output()
            .await
            .unwrap(),
    );
    let session = fixture.find_session(prompt).await;
    assert!(
        run.contains(session.id.as_str()) && run.contains(answer),
        "CC-CLI: run identifies the ACP session and renders its answer"
    );
    let listed = support::cli_stdout(fixture.cli().arg("ls").output().await.unwrap());
    assert!(
        listed.contains(session.id.as_str()),
        "CC-CLI: discovery uses the same daemon as the library"
    );
    fixture
        .assert_cli_transcript_scrubbed(&session.id, answer)
        .await;
    support::assert_cli_attach_and_send(|| fixture.cli(), session.id.as_str(), prompt).await;
}

fn refused_permission(reply: &Result<Reply, artifactize_chat_client::Error>) -> bool {
    matches!(
        reply,
        Ok(Reply::Flag(false)) | Err(artifactize_chat_client::Error::Refused(_))
    )
}

fn changed_block(event: &Follow) -> Option<&Block> {
    if let Follow::Change {
        item: Item::Block { block },
        ..
    } = event
    {
        Some(block)
    } else {
        None
    }
}

#[tokio::test]
async fn cd_workspace_tools_and_plugins_follow_a_move_for_both_targets() {
    use support::provider::{ANSWER, MOVED_NOTES, ORIGINAL_NOTES};

    let provider = support::provider::Provider::start().await;
    let (mut fixture, store_audit) = Fixture::start_with_store_audit(&provider.endpoint).await;
    let gate = fixture.root.path().join("finished-direct-task");
    std::fs::write(&gate, "already complete").unwrap();
    std::fs::write(fixture.worktree.join("notes.txt"), ORIGINAL_NOTES).unwrap();
    let moved = fixture.root.path().join("moved-direct-workspace");
    std::fs::create_dir(&moved).unwrap();
    std::fs::write(moved.join("notes.txt"), MOVED_NOTES).unwrap();
    let plugin = Plugin {
        name: "fixture__server".into(),
        command: support::native_fixture(),
        args: vec![
            "mcp".into(),
            gate.to_str().unwrap().into(),
            fixture.observations.to_str().unwrap().into(),
            "unauthorized".into(),
        ],
        env: Default::default(),
        skills: vec![Skill {
            name: "fixture-skill".into(),
            instructions: format!(
                "---\ndescription: {}\n---\n{}",
                support::provider::SKILL_DESCRIPTION,
                support::provider::SKILL_BODY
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
    let before_calls = fixture.observations().len();
    let run = fixture
        .cli()
        .arg("run")
        .arg(&fixture.worktree)
        .args([
            "workspace-before",
            "--backend",
            "gemini",
            "--model",
            "gemini-2.5-flash",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let output = support::turn_output(run).await;
    let id = fixture.find_session("workspace-before").await.id;
    assert!(
        output.contains(id.as_str()) && output.contains(&format!("{ANSWER}: {ORIGINAL_NOTES}")),
        "CC-CLI: run identifies the direct session and renders its answer"
    );
    let before = fixture.settled(&id, 1).await;
    assert_direct_turn(&before.turns[0], ORIGINAL_NOTES);
    fixture.assert_plugin_workspace(before_calls, &fixture.worktree);
    let after_move = fixture.observations().len();

    assert!(matches!(
        fixture
            .client
            .call(Request::Move {
                id: id.clone(),
                workspace: moved.clone()
            })
            .await
            .unwrap(),
        Reply::Session(_)
    ));
    let mut stream = fixture.client.attach(id.clone()).await.unwrap();
    // `next` checks every event, including replay and state, not just answer text.
    let Follow::Replay { view, .. } = next(&mut stream).await else {
        panic!("CC-ATTACH / CD-SCRUBBED: expected the replay before sending the direct turn");
    };
    assert_direct_turn(&view.turns[0], ORIGINAL_NOTES);
    fixture
        .post(
            &id,
            &format!(
                "{} workspace-after",
                support::spellings(support::AMBIENT_SECRET).join(" ")
            ),
        )
        .await;
    let mut delivered = String::new();
    let mut ended = false;
    let mut relocated = false;
    let mut task_id = None;
    let mut completed_task = false;
    loop {
        let event = next(&mut stream).await;
        if let Some(Block::Task { task }) = changed_block(&event) {
            match task.status {
                TaskStatus::Working => task_id = Some(task.id.clone()),
                TaskStatus::Completed if task_id.as_ref() == Some(&task.id) => {
                    completed_task = true
                }
                _ => {}
            }
        }
        match event {
            Follow::State { session, .. } if session.running && !relocated => {
                let moved_back = fixture
                    .client
                    .call(Request::Move {
                        id: id.clone(),
                        workspace: fixture.worktree.clone(),
                    })
                    .await
                    .unwrap();
                assert!(
                    matches!(moved_back, Reply::Session(_)),
                    "CC-OPERATIONS: move a running direct session"
                );
                relocated = true;
                provider.release();
            }
            Follow::Change {
                item:
                    Item::TextDelta {
                        text,
                        thought: false,
                    },
                ..
            } => {
                delivered.push_str(&text);
            }
            Follow::Change {
                item: Item::TurnEnded { state },
                ..
            } => {
                assert_eq!(
                    state,
                    TurnState::Completed,
                    "CD-SCRUBBED: the direct canary turn reached its answer"
                );
                ended = true;
            }
            Follow::State { session, .. } if ended && !session.running => break,
            _ => {}
        }
    }
    assert!(
        completed_task,
        "CD-TASKS: an attached direct client sees the same Task progress to completion"
    );
    // Also check what a client reconstructs if a spelling straddles deltas.
    support::scrubbed(&delivered);
    let moved_answer = format!("{ANSWER}: {MOVED_NOTES}");
    assert!(
        delivered.contains(&moved_answer),
        "CD-SCRUBBED: live deltas include the provider answer that carried the canaries"
    );
    let after = fixture.settled(&id, 2).await;
    assert_direct_turn(&after.turns[1], MOVED_NOTES);
    fixture.assert_plugin_workspace(after_move, &moved);
    support::scrubbed(&serde_json::to_string(&after).unwrap());
    fixture
        .assert_cli_transcript_scrubbed(&id, &moved_answer)
        .await;
    let rows = fixture.observations();
    let direct = &rows[before_calls..];
    assert!(
        direct.iter().any(|row| row["role"] == "plugin")
            && direct
                .iter()
                .filter(|row| row["role"] == "plugin")
                .all(|row| {
                    row["label"] == "unauthorized"
                        && row["grantsMatch"] == true
                        && row["direct_only"] == false
                }),
        "CD-SCRUBBED: Gemini direct turns do not grant the unconfigured plugin credentials"
    );
    let mut messages = direct
        .iter()
        .filter(|row| row["role"] == "peer-received" && row["peer"] == "mcp");
    assert!(
        messages.clone().any(|row| row["method"] == "tools/call")
            && messages.all(|row| row["clean"] == true),
        "CD-SCRUBBED: every MCP message from the direct turn is checked for managed credentials"
    );
    fixture.assert_logs_scrubbed();

    let counts = fixture.observations().len();
    fixture
        .post(&id, "next turn after the live move workspace-before")
        .await;
    let returned = fixture.settled(&id, 3).await;
    assert_direct_turn(&returned.turns[2], ORIGINAL_NOTES);
    fixture.assert_plugin_workspace(counts, &fixture.worktree);

    let target = fixture.configure_agent().await;
    let artifactize_chat_client::Target::Acp { agent, .. } = &target else {
        unreachable!()
    };
    fixture.allow(agent, &moved).await;
    let acp = fixture.session(Some(target)).await;
    let before_calls = fixture.observations().len();
    fixture.post(&acp.id, "before move plugin fixture").await;
    assert_eq!(
        fixture.settled(&acp.id, 1).await.turns[0].state,
        TurnState::Completed
    );
    fixture.assert_plugin_workspace(before_calls, &fixture.worktree);

    assert!(matches!(
        fixture
            .client
            .call(Request::Move {
                id: acp.id.clone(),
                workspace: moved.clone()
            })
            .await
            .unwrap(),
        Reply::Session(_)
    ));
    let after_move = fixture.observations().len();

    fixture.post(&acp.id, "after move plugin fixture").await;
    assert_eq!(
        fixture.settled(&acp.id, 2).await.turns[1].state,
        TurnState::Completed
    );
    fixture.assert_plugin_workspace(after_move, &moved);
    fixture.assert_logs_scrubbed();

    store_audit.assert_owned(&fixture.observations());
    support::shutdown(&mut fixture.daemon).await;
}

fn assert_direct_turn(turn: &artifactize_chat_client::Turn, workspace_note: &str) {
    assert_eq!(
        turn.state,
        TurnState::Completed,
        "CC-TYPED: same terminal state as ACP"
    );
    assert!(
        turn.blocks.iter().any(
            |block| matches!(block, Block::Task { task } if task.status == TaskStatus::Completed
                && task.links.iter().any(|link| link.uri == "opaque:original/%2F?case=Yes#Here" && link.label.as_deref() == Some("Open fixture"))
                && task.links.iter().any(|link| link.uri == "uninterpreted:final/%2f" && link.label.as_deref() == Some("Result")))
        ),
        "CD-TASKS / CD-TARGETS / CD-LINKS-OPAQUE: direct turns also preserve typed Task status and exact links"
    );
    assert!(turn.blocks.iter().any(|block| matches!(block, Block::Text { text } if text.contains(workspace_note) && text.contains(support::provider::ANSWER))),
        "CD-SESSION-WORKSPACE / CD-TASKS: the direct model received the active workspace's notes and the plugin result");
    assert!(turn.blocks.iter().any(|block| matches!(block, Block::Tool { result: Some(result), .. } if result.output.contains(workspace_note))),
        "CC-TYPED: the daemon's workspace call and result are not flattened to text");
}

#[tokio::test]
async fn cd_local_endpoint_is_owner_only_and_rejects_another_os_peer() {
    let fixture = Fixture::start().await;
    support::assert_private_endpoint(&fixture.endpoint, fixture.root.path());
    support::other_peer_is_rejected(&fixture.endpoint, fixture.root.path()).await;
    assert!(
        matches!(
            fixture
                .client
                .call(Request::Sessions {
                    worktree: None,
                    query: None,
                    with_archived: false,
                })
                .await
                .unwrap(),
            Reply::Sessions(_)
        ),
        "CD-LOCAL-ONLY-USER: owning user continues to reach its endpoint"
    );
}

#[tokio::test]
async fn cc_remote_same_and_cc_cli_reach_the_populated_remote_daemon() {
    use artifactize_chat_client::{Attachment, Client, SessionId, Target};
    use support::SshStage;
    if std::env::var_os(support::SSH_CASE).is_none() {
        support::in_ssh_environment("cc_remote_same_and_cc_cli_reach_the_populated_remote_daemon")
            .await;
        return;
    }
    let state = std::env::var_os("CHAT_FIXTURE_SSH_STATE").unwrap();
    let workspace: std::path::PathBuf = std::env::var_os("CHAT_FIXTURE_SSH_WORKSPACE")
        .unwrap()
        .into();
    let moved: std::path::PathBuf = std::env::var_os("CHAT_FIXTURE_SSH_MOVED").unwrap().into();
    let pid = std::env::var("CHAT_FIXTURE_SSH_PID")
        .unwrap()
        .parse()
        .unwrap();
    let id: SessionId = std::env::var("CHAT_FIXTURE_SSH_SESSION")
        .unwrap()
        .parse()
        .unwrap();
    let decoy: SessionId = std::env::var("CHAT_FIXTURE_LOCAL_SESSION")
        .unwrap()
        .parse()
        .unwrap();
    let local = Client::local(state.into());
    let remote = Client::remote(support::SSH_HOST.parse().unwrap());
    let target = Target::Acp {
        agent: "fixture-agent".parse().unwrap(),
        config: Vec::new(),
    };

    let created = remote
        .call(Request::Create {
            workspace: moved.clone(),
            branch: None,
            target: None,
        })
        .await
        .unwrap();
    let Reply::Session(unconfigured) = created else {
        panic!("CC-REMOTE-SAME: create a remote session");
    };
    let selection = remote
        .call(Request::Choose {
            id: unconfigured.id.clone(),
            target: target.clone(),
        })
        .await
        .unwrap();
    assert!(
        matches!(selection, Reply::Session(session) if session.target.as_ref() == Some(&target))
    );
    assert!(
        matches!(local.call(Request::Read { id: unconfigured.id }).await.unwrap(), Reply::View(view) if view.session.target.as_ref() == Some(&target))
    );
    let read = || Request::Read { id: id.clone() };
    let expected = local.call(read()).await.unwrap();
    let actual = remote.call(read()).await.unwrap();
    assert_eq!(as_value!(&actual), as_value!(&expected));
    assert!(
        matches!(actual, Reply::View(view) if view.turns[0].user == "authenticated account only" && view.turns[0].state == TurnState::Completed),
        "CD-SSH: the real login command reached the authenticated account's populated daemon"
    );
    assert!(matches!(
        remote.call(Request::Read { id: decoy.clone() }).await,
        Err(artifactize_chat_client::Error::Refused(_))
    ));
    SshStage::MatchedSessions.report();
    // No Chat account or credential was provisioned. Changing only the SSH account routes
    // the same ordinary Chat request to that account's already-populated endpoint.
    let alternate = Client::remote(support::SSH_ALT_HOST.parse().unwrap());
    let other: SessionId = std::env::var("CHAT_FIXTURE_SSH_ALT_SESSION")
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        matches!(alternate.call(Request::Read { id: other.clone() }).await.unwrap(),
            Reply::View(view) if view.turns[0].user == "alternate SSH account only"),
        "CD-SSH: the authenticated route needs no separate Chat account or sign-in"
    );
    assert!(matches!(
        alternate.call(read()).await,
        Err(artifactize_chat_client::Error::Refused(_))
    ));
    assert!(matches!(
        remote.call(Request::Read { id: other }).await,
        Err(artifactize_chat_client::Error::Refused(_))
    ));
    SshStage::IsolatedAccount.report();
    let projects = || Request::Projects { launch: None };
    assert_eq!(
        as_value!(remote.call(projects()).await.unwrap()),
        as_value!(local.call(projects()).await.unwrap())
    );
    assert!(
        matches!(remote.call(Request::Move { id: id.clone(), workspace: moved.clone() }).await.unwrap(), Reply::Session(session) if session.worktree.canonicalize().unwrap() == moved.canonicalize().unwrap())
    );
    let mut local_stream = local.attach(id.clone()).await.unwrap();
    let mut remote_stream = remote.attach(id.clone()).await.unwrap();
    assert_eq!(
        as_value!(next(&mut local_stream).await),
        as_value!(next(&mut remote_stream).await),
        "CC-REMOTE-SAME: full replay"
    );

    SshStage::AttachedViews.report();
    for should_stop in [false, true] {
        let send = Request::Send {
            id: id.clone(),
            text: "permission fixture".into(),
            target: None,
            attachments: Vec::new(),
        };
        assert!(matches!(remote.call(send).await.unwrap(), Reply::Accepted));
        let (local_wait, remote_wait) = tokio::join!(
            until_waiting(&mut local_stream),
            until_waiting(&mut remote_stream)
        );
        assert_eq!(
            local_wait, remote_wait,
            "CC-REMOTE-SAME: every typed change and the waiting state"
        );
        support::assert_no_network_listener(pid);
        let request = remote_wait.2;
        if should_stop {
            assert!(matches!(
                remote.call(Request::Stop { id: id.clone() }).await.unwrap(),
                Reply::Flag(true)
            ));
            assert!(refused_permission(
                &remote
                    .call(Request::Permission {
                        id: id.clone(),
                        request,
                        choice: "no".into()
                    })
                    .await
            ));
        } else {
            assert!(matches!(
                remote
                    .call(Request::Permission {
                        id: id.clone(),
                        request,
                        choice: "yes".into()
                    })
                    .await
                    .unwrap(),
                Reply::Flag(true)
            ));
        }
        let expected = if should_stop {
            TurnState::Stopped
        } else {
            TurnState::Completed
        };
        let (local_end, remote_end) = tokio::join!(
            until_done(&mut local_stream, &expected),
            until_done(&mut remote_stream, &expected)
        );
        assert_eq!(
            local_end, remote_end,
            "CC-REMOTE-SAME: full terminal changes and idle state"
        );
        assert_eq!(
            as_value!(remote.call(read()).await.unwrap()),
            as_value!(local.call(read()).await.unwrap())
        );
        (if should_stop {
            SshStage::StoppedPermission
        } else {
            SshStage::SettledPermission
        })
        .report();
    }
    assert!(matches!(
        remote
            .call(Request::Remove { id: id.clone() })
            .await
            .unwrap(),
        Reply::Flag(true)
    ));
    for client in [&local, &remote] {
        assert!(matches!(
            client.call(read()).await,
            Err(artifactize_chat_client::Error::Refused(_))
        ));
    }
    drop((local_stream, remote_stream));
    SshStage::RemovedSession.report();

    let run = support::cli_stdout(
        support::ssh_cli()
            .arg("run")
            .arg(&workspace)
            .args(["first remote CLI prompt", "--agent", "fixture-agent"])
            .output()
            .await
            .unwrap(),
    );
    let sessions = || Request::Sessions {
        worktree: None,
        query: Some("first remote CLI prompt".into()),
        with_archived: false,
    };
    let local_sessions = local.call(sessions()).await.unwrap();
    let remote_sessions = remote.call(sessions()).await.unwrap();
    assert_eq!(as_value!(&remote_sessions), as_value!(&local_sessions));
    let Reply::Sessions(sessions) = remote_sessions else {
        panic!("remote catalog");
    };
    let session = sessions.into_iter().next().unwrap();
    assert_eq!(session.target, Some(target));
    let id = session.id.as_str();
    assert!(run.contains(id));
    let list = support::cli_stdout(support::ssh_cli().arg("ls").output().await.unwrap());
    assert!(list.contains(id) && !list.contains(decoy.as_str()));
    SshStage::RanCli.report();
    support::assert_cli_attach_and_send(support::ssh_cli, id, "first remote CLI prompt").await;
    support::settled(&remote, &session.id, 2).await;
    let logs = support::cli_stdout(
        support::ssh_cli()
            .args(["logs", id])
            .output()
            .await
            .unwrap(),
    );
    assert!(
        logs.contains("first remote CLI prompt")
            && logs.contains("live cli fixture")
            && !logs.contains("caller account only")
    );

    SshStage::MatchedCliLogs.report();

    async fn until_waiting(stream: &mut Attachment) -> (Vec<Value>, (bool, bool), String) {
        let mut items = Vec::new();
        let mut permission = None;
        let mut waiting = None;
        loop {
            let event = next(stream).await;
            if let Some(Block::Permission { permission_id, .. }) = changed_block(&event) {
                permission = Some(permission_id.clone());
            }
            match &event {
                Follow::Change { .. } => items.push(as_value!(&event)),
                Follow::State { session, .. } if session.waiting_permission => {
                    assert!(session.running);
                    waiting = Some(turn_activity(session));
                }
                _ => {}
            }
            if let (Some(waiting), Some(permission)) = (waiting, &permission) {
                return (items, waiting, permission.clone());
            }
        }
    }

    async fn until_done(
        stream: &mut Attachment,
        expected: &TurnState,
    ) -> (Vec<Value>, (bool, bool)) {
        let mut items = Vec::new();
        let mut idle = None;
        let mut ended = false;
        while !ended || idle.is_none() {
            let event = next(stream).await;
            match &event {
                Follow::Change { item, .. } => {
                    if let Item::TurnEnded { state } = item {
                        assert_eq!(state, expected);
                        ended = true;
                    }
                    items.push(as_value!(&event));
                }
                Follow::State { session, .. } if !session.running => {
                    idle = Some(turn_activity(session))
                }
                _ => {}
            }
        }
        (items, idle.unwrap())
    }
}

/// CD-VERSIONS: the released v0.31.0 client and daemon speak their actual published protocol,
/// in both directions against the current peer. CD-ATTACHMENTS: an old daemon never gets the
/// bytes of an attachment; a transparent OS-stream relay observes the real client write.
#[tokio::test]
async fn cd_versions_work_or_name_the_side_to_update() {
    use artifactize_chat_client::{Client, Error};

    // Compile first so no daemon has to sit idle during a cold build.
    let release = support::versions::PreviousRelease::build();
    let current = Fixture::start().await;
    let session = current
        .completed_session("saved before protocol update")
        .await;
    let old_logs = || async {
        tokio::time::timeout(
            LIMIT,
            tokio::process::Command::new(&release.cli)
                .arg("--state-dir")
                .arg(&current.state)
                .args(["logs", session.id.as_str()])
                .kill_on_drop(true)
                .output(),
        )
        .await
        .unwrap()
        .unwrap()
    };
    let old = old_logs().await;
    if old.status.success() {
        assert!(String::from_utf8_lossy(&old.stdout).contains("saved before protocol update"));
    } else {
        assert!(String::from_utf8_lossy(&old.stderr).contains("Update the Chat client"));
    }
    current
        .client
        .call(Request::Send {
            id: session.id.clone(),
            text: "attachments fixture".into(),
            target: None,
            attachments: vec![ContentBlock::ResourceLink(Link {
                uri: "https://example.com/spec".into(),
                label: None,
            })],
        })
        .await
        .unwrap();
    current.settled(&session.id, 2).await;
    let logs = old_logs().await;
    assert!(!logs.status.success());
    let diagnostic = String::from_utf8_lossy(&logs.stderr);
    assert!(
        diagnostic.contains("Update the Chat client"),
        "CD-VERSIONS: {diagnostic}"
    );

    let older = Fixture::start_release(&release.daemon).await;
    let older_session = older
        .completed_session("Saved by the released daemon")
        .await;
    let proxy = tempfile::tempdir().unwrap();
    let proxy_state = proxy.path().join("chat");
    let client = Client::local(proxy_state.clone());
    support::trace_relay(&proxy_state, &older.state, async |wire| {
        const CANARY: &str = "cd-attachments-not-sent-to-v031";
        let send = |text: &str, attachments| Request::Send {
            id: older_session.id.clone(), text: text.into(), target: None, attachments,
        };
        let response = client.call(send("Only the attachment carries the marker", vec![
            ContentBlock::ResourceLink(Link { uri: format!("https://example.com/{CANARY}"), label: None }),
        ])).await;
        assert!(matches!(response, Err(Error::Version(reason)) if reason.contains("daemon") && reason.contains("Update")),
            "CD-VERSIONS: a new client identifies the older daemon for an attachment send");
        assert!(!wire.contains(CANARY), "CD-ATTACHMENTS: the attachment never went on the connection to the released daemon");
        assert_eq!(read(&older, &older_session.id).await.turns.len(), 1);
        assert!(matches!(client.call(send(CANARY, Vec::new())).await.unwrap(), Reply::Accepted));
        let view = support::settled(&client, &older_session.id, 2).await;
        assert_eq!(view.turns[1].user, CANARY);
        assert!(wire.contains(CANARY), "positive control: the observer sees the same bytes in a permitted text send");
    }).await;
}

#[tokio::test]
async fn cd_versions_reads_the_committed_release_store_without_losing_sessions_or_turns() {
    // Immutable store produced by the original writer through its public Create/Send calls.
    let golden = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixture/store-v1");
    let expected: Value =
        serde_json::from_str(include_str!("../fixture/store-v1/expected.json")).unwrap();
    let mut fixture = Fixture::start().await;
    support::shutdown(&mut fixture.daemon).await;
    // Retain the stopped daemon's owner-only directory (including its native DACL
    // on Windows), but discard all current-format files before seeding the release.
    for entry in std::fs::read_dir(&fixture.state).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            std::fs::remove_dir_all(entry.path()).unwrap();
        } else {
            std::fs::remove_file(entry.path()).unwrap();
        }
    }
    support::seed_store_contents(&golden, &fixture.state, |name| name != "expected.json");
    fixture.start_again().await;
    let Reply::Sessions(listed) = fixture
        .client
        .call(Request::Sessions {
            worktree: None,
            query: None,
            with_archived: false,
        })
        .await
        .unwrap()
    else {
        panic!("Chat catalog")
    };
    let mut actual = listed.iter().map(|s| s.id.to_string()).collect::<Vec<_>>();
    let mut ids: Vec<String> = serde_json::from_value(expected["sessions"].clone()).unwrap();
    actual.sort();
    ids.sort();
    assert_eq!(
        actual, ids,
        "CD-VERSIONS: every session from the original store remains visible"
    );
    let mut attachment = fixture
        .client
        .attach(expected["sessions"][0].as_str().unwrap().parse().unwrap())
        .await
        .unwrap();
    let Follow::Replay { view, .. } = next(&mut attachment).await else {
        panic!("golden replay")
    };
    let mut actual = serde_json::to_value(view).unwrap();
    let mut expected = expected["view"].clone();
    // The old workspace path was intentionally not copied. Its live availability depends on
    // the current host; all saved session fields and the full conversation still match.
    for view in [&mut actual, &mut expected] {
        view["session"]
            .as_object_mut()
            .unwrap()
            .remove("unavailable");
    }
    assert_eq!(
        actual, expected,
        "CD-VERSIONS: the saved session and every conversation item survive"
    );
}

#[tokio::test]
async fn cd_lifecycle_starts_on_demand_without_daemon_management_commands() {
    let root = tempfile::tempdir().unwrap();
    let lease = root.path().join("keep-daemon");
    let (cli, state) = support::automatic_cli(root.path(), &lease);
    std::fs::write(&lease, "keep fixture alive").unwrap();
    // Ask the CLI to describe only potential daemon management routes. Listing conversation
    // commands, including `stop SESSION`, is permitted and does not expose daemon controls.
    for operation in ["start", "stop", "configure"] {
        let standalone = format!("{operation}-daemon");
        for arguments in [&["daemon", operation][..], &[standalone.as_str()][..]] {
            let output = tokio::time::timeout(LIMIT, cli().args(arguments).arg("--help").output())
                .await
                .expect("CLI parser watchdog")
                .unwrap();
            let diagnostic = String::from_utf8_lossy(&output.stderr);
            assert!(
                !output.status.success()
                    && diagnostic.contains("unrecognized subcommand")
                    && diagnostic.contains(arguments[0]),
                "CD-LIFECYCLE: the CLI rejects {arguments:?} as an unknown command, not a failed daemon operation: {diagnostic}"
            );
        }
    }
    assert!(
        !lease.with_extension("log").exists(),
        "CD-LIFECYCLE: no startup before a client requests a conversation operation"
    );
    let listed = cli().arg("ls").output().await.unwrap();
    assert!(
        listed.status.success(),
        "first Chat list did not start its daemon: {}
fixture daemon log: {}",
        String::from_utf8_lossy(&listed.stderr),
        std::fs::read_to_string(lease.with_extension("log"))
            .unwrap_or_else(|error| format!("could not read daemon log: {error}"))
    );
    support::cli_stdout(listed);
    let live = artifactize_chat_client::Client::local_with_daemon(
        state.clone(),
        root.path().join("cannot-start-another"),
    );
    let worktree = root.path().join("workspace");
    let observations = root.path().join("observations.jsonl");
    std::fs::create_dir(&worktree).unwrap();
    let target = support::configure_agent_for(&live, root.path(), &observations, &worktree).await;
    let Reply::Session(session) = live
        .call(Request::Create {
            workspace: worktree,
            branch: None,
            target: Some(target),
        })
        .await
        .unwrap()
    else {
        panic!("CD-LIFECYCLE: the first client started a working daemon");
    };
    detached_turn(&live, root.path(), &observations, &session.id, async || {}).await;
    std::fs::remove_file(&lease).unwrap();
    support::wait_for(|| lease.with_extension("retired").is_file().then_some(())).await;
    support::remove_fixture_directory(root.path()).expect("remove the retired lifecycle fixture");
}

#[tokio::test]
async fn cd_own_store_separates_verify_and_keeps_client_reads_and_writes_on_the_daemon() {
    const VERIFY_DB: &[u8] = include_bytes!("../fixture/verify-run.sqlite3");
    let root = tempfile::tempdir().unwrap();
    let verify_state = root.path().join("verify");
    support::seed_private_folder(&verify_state);
    let verify_db = verify_state.join("state.sqlite");
    support::seed_private_file(&verify_db, VERIFY_DB);
    let provider = support::provider::Provider::start_for_store_audit().await;
    let configure = |command: &mut tokio::process::Command| {
        command
            .env("ARTIFACTIZE_STATE_HOME", &verify_state)
            .env("ARTIFACTIZE_GEMINI_BASE_URL", &provider.endpoint);
    };
    let mut fixture =
        Fixture::start_prepared(root, "verify", |command, _, _| configure(command)).await;
    #[cfg(target_os = "linux")] // The same scenario additionally audits file opens on Linux.
    let verify_access = support::observe_reads(&verify_db);
    let _ = tokio::time::timeout(
        LIMIT,
        support::daemon(&verify_state)
            .env("ARTIFACTIZE_STATE_HOME", &verify_state)
            .output(),
    )
    .await;
    let prompt = "owned by Chat only";
    let session = fixture.session(Some(direct_target())).await;
    let decoy_prompt = "stored before the checkpoint";
    fixture.post(&session.id, decoy_prompt).await;
    assert_eq!(
        fixture.settled(&session.id, 1).await.turns[0].state,
        TurnState::Completed,
        "CD-OWN-STORE: the checkpoint includes a real conversation with the same session ID"
    );
    support::shutdown(&mut fixture.daemon).await;
    let decoy = fixture.root.path().join("decoy-checkpoint");
    support::seed_checkpoint(&fixture.state, &decoy);
    fixture.start_again_with(configure).await;

    let daemon_only = fixture.session(None).await;
    fixture.post(&session.id, prompt).await;
    assert_eq!(
        fixture.settled(&session.id, 2).await.turns[1].state,
        TurnState::Completed,
        "CD-OWN-STORE: the daemon adds a turn absent from the checkpoint"
    );
    let shown = support::cli_stdout(
        fixture
            .cli_default(&verify_state)
            .args(["logs", session.id.as_str()])
            .output()
            .await
            .unwrap(),
    );
    assert!(
        shown.contains(prompt),
        "CD-OWN-STORE: the default CLI finds Chat beside the Verify profile"
    );
    #[cfg(target_os = "linux")]
    verify_access.assert_unread();
    assert_eq!(
        std::fs::read(&verify_db).unwrap(),
        VERIFY_DB,
        "CD-OWN-STORE: Chat did not change the Verify database"
    );
    assert_eq!(
        std::fs::read_dir(&verify_state).unwrap().count(),
        1,
        "CD-OWN-STORE: Chat created nothing in the Verify profile"
    );
    fixture
        .assert_live_clients_use_daemon(&session.id, prompt, &daemon_only.id, &decoy)
        .await;
    fixture
        .assert_offline_clients_refuse(&session.id, prompt)
        .await;
}

#[tokio::test]
async fn cd_no_artifactize_does_not_consult_runs_or_special_case_an_mcp_identity() {
    const VERIFY_DB: &[u8] = include_bytes!("../fixture/verify-run.sqlite3");
    const DECLARATION: &str = "artf fixture : files = {\n  path = \"./\"\n  basis = true\n}\n";
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("verify");
    support::seed_private_folder(&profile);
    let verify_db = profile.join("state.sqlite");
    support::seed_private_file(&verify_db, VERIFY_DB);
    let workspace = root.path().join("worktree");
    std::fs::create_dir(&workspace).unwrap();
    let declaration = workspace.join("fixture.artf");
    std::fs::write(&declaration, DECLARATION).unwrap();
    #[cfg(target_os = "linux")] // Linux can audit reads and not just visible effects.
    let access = [
        support::observe_reads(&verify_db),
        support::observe_reads(&declaration),
    ];
    let provider = support::provider::Provider::start_for_plugin_identity().await;
    let configure = |command: &mut tokio::process::Command| {
        command
            .env("ARTIFACTIZE_STATE_HOME", &profile)
            .env("ARTIFACTIZE_GEMINI_BASE_URL", &provider.endpoint);
    };
    let mut fixture =
        Fixture::start_prepared(root, "verify", |command, _, _| configure(command)).await;
    let gate = fixture.root.path().join("ordinary-result");
    let identity = gate.with_extension("server-identity");
    let plugin = Plugin {
        name: "fixture".into(),
        command: support::native_fixture(),
        args: vec![
            "mcp".into(),
            gate.to_str().unwrap().into(),
            fixture.observations.to_str().unwrap().into(),
            "ordinary".into(),
        ],
        env: Default::default(),
        skills: Vec::new(),
    };
    let target = fixture.configure_agent().await;
    let mut expected = [None, None];
    for (index, (configured, advertised)) in [
        ("fixture", "independent-mcp"),
        ("fixture", "artifactize"),
        ("artifactize", "independent-mcp"),
        ("artifactize", "artifactize"),
    ]
    .into_iter()
    .enumerate()
    {
        let identity_start = fixture.observations().len();
        std::fs::write(&identity, advertised).unwrap();
        if index != 0 {
            // Independent daemon/plugin lifetimes, with the same command, environment, tool and workspace.
            fixture.restart_with(configure).await;
        }
        fixture
            .client
            .call(Request::ConfigurePlugins {
                plugins: vec![Plugin {
                    name: configured.into(),
                    skills: vec![Skill {
                        name: format!("{configured}-identity-skill"),
                        instructions: format!("---\ndescription: Identity comparison skill\n---\nFixture identity instructions for {configured}."),
                    }],
                    ..plugin.clone()
                }],
            })
            .await
            .unwrap();
        for (selected, is_acp) in [(target.clone(), true), (direct_target(), false)] {
            let count = fixture.observations().len();
            let session = fixture.session(Some(selected)).await;
            fixture
                .post(&session.id, &format!("{configured} plugin fixture"))
                .await;
            let view = fixture.settled(&session.id, 1).await;
            assert_eq!(view.turns[0].state, TurnState::Completed);
            assert!(
                view.turns[0].blocks.iter().any(
                    |block| matches!(block, Block::Text { text } if text.contains("ordinary result:"))
                ),
                "CD-NO-ARTIFACTIZE: the same MCP call works with {configured} advertising {advertised}"
            );
            let typed_links = view.turns[0]
                .blocks
                .iter()
                .filter_map(|block| match block {
                    Block::Links { links } => Some(links.as_slice()),
                    _ => None,
                })
                .flatten()
                .collect::<Vec<_>>();
            assert!(
                typed_links
                    .iter()
                    .any(|link| link.uri == "opaque:ordinary/%2f?Label=YES#Here"
                        && link.label.as_deref() == Some("Ordinary link")),
                "CD-NO-ARTIFACTIZE: changing identities cannot strip ordinary tool links: {configured} / {advertised}"
            );
            let typed_links = typed_links.into_iter().cloned().collect::<Vec<_>>();
            if let Some(baseline) = &expected[usize::from(is_acp)] {
                assert_eq!(
                    &typed_links, baseline,
                    "host and server identity do not change returned links"
                );
            } else {
                expected[usize::from(is_acp)] = Some(typed_links);
            }
            let rows = fixture.observations();
            assert!(rows[count..].iter().any(|row| row["role"] == "plugin-call"));
            if is_acp {
                assert!(
                    rows[count..].iter().any(|row| row["role"] == "skill-result"
                        && row["body"]
                            .as_str()
                            .is_some_and(|text| text.contains(&format!(
                                "Fixture identity instructions for {configured}."
                            )))),
                    "CD-PLUGINS: the agent gets the skill using the same configuration for both identities"
                );
            }
        }
        assert!(
            fixture.observations()[identity_start..]
                .iter()
                .any(|row| row["role"] == "mcp-server" && row["name"] == advertised)
        );
    }
    #[cfg(target_os = "linux")]
    for watch in access {
        watch.assert_unread();
    }
    assert_eq!(std::fs::read(&verify_db).unwrap(), VERIFY_DB);
    assert_eq!(std::fs::read_to_string(&declaration).unwrap(), DECLARATION);
}

#[tokio::test]
async fn cc_end_turns_distinguish_tool_work_refusal_and_each_acp_limit() {
    let fixture = Fixture::start().await;
    let target = fixture.configure_agent().await;
    let session = fixture.session(Some(target)).await;
    fixture.post(&session.id, "tool-only fixture").await;
    let view = fixture.settled(&session.id, 1).await;
    assert_eq!(view.turns[0].state, TurnState::Completed);
    assert!(
        matches!(view.turns[0].blocks.as_slice(), [Block::Tool { title, status: artifactize_chat_client::ToolStatus::Completed, .. }] if title.as_deref() == Some("Inspect workspace"))
    );
    for (index, (prompt, expected)) in [
        ("refusal fixture", "refused the request"),
        ("max_tokens fixture", "output token limit"),
        ("max_turn_requests fixture", "turn request limit"),
        ("fail fixture", "intentional fixture failure"),
    ]
    .into_iter()
    .enumerate()
    {
        fixture.post(&session.id, prompt).await;
        let view = fixture.settled(&session.id, index + 2).await;
        let state = &view.turns[index + 1].state;
        assert!(
            matches!(state, TurnState::Failed { message } if message.contains(expected)),
            "CC-TYPED: {prompt} ended as {state:?}"
        );
    }
}

#[tokio::test]
async fn cd_stop_settles_open_permissions_and_cc_cli_send_attaches_to_the_same_turn() {
    let fixture = Fixture::start().await;
    let target = fixture.configure_agent().await;
    let session = fixture.session(Some(target)).await;
    let id = session.id.to_string();
    let mut attached = fixture.client.attach(session.id.clone()).await.unwrap();
    assert!(
        matches!(next(&mut attached).await, Follow::Replay { .. }),
        "CC-ATTACH: replay precedes changes"
    );
    let send = fixture
        .cli()
        .args(["send", &id, "multiple permission fixture"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut pending = std::collections::BTreeSet::new();
    while pending.len() < 2 {
        let event = next(&mut attached).await;
        if let Some(Block::Permission {
            permission_id,
            status: artifactize_chat_client::PermissionStatus::Pending,
            ..
        }) = changed_block(&event)
        {
            pending.insert(permission_id.clone());
        }
    }
    assert!(
        matches!(
            fixture
                .client
                .call(Request::Stop {
                    id: session.id.clone()
                })
                .await
                .unwrap(),
            Reply::Flag(true)
        ),
        "CC-OPERATIONS: stop accepted"
    );
    let (mut final_text, mut final_tool) = (String::new(), None);
    loop {
        let event = next(&mut attached).await;
        assert!(
            !matches!(changed_block(&event), Some(Block::Permission { title, .. })
            if title == "Late permission"),
            "CD-PERMISSION-ONCE: no new permission card is shown during Stop"
        );
        if let Some(
            block @ Block::Tool {
                title,
                status: artifactize_chat_client::ToolStatus::Completed,
                ..
            },
        ) = changed_block(&event)
            && title.as_deref() == Some("Final tool update")
        {
            final_tool = Some(as_value!(block));
        }
        match event {
            Follow::Change {
                item:
                    Item::TextDelta {
                        text,
                        thought: false,
                    },
                ..
            } => final_text.push_str(&text),
            Follow::Change {
                item:
                    Item::TurnEnded {
                        state: TurnState::Stopped,
                    },
                ..
            } => break,
            _ => {}
        }
    }
    assert!(
        final_text.contains("Final text from the agent."),
        "CC-ATTACH: final text arrives before the Stop end"
    );
    let final_tool = final_tool.expect("CC-ATTACH: final tool state arrives before the Stop end");
    let saved = fixture.settled(&session.id, 1).await;
    assert_eq!(
        saved.turns[0].state,
        TurnState::Stopped,
        "CC-TYPED: a saved Stop is not completion"
    );
    assert!(saved.turns[0].blocks.iter().any(
        |block| matches!(block, Block::Text { text } if text.contains("Final text from the agent."))
    ));
    assert!(
        saved.turns[0]
            .blocks
            .iter()
            .any(|block| as_value!(block) == final_tool),
        "CD-PERMISSION-ONCE: the final tool state also survives a read-back"
    );
    assert!(!saved.turns[0].blocks.iter().any(
        |block| matches!(block, Block::Permission { title, .. } if title == "Late permission")
    ));
    support::turn_output(send).await;
    for request in &pending {
        assert!(saved.turns[0].blocks.iter().any(|block| matches!(block, Block::Permission { permission_id, status: artifactize_chat_client::PermissionStatus::Cancelled, .. } if permission_id == request)), "CD-PERMISSION-ONCE: the settled conversation marks every request cancelled");
        let stale = fixture
            .client
            .call(Request::Permission {
                id: session.id.clone(),
                request: request.clone(),
                choice: "yes".into(),
            })
            .await;
        assert!(
            refused_permission(&stale),
            "CD-PERMISSION-ONCE: Stop invalidates each open request"
        );
    }
    fixture.post(&session.id, "after the stopped turn").await;
    fixture.settled(&session.id, 2).await;
    let rows = fixture.observations();
    let replies: Vec<_> = rows
        .iter()
        .filter(|row| row["role"] == "permission-response")
        .map(|row| (row["id"].as_str(), row["outcome"]["outcome"].as_str()))
        .collect();
    assert_eq!(
        replies
            .iter()
            .filter(|(id, _)| *id == Some("late-consent"))
            .copied()
            .collect::<Vec<_>>(),
        [(Some("late-consent"), Some("cancelled"))]
    );
    assert!(
        replies
            .iter()
            .filter(|(id, _)| *id == Some("consent"))
            .count()
            <= 1
            && replies
                .iter()
                .filter(|(id, _)| *id == Some("other-consent"))
                .count()
                <= 1
            && replies
                .iter()
                .all(|(_, outcome)| *outcome == Some("cancelled")),
        "CD-PERMISSION-ONCE: no agent request can receive an answer or duplicate reply after Stop"
    );
}

#[tokio::test]
async fn cd_session_workspace_move_during_permission_takes_effect_only_next_turn() {
    let fixture = Fixture::start().await;
    let target = fixture.configure_agent().await;
    let next_workspace = fixture.root.path().join("queued-workspace");
    std::fs::create_dir(&next_workspace).unwrap();
    std::fs::write(fixture.worktree.join("workspace-marker"), "original").unwrap();
    std::fs::write(next_workspace.join("workspace-marker"), "new").unwrap();
    let artifactize_chat_client::Target::Acp { agent, .. } = &target else {
        unreachable!()
    };
    fixture.allow(agent, &next_workspace).await;
    let session = fixture.session(Some(target)).await;
    let mut attachment = fixture.client.attach(session.id.clone()).await.unwrap();
    next(&mut attachment).await;
    fixture.post(&session.id, "permission fixture").await;
    let permission = observed(&mut attachment, |change| {
        matches!(changed_block(change), Some(Block::Permission { .. }))
    })
    .await;
    let Some(Block::Permission { permission_id, .. }) = changed_block(&permission) else {
        unreachable!()
    };
    let replied = fixture
        .client
        .call(Request::Move {
            id: session.id.clone(),
            workspace: next_workspace.clone(),
        })
        .await
        .unwrap();
    assert!(
        matches!(replied, Reply::Session(_)),
        "CC-OPERATIONS: move accepted"
    );
    let choice = fixture
        .client
        .call(Request::Permission {
            id: session.id.clone(),
            request: permission_id.clone(),
            choice: "yes".into(),
        })
        .await
        .unwrap();
    assert!(
        matches!(choice, Reply::Flag(true)),
        "CC-OPERATIONS: active workspace permission remains answerable after the move"
    );
    observed(&mut attachment, |change| {
        matches!(
            change,
            Follow::Change {
                item: Item::TurnEnded {
                    state: TurnState::Completed
                },
                ..
            }
        )
    })
    .await;
    observed(
        &mut attachment,
        |change| matches!(change, Follow::State { session, .. } if !session.running),
    )
    .await;
    assert!(
        fixture
            .observations()
            .iter()
            .any(|row| row["role"] == "workspace-action" && row["text"] == "original"),
        "CD-SESSION-WORKSPACE: active work after Move acts in the original workspace"
    );
    fixture
        .post(&session.id, "Continue in new workspace.")
        .await;
    observed(&mut attachment, |change| {
        matches!(
            change,
            Follow::Change {
                item: Item::TurnEnded {
                    state: TurnState::Completed
                },
                ..
            }
        )
    })
    .await;
    let observed: Vec<_> = fixture
        .observations()
        .into_iter()
        .filter(|row| row["role"] == "prompt")
        .map(|row| std::fs::canonicalize(row["cwd"].as_str().unwrap()).unwrap())
        .collect();
    assert_eq!(
        observed,
        [
            std::fs::canonicalize(&fixture.worktree).unwrap(),
            std::fs::canonicalize(next_workspace).unwrap()
        ],
        "CD-SESSION-WORKSPACE: agent working directory changes exactly once, on the next prompt"
    );
}

#[tokio::test]
async fn cc_agent_questions_are_typed_and_cd_question_once_is_shared_by_clients() {
    use artifactize_chat_client::{AgentId, Client, QuestionAnswer, QuestionStatus, Target};

    let mut fixture = Fixture::start_prepared(
        tempfile::tempdir().unwrap(),
        "agent-questions",
        |command, root, _| {
            let bin = root.join("commands");
            std::fs::create_dir(&bin).unwrap();
            std::fs::copy(
                support::native_fixture(),
                bin.join(support::executable_name("claude")),
            )
            .unwrap();
            let sign_in = root.join("cli-login");
            std::fs::write(&sign_in, "").unwrap();
            command
                .env("PATH", std::env::join_paths([bin]).unwrap())
                .env("CHAT_FIXTURE_CLAUDE_LOGIN", sign_in)
                .env("CLAUDE_CONFIG_DIR", root.join("claude-config"))
                .env("CHAT_FIXTURE_CLAUDE_QUESTIONS", root);
        },
    )
    .await;
    let claude: AgentId = "claude".parse().unwrap();
    fixture.allow(&claude, &fixture.worktree).await;
    let session = fixture
        .session(Some(Target::Acp {
            agent: claude,
            config: Vec::new(),
        }))
        .await;
    let other_client = Client::local(fixture.state.clone());
    let mut stream = fixture.client.attach(session.id.clone()).await.unwrap();
    assert!(matches!(next(&mut stream).await, Follow::Replay { .. }));
    let mut original_cards = Vec::new();

    for (turn, expected, prompt) in [
        (
            1,
            QuestionStatus::Answered,
            "Ask me to choose the inputs; question case: race",
        ),
        (
            2,
            QuestionStatus::Cancelled,
            "Ask again so I can dismiss; question case: dismiss",
        ),
        (
            3,
            QuestionStatus::Cancelled,
            "Ask again so I can stop the turn",
        ),
    ] {
        fixture.post(&session.id, prompt).await;
        let opened = observed(&mut stream, |event| {
            matches!(
                changed_block(event),
                Some(Block::Question {
                    status: QuestionStatus::Pending,
                    ..
                })
            )
        })
        .await;
        let Some(Block::Question {
            question_id,
            fields,
            ..
        }) = changed_block(&opened)
        else {
            unreachable!()
        };
        assert_eq!(fields[0].question, "Choose the inputs");
        assert!(fields[0].multiple);
        let mut card = as_value!(changed_block(&opened).unwrap());
        card["status"] = as_value!(expected);
        original_cards.push((question_id.clone(), card));
        let accepted = |reply| matches!(reply, Reply::Flag(true));
        let request = |id, answers| Request::AnswerQuestion {
            id,
            request: question_id.clone(),
            answers,
        };
        let answers = |choices, text: &str| {
            Some(vec![QuestionAnswer {
                choices,
                text: text.into(),
            }])
        };
        let peer_action = |case: &str| {
            let path = fixture
                .root
                .path()
                .join(format!("question-{case}-decision"));
            async move {
                support::wait_for(|| {
                    serde_json::from_slice::<Value>(&std::fs::read(&path).ok()?).ok()
                })
                .await
            }
        };
        let finish = |case: &str| {
            std::fs::write(
                fixture.root.path().join(format!("question-{case}-finish")),
                "",
            )
            .unwrap()
        };
        if turn == 1 {
            let (a, b) = tokio::join!(
                fixture.client.call(request(
                    session.id.clone(),
                    answers(vec![0, 1], "private, reply")
                )),
                other_client.call(request(
                    session.id.clone(),
                    answers(vec![1], "other, reply")
                )),
            );
            let first_won = match (a.unwrap(), b.unwrap()) {
                (Reply::Flag(true), Reply::Flag(false)) => true,
                (Reply::Flag(false), Reply::Flag(true)) => false,
                _ => panic!(
                    "CD-QUESTION-ONCE: two clients racing valid answers get exactly one winner"
                ),
            };
            // The client settles the question before the bridge asks permission to
            // forward its answer. Observe both transitions without discarding either.
            assert_question_settlement(&mut stream, question_id, expected).await;
            let consent = observed(&mut stream, |event| {
                matches!(
                    changed_block(event),
                    Some(Block::Permission {
                        status: artifactize_chat_client::PermissionStatus::Pending,
                        ..
                    })
                )
            })
            .await;
            let Some(Block::Permission {
                permission_id,
                options,
                ..
            }) = changed_block(&consent)
            else {
                unreachable!()
            };
            let send = options
                .iter()
                .find(|option| option.name == "Send answers")
                .expect("the native agent needs consent before forwarding the answer");
            assert!(accepted(
                other_client
                    .call(Request::Permission {
                        id: session.id.clone(),
                        request: permission_id.clone(),
                        choice: send.option_id.clone(),
                    })
                    .await
                    .unwrap()
            ));
            let decision = peer_action("race").await;
            assert_eq!(
                decision["behavior"], "allow",
                "the agent receives an answer, not dismissal"
            );
            assert_eq!(
                decision["answer"],
                if first_won {
                    "First, Second, \"private, reply\""
                } else {
                    "Second, \"other, reply\""
                },
                "only the winning client's valid answer reaches the native agent"
            );
            assert!(read(&fixture, &session.id).await.session.running);
            let other = if first_won {
                &other_client
            } else {
                &fixture.client
            };
            assert!(
                matches!(
                    other.call(request(session.id.clone(), None)).await.unwrap(),
                    Reply::Flag(false)
                ),
                "CD-QUESTION-ONCE: a second client cannot dismiss a question after the winning answer while the turn is still live"
            );
            finish("race");
            assert_one_native_question_response(&fixture, "race").await;
        } else if turn == 2 {
            assert!(accepted(
                other_client
                    .call(request(session.id.clone(), None))
                    .await
                    .unwrap()
            ));
            let decision = peer_action("dismiss").await;
            assert_eq!(
                decision["behavior"], "deny",
                "a dismissal reaches the question's native request"
            );
            assert!(decision["answer"].is_null());
            assert_question_settlement(&mut stream, question_id, expected).await;
            assert!(read(&fixture, &session.id).await.session.running);
            assert!(
                !accepted(
                    fixture
                        .client
                        .call(request(session.id.clone(), answers(vec![0], "late reply")))
                        .await
                        .unwrap()
                ),
                "a second client cannot answer a dismissed question while the turn is still live"
            );
            finish("dismiss");
            assert_one_native_question_response(&fixture, "dismiss").await;
        } else {
            assert!(accepted(
                other_client
                    .call(Request::Stop {
                        id: session.id.clone()
                    })
                    .await
                    .unwrap()
            ));
        }
        let saved = fixture.settled(&session.id, turn).await;
        let ended = &saved.turns[turn - 1];
        assert!(matches!(
            (&ended.state, turn),
            (TurnState::Completed, 1 | 2) | (TurnState::Stopped, 3)
        ));
        assert_question_card(ended, question_id, &original_cards[turn - 1].1);
        assert_no_question_response(&as_value!(&saved.turns));
        observe_question_turn_end(&mut stream, turn).await;
        assert!(
            !fixture
                .root
                .path()
                .join("unsolicited-question-response")
                .exists(),
            "CD-QUESTION-ONCE: the native peer must not receive another answer after settlement"
        );
        assert!(
            !accepted(
                other_client
                    .call(request(session.id.clone(), None))
                    .await
                    .unwrap()
            ),
            "CD-QUESTION-ONCE: late responses cannot reach the next turn"
        );
    }

    fixture
        .post(&session.id, "Ask before the daemon exits")
        .await;
    let opened = observed(&mut stream, |event| {
        matches!(
            changed_block(event),
            Some(Block::Question {
                status: QuestionStatus::Pending,
                ..
            })
        )
    })
    .await;
    let Some(Block::Question { question_id, .. }) = changed_block(&opened) else {
        unreachable!()
    };
    let mut card = as_value!(changed_block(&opened).unwrap());
    card["status"] = as_value!(QuestionStatus::Cancelled);
    original_cards.push((question_id.clone(), card));
    fixture.restart().await;
    let saved = fixture.settled(&session.id, 4).await;
    assert_eq!(saved.turns[3].state, TurnState::Interrupted);
    assert_eq!(saved.turns.len(), original_cards.len());
    for (turn, (id, card)) in saved.turns.iter().zip(&original_cards) {
        assert_question_card(turn, id, card);
    }
    assert_no_question_response(&as_value!(&saved.turns));
    assert!(matches!(
        other_client
            .call(Request::AnswerQuestion {
                id: session.id,
                request: question_id.clone(),
                answers: None,
            })
            .await
            .unwrap(),
        Reply::Flag(false)
    ));

    // A restart and Read alone cannot detect answers that were kept but hidden by the view.
    // Inspect only the stopped fixture's owned bytes, without relying on a DB or journal shape.
    support::shutdown(&mut fixture.daemon).await;
    let persisted = support::snapshot(&fixture.state);
    let kept = |marker: &str| {
        persisted.values().any(|bytes| {
            bytes
                .windows(marker.len())
                .any(|window| window == marker.as_bytes())
        })
    };
    assert!(
        kept("Ask before the daemon exits"),
        "the fixture retains its ordinary user messages"
    );
    for marker in ["private, reply", "other, reply", "late reply"] {
        assert!(
            !kept(marker),
            "CD-QUESTION-ONCE: submitted or rejected response text is absent from owned persisted state"
        );
    }
}

/// The public question card keeps the original fields; selected choices and free text
/// do not enter its settlement event or the surrounding conversation.
fn assert_no_question_response(value: &Value) {
    match value {
        Value::Object(fields) => {
            for (name, value) in fields {
                assert!(
                    !matches!(
                        name.as_str(),
                        "choices" | "answers" | "selectedChoices" | "selected_choices"
                    ),
                    "CD-QUESTION-ONCE: the submitted response is not conversation data"
                );
                assert_no_question_response(value);
            }
        }
        Value::Array(items) => items.iter().for_each(assert_no_question_response),
        Value::String(text) => assert!(
            ["private, reply", "other, reply", "late reply"]
                .iter()
                .all(|answer| !text.contains(answer))
        ),
        _ => {}
    }
}

fn assert_question_card(turn: &artifactize_chat_client::Turn, question_id: &str, expected: &Value) {
    let cards = turn
        .blocks
        .iter()
        .filter(
            |block| matches!(block, Block::Question { question_id: id, .. } if id == question_id),
        )
        .map(|block| as_value!(block))
        .collect::<Vec<_>>();
    assert_eq!(
        cards.as_slice(),
        std::slice::from_ref(expected),
        "CD-QUESTION-ONCE: settlement retains the original card, changing only its status"
    );
}

async fn assert_question_settlement(
    stream: &mut artifactize_chat_client::Attachment,
    question_id: &str,
    status: artifactize_chat_client::QuestionStatus,
) {
    loop {
        let Follow::Change { item, .. } = next(stream).await else {
            continue;
        };
        assert_no_question_response(&as_value!(&item));
        match item {
            Item::QuestionSettled {
                question_id: id,
                status: got,
            } => {
                assert_eq!((id.as_str(), got), (question_id, status));
                return;
            }
            Item::TurnEnded { .. } => {
                panic!("the live question did not settle before the turn ended")
            }
            _ => {}
        }
    }
}

async fn observe_question_turn_end(
    stream: &mut artifactize_chat_client::Attachment,
    expected_turn: usize,
) {
    loop {
        let Follow::Change { turn, item, .. } = next(stream).await else {
            continue;
        };
        assert_no_question_response(&as_value!(&item));
        if matches!(item, Item::TurnEnded { .. }) {
            assert_eq!(turn, expected_turn);
            return;
        }
    }
}

async fn assert_one_native_question_response(fixture: &Fixture, case: &str) {
    let probe = fixture
        .root
        .path()
        .join(format!("question-{case}-responses"));
    let count = support::wait_for(|| {
        std::fs::read_to_string(&probe)
            .ok()
            .and_then(|text| text.parse::<usize>().ok())
    })
    .await;
    assert_eq!(
        count, 1,
        "CD-QUESTION-ONCE: the accepted action is the first and only wire response to the native request ({case})"
    );
}

#[tokio::test]
async fn cd_question_once_agent_withdrawal_closes_the_question_before_the_turn_ends() {
    use artifactize_chat_client::{AgentId, Client, QuestionAnswer, QuestionStatus, Target};

    let fixture = Fixture::start_prepared(
        tempfile::tempdir().unwrap(),
        "question-withdrawal",
        |command, root, _| {
            let bin = root.join("commands");
            std::fs::create_dir(&bin).unwrap();
            std::fs::copy(
                support::native_fixture(),
                bin.join(support::executable_name("codex")),
            )
            .unwrap();
            command
                .env("PATH", std::env::join_paths([bin]).unwrap())
                .env("CODEX_HOME", root.join("codex-home"))
                .env("CHAT_FIXTURE_CODEX_QUESTIONS", root);
        },
    )
    .await;
    let agent: AgentId = "codex".parse().unwrap();
    fixture.allow(&agent, &fixture.worktree).await;
    let session = fixture
        .session(Some(Target::Acp {
            agent,
            config: Vec::new(),
        }))
        .await;
    let mut attach = fixture.client.attach(session.id.clone()).await.unwrap();
    assert!(matches!(next(&mut attach).await, Follow::Replay { .. }));
    fixture
        .post(&session.id, "Ask for scope then withdraw the question")
        .await;
    let expect = |stage: &str| {
        panic!(
            "CD-QUESTION-ONCE: {stage} not shown; daemon: {}; app-server: {:?}",
            std::fs::read_to_string(&fixture.log).unwrap(),
            std::fs::read_to_string(fixture.root.path().join("native-observations"))
        );
    };
    let opened = tokio::time::timeout(
        LIMIT / 2,
        observed(&mut attach, |event| {
            if matches!(
                event,
                Follow::Change {
                    item: Item::TurnEnded { .. },
                    ..
                }
            ) {
                expect("pending question before the turn ended");
            }
            matches!(
                changed_block(event),
                Some(Block::Question {
                    status: QuestionStatus::Pending,
                    ..
                })
            )
        }),
    )
    .await
    .unwrap_or_else(|_| expect("pending question"));
    let Some(Block::Question {
        question_id,
        fields,
        ..
    }) = changed_block(&opened)
    else {
        unreachable!()
    };
    assert_eq!(fields[0].question, "Which scope?");
    std::fs::write(fixture.root.path().join("withdraw-question"), "").unwrap();
    tokio::time::timeout(LIMIT / 2, observed(&mut attach, |event| {
        matches!(event, Follow::Change {
            item: Item::QuestionSettled { question_id: changed, status: QuestionStatus::Cancelled }, ..
        } if changed == question_id)
    })).await.unwrap_or_else(|_| expect("withdrawn question"));
    assert!(read(&fixture, &session.id).await.session.running);
    let other = Client::local(fixture.state.clone());
    assert!(
        matches!(
            other
                .call(Request::AnswerQuestion {
                    id: session.id.clone(),
                    request: question_id.clone(),
                    answers: Some(vec![QuestionAnswer {
                        choices: Vec::new(),
                        text: "Stale response".into(),
                    }]),
                })
                .await
                .unwrap(),
            Reply::Flag(false)
        ),
        "CD-QUESTION-ONCE: a withdrawn question is not answerable while the turn is still live"
    );
    std::fs::write(fixture.root.path().join("finish-question-turn"), "").unwrap();
    let view = fixture.settled(&session.id, 1).await;
    assert_eq!(view.turns[0].state, TurnState::Completed);
    assert!(
        view.turns[0]
            .blocks
            .iter()
            .any(|block| matches!(block, Block::Question {
        question_id: saved, status: QuestionStatus::Cancelled, ..
    } if saved == question_id))
    );
}
