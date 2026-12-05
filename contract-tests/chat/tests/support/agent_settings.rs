//! Agent setup through a real client/daemon pair, with native CLI and Registry peers.

use artifactize_chat_client::{
    AgentId, Client, Reply, Request, Target, TurnState,
    settings::{
        AgentAvailability, AgentTier, DistributionKind, LoginState, RegistryInstallSpec,
        SignInState,
    },
};
use std::{path::Path, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

use crate::support::{Fixture, LIMIT, executable_name, native_fixture, native_path};

/// Poll only the observable daemon state; the interval does not determine the outcome.
const LOGIN_CHECK: Duration = Duration::from_millis(20);

async fn sign_in_state(client: &Client, agent: &AgentId) -> SignInState {
    let Reply::SignIn(status) = client
        .call(Request::SignInStatus {
            agent: agent.clone(),
            repo: None,
        })
        .await
        .unwrap()
    else {
        panic!("CC-OPERATIONS: sign-in status must come through the client");
    };
    status.state
}

#[tokio::test]
async fn cc_operations_updates_the_installed_cli_and_rechecks_its_version() {
    let fixture = Fixture::start_prepared(
        tempfile::tempdir().unwrap(),
        "agent-update",
        |command, root, _| {
            let bin = root.join("commands");
            std::fs::create_dir(&bin).unwrap();
            std::fs::copy(native_fixture(), bin.join(executable_name("claude"))).unwrap();
            command
                .env("PATH", std::env::join_paths([bin]).unwrap())
                .env("CHAT_FIXTURE_CLAUDE_LOGIN", root.join("cli-login"))
                .env("CHAT_FIXTURE_AGENT_UPDATE", root);
        },
    )
    .await;
    let agent: AgentId = "claude".parse().unwrap();
    let client = &fixture.client;
    let version = || async {
        let Reply::SignIn(status) = client
            .call(Request::SignInStatus {
                agent: agent.clone(),
                repo: None,
            })
            .await
            .unwrap()
        else {
            panic!("expected built-in CLI status");
        };
        status.version.unwrap()
    };
    assert_eq!(version().await, "2.1.335");
    let refusal = client
        .update_agent(agent.clone(), Some(fixture.root.path().join("commands")))
        .await
        .unwrap_err();
    assert!(
        refusal.to_string().contains("inside the workspace"),
        "{refusal}"
    );
    assert_eq!(version().await, "2.1.335");
    std::fs::copy(
        native_fixture(),
        fixture.worktree.join(executable_name("claude")),
    )
    .unwrap();
    let shadow = fixture.root.path().join("workspace-shadow-ran");
    assert!(!shadow.exists());
    assert_eq!(
        client
            .update_agent(agent.clone(), Some(fixture.worktree.clone()))
            .await
            .unwrap(),
        "2.1.336",
        "the reported version comes from the installed CLI, not the updater's stdout",
    );
    assert!(
        !shadow.exists(),
        "CC-OPERATIONS: the updater must not execute the workspace shadow, even just to read its version"
    );
    assert_eq!(version().await, "2.1.336");
    std::fs::write(fixture.root.path().join("fail-update"), "").unwrap();
    let failure = client.update_agent(agent.clone(), None).await.unwrap_err();
    assert!(
        failure
            .to_string()
            .contains("the fixture package manager refused the update"),
        "{failure}"
    );
    assert_eq!(
        version().await,
        "2.1.336",
        "an unsuccessful update releases admission"
    );
    let unknown = client
        .update_agent("not-built-in".parse().unwrap(), None)
        .await
        .unwrap_err();
    assert!(
        unknown.to_string().contains("not a built-in agent"),
        "{unknown}"
    );
}

#[tokio::test]
async fn cd_agent_update_waits_for_its_turns_and_leaves_other_agents_independent() {
    let fixture = Fixture::start_prepared(
        tempfile::tempdir().unwrap(),
        "agent-scheduling",
        |command, root, _| {
            let bin = root.join("commands");
            std::fs::create_dir(&bin).unwrap();
            std::fs::copy(native_fixture(), bin.join(executable_name("claude"))).unwrap();
            std::fs::write(root.join("hold-update"), "").unwrap();
            std::fs::write(root.join("cli-login"), "").unwrap();
            command
                .env("PATH", std::env::join_paths([bin]).unwrap())
                .env("CHAT_FIXTURE_CLAUDE_LOGIN", root.join("cli-login"))
                .env("CLAUDE_CONFIG_DIR", root.join("claude-config"))
                .env("CHAT_FIXTURE_AGENT_UPDATE", root);
        },
    )
    .await;
    let claude: AgentId = "claude".parse().unwrap();
    let target = Some(Target::Acp {
        agent: claude.clone(),
        config: Vec::new(),
    });
    fixture.allow(&claude, &fixture.worktree).await;
    let first = fixture.session(target.clone()).await;
    let later = fixture.session(target).await;
    let other_target = fixture.configure_agent().await;
    let other = fixture.session(Some(other_target)).await;
    let root = fixture.root.path();
    let observe = |marker: &'static str| async move {
        while !root.join(marker).is_file() {
            tokio::time::sleep(LOGIN_CHECK).await;
        }
    };
    tokio::time::timeout(LIMIT, async {
        fixture.post(&first.id, "First update contract turn").await;
        observe("first-turn-started").await;
        let update = tokio::spawn({
            let client = fixture.client.clone();
            let workspace = fixture.worktree.clone();
            async move { client.update_agent(claude, Some(workspace)).await }
        });
        fixture
            .post(
                &other.id,
                "Another agent runs while the first turn is held.",
            )
            .await;
        assert_eq!(
            fixture.settled(&other.id, 1).await.turns[0].state,
            TurnState::Completed
        );
        assert!(
            !root.join("update-started").exists(),
            "CD-AGENT-UPDATE: no updater during the active turn"
        );
        std::fs::write(root.join("release-first-turn"), "").unwrap();
        assert_eq!(
            fixture.settled(&first.id, 1).await.turns[0].state,
            TurnState::Completed
        );
        observe("update-started").await;
        // Observe the opaque Send bytes after they have been written to the daemon's
        // connection. A scheduled-but-never-polled client cannot pass the exclusion check.
        const HELD_SEND: &str = "Later update contract turn";
        let ingress = root.join("update-test-relay");
        crate::support::trace_relay(&ingress, &fixture.state, async |wire| {
            let queued = tokio::spawn({
                let client = Client::local(ingress.clone());
                let id = later.id.clone();
                async move {
                    client.call(Request::Send {
                        id, text: HELD_SEND.into(), target: None, attachments: Vec::new(),
                    }).await
                }
            });
            crate::support::wait_for(|| wire.forwarded(HELD_SEND).then_some(())).await;
            fixture.post(&other.id, "Another agent runs while the CLI is updating.").await;
            assert_eq!(fixture.settled(&other.id, 2).await.turns[1].state, TurnState::Completed);
            let Reply::View(held) = fixture.client.call(Request::Read { id: later.id.clone() }).await.unwrap()
            else { panic!("read the same-agent session while its updater is still gated") };
            assert!(!held.session.running && held.turns.is_empty(),
                "CD-AGENT-UPDATE: a submitted Send cannot start or record a turn while the updater owns its agent");
            assert!(!root.join("later-turn-started").exists(), "no same-agent prompt during the updater");
            std::fs::write(root.join("release-update"), "").unwrap();
            assert_eq!(update.await.unwrap().unwrap(), "2.1.336");
            match queued.await.unwrap() {
                Ok(Reply::Accepted) => {},
                Err(artifactize_chat_client::Error::Refused(_)) => {
                    // Exclusion is the contract, not how the daemon schedules a pending Send.
                    fixture.post(&later.id, HELD_SEND).await;
                }
                _ => panic!("CD-AGENT-UPDATE: the later Send was neither accepted nor refused"),
            }
            assert_eq!(fixture.settled(&later.id, 1).await.turns[0].state, TurnState::Completed);
        }).await;
    })
    .await
    .expect("CD-AGENT-UPDATE: turn and updater gates settle");
}

#[tokio::test]
async fn cc_operations_lists_agent_capabilities_and_uses_the_cli_login() {
    let fixture = Fixture::start_prepared(
        tempfile::tempdir().unwrap(),
        "agent-setup",
        |command, root, _| {
            let bin = root.join("commands");
            std::fs::create_dir(&bin).unwrap();
            std::fs::copy(native_fixture(), bin.join(executable_name("claude"))).unwrap();
            command
                .env("PATH", std::env::join_paths([bin]).unwrap())
                .env("CHAT_FIXTURE_CLAUDE_LOGIN", root.join("cli-login"));
        },
    )
    .await;
    let client = &fixture.client;
    let agent: AgentId = "claude".parse().unwrap();
    assert!(
        matches!(client.call(Request::Catalog).await.unwrap(), Reply::AgentCatalog(entries)
        if entries.iter().any(|row| row.id == agent && row.tier == AgentTier::Preset && row.command == "claude" && row.supports_update)),
        "CC-OPERATIONS: catalog lists the built-in CLI"
    );
    assert_eq!(
        sign_in_state(client, &agent).await,
        SignInState::SignedOut,
        "CC-OPERATIONS: signed-out CLI status"
    );
    let Reply::String(id) = client
        .call(Request::SignInStart {
            agent: agent.clone(),
            repo: None,
            method: None,
        })
        .await
        .unwrap()
    else {
        panic!("CC-OPERATIONS: CLI sign-in opens through the client");
    };
    let login = |id: String| async move { client.call(Request::SignInState { id }).await.unwrap() };
    tokio::time::timeout(LIMIT, async {
        loop {
            match login(id.clone()).await {
                Reply::Login(LoginState::Prompt { url, by_hand: true }) => {
                    assert_eq!(
                        url, "https://claude.example.test/authorize?code=1",
                        "CC-OPERATIONS: the client's prompt comes from the CLI"
                    );
                    break;
                }
                Reply::Login(LoginState::Waiting) => tokio::time::sleep(LOGIN_CHECK).await,
                _ => panic!("CC-OPERATIONS: expected the CLI's sign-in prompt"),
            }
        }
        assert!(
            matches!(
                client
                    .call(Request::SignInPaste {
                        id: id.clone(),
                        code: "fixture-authorization".into()
                    })
                    .await
                    .unwrap(),
                Reply::Flag(true)
            ),
            "CC-OPERATIONS: the client passes the sign-in code to the CLI"
        );
        loop {
            match login(id.clone()).await {
                Reply::Login(LoginState::Completed) => break,
                Reply::Login(LoginState::Waiting | LoginState::Prompt { .. }) => {
                    tokio::time::sleep(LOGIN_CHECK).await
                }
                _ => panic!("CC-OPERATIONS: the client's CLI sign-in should complete"),
            }
        }
    })
    .await
    .expect("CC-OPERATIONS: CLI sign-in must settle");
    assert_eq!(
        sign_in_state(client, &agent).await,
        SignInState::SignedIn {
            account: Some("coder@example.test".into())
        },
        "CC-OPERATIONS: the daemon reports the CLI's account"
    );
    assert!(
        matches!(client.call(Request::Probe { agent: agent.clone(), refresh: true }).await.unwrap(), Reply::AgentAvailability(probe)
        if matches!(&*probe, AgentAvailability::Ready { models, .. } if models.iter().any(|model| model.slug.as_str() == "fixture-claude"))),
        "CC-OPERATIONS: the client can discover the signed-in agent's Chat models"
    );
    assert!(
        matches!(client.call(Request::SignOut { agent: agent.clone(), repo: None }).await.unwrap(), Reply::SignIn(status)
        if status.state == SignInState::SignedOut),
        "CC-OPERATIONS: the CLI signs out through the client"
    );
    assert!(
        !fixture.root.path().join("cli-login").exists(),
        "the CLI actually logged out"
    );
    assert_eq!(sign_in_state(client, &agent).await, SignInState::SignedOut);
}

struct Registry {
    url: String,
    download: tokio::task::JoinHandle<()>,
}

impl Registry {
    async fn start() -> Self {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let url = format!("http://{}/fixture-agent", listener.local_addr().unwrap());
        let fixture = std::fs::read(native_fixture()).unwrap();
        let download = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut input = BufReader::new(&mut stream);
            loop {
                let mut line = String::new();
                if input.read_line(&mut line).await.unwrap() == 0 || line.trim().is_empty() {
                    break;
                }
            }
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                fixture.len()
            );
            stream.write_all(header.as_bytes()).await.unwrap();
            stream.write_all(&fixture).await.unwrap();
        });
        Self { url, download }
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        self.download.abort();
    }
}

#[tokio::test]
async fn cc_operations_installs_a_registry_agent_at_the_requested_exact_version() {
    let mut registry = Registry::start().await;
    let fixture = Fixture::start_prepared(
        tempfile::tempdir().unwrap(),
        "registry-install",
        |command, _, _| {
            command.env("NO_PROXY", "127.0.0.1");
        },
    )
    .await;
    let client = &fixture.client;
    let login = fixture.root.path().join("registry-agent-login");
    let spec = RegistryInstallSpec {
        registry_id: "fixture-registry".parse().unwrap(),
        display_name: "Fixture Registry".into(),
        exact_version: "1.2.3".into(),
        platform: "fixture".into(),
        distribution_kind: DistributionKind::Binary,
        package_or_url: registry.url.clone(),
        args: vec!["agent".into()],
        env_pairs: [
            ("FIXTURE_ACP_LOGIN".into(), login.to_str().unwrap().into()),
            (
                "MOCK_OBSERVATIONS".into(),
                fixture.observations.to_str().unwrap().into(),
            ),
        ]
        .into(),
        build_scripts_allowed: false,
        artifact_sha256: None,
        allow_unsigned_digest: true,
    };
    let rejected = client
        .call(Request::Install {
            spec: Box::new(RegistryInstallSpec {
                exact_version: "latest".into(),
                ..spec.clone()
            }),
        })
        .await;
    assert!(
        rejected.is_err(),
        "CC-OPERATIONS: a floating version is not a pinned install"
    );
    let Reply::CustomAgent(installed) = tokio::time::timeout(
        LIMIT,
        client.call(Request::Install {
            spec: Box::new(spec.clone()),
        }),
    )
    .await
    .unwrap()
    .unwrap() else {
        panic!("CC-OPERATIONS: the client gets the installed Registry agent");
    };
    let path = native_path(&installed.command);
    assert!(
        path.ends_with(
            Path::new("fixture-registry")
                .join("1.2.3")
                .join(executable_name("fixture-registry"))
        ),
        "CC-OPERATIONS: the public entrypoint identifies the pinned version"
    );
    assert!(
        matches!(client.call(Request::Catalog).await.unwrap(), Reply::AgentCatalog(entries)
        if entries.iter().any(|row| row.id == spec.registry_id && row.tier == AgentTier::Registry && row.registry.as_ref() == Some(&spec))),
        "CC-OPERATIONS: catalog exposes the installed entry and its exact consented specification"
    );
    tokio::time::timeout(LIMIT, &mut registry.download)
        .await
        .unwrap()
        .unwrap();
    let agent = spec.registry_id;
    fixture.allow(&agent, &fixture.worktree).await;
    let probe = || {
        client.call(Request::Probe {
            agent: agent.clone(),
            refresh: true,
        })
    };
    let Reply::AgentAvailability(before) = probe().await.unwrap() else {
        panic!("CC-OPERATIONS: installed agent availability");
    };
    let AgentAvailability::NotSetUp { auth_methods, .. } = &*before else {
        panic!("CC-OPERATIONS: the downloaded agent should ask for sign-in: {before:?}");
    };
    assert_eq!(
        auth_methods
            .iter()
            .map(|method| method.id.as_str())
            .collect::<Vec<_>>(),
        ["browser", "device"]
    );
    let Reply::String(id) = client
        .call(Request::SignInStart {
            agent: agent.clone(),
            repo: Some(fixture.worktree.clone()),
            method: Some(auth_methods[1].id.clone()),
        })
        .await
        .unwrap()
    else {
        panic!("CC-OPERATIONS: select the Registry agent's offered sign-in method");
    };
    crate::support::wait_for_async(async || {
        match client
            .call(Request::SignInState { id: id.clone() })
            .await
            .unwrap()
        {
            Reply::Login(LoginState::Completed) => Some(()),
            Reply::Login(LoginState::Waiting) => None,
            Reply::Login(state) => {
                panic!("CC-OPERATIONS: Registry ACP sign-in did not finish: {state:?}")
            }
            _ => panic!("CC-OPERATIONS: expected Registry ACP login state"),
        }
    })
    .await;
    assert_eq!(
        std::fs::read_to_string(login).unwrap(),
        "device",
        "the installed executable received the selected ACP method"
    );
    assert!(
        matches!(probe().await.unwrap(), Reply::AgentAvailability(availability)
        if matches!(&*availability, AgentAvailability::Ready { .. }))
    );
}
