//! Agent setup through a real client/daemon pair, with native CLI and Registry peers.

use artifactize_chat_client::{
    AgentId, Client, Reply, Request, Target, TurnState,
    settings::{
        AgentAvailability, AgentTier, CustomAgent, DistributionKind, LoginState,
        RegistryInstallSpec, SignInState,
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
    assert_eq!(
        client
            .update_agent(agent.clone(), Some(fixture.worktree.clone()))
            .await
            .unwrap(),
        "2.1.336",
        "the reported version comes from the installed CLI, not the updater's stdout",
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
        let queued = tokio::spawn({
            let client = fixture.client.clone();
            let id = later.id.clone();
            async move {
                client
                    .call(Request::Send {
                        id,
                        text: "Later update contract turn".into(),
                        target: None,
                        attachments: Vec::new(),
                    })
                    .await
            }
        });
        fixture
            .post(&other.id, "Another agent runs while the CLI is updating.")
            .await;
        assert_eq!(
            fixture.settled(&other.id, 2).await.turns[1].state,
            TurnState::Completed
        );
        assert!(
            !root.join("later-turn-started").exists(),
            "CD-AGENT-UPDATE: no new same-agent turn during the updater"
        );
        assert!(!queued.is_finished());
        std::fs::write(root.join("release-update"), "").unwrap();
        assert_eq!(update.await.unwrap().unwrap(), "2.1.336");
        assert!(matches!(queued.await.unwrap().unwrap(), Reply::Accepted));
        assert_eq!(
            fixture.settled(&later.id, 1).await.turns[0].state,
            TurnState::Completed
        );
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
}

#[tokio::test]
async fn cc_operations_signs_a_custom_agent_in_with_the_acp_sign_in_it_offers() {
    let fixture = Fixture::start().await;
    let client = &fixture.client;
    let agent: AgentId = "sign-in-agent".parse().unwrap();
    // The agent keeps its own login, here a file only it writes.
    let login = fixture.root.path().join("agent-login");
    let saved = client
        .call(Request::AgentSave {
            agent: Box::new(CustomAgent {
                id: agent.clone(),
                name: "Sign-in agent".into(),
                command: native_fixture().to_str().unwrap().into(),
                args: vec!["agent-sign-in".into()],
                env: [("MOCK_SIGN_IN".into(), login.to_str().unwrap().into())].into(),
                registry: None,
                entrypoint_sha256: None,
                secret_env_keys: Vec::new(),
            }),
            secrets: Default::default(),
            remove_secrets: Vec::new(),
        })
        .await
        .unwrap();
    assert!(matches!(saved, Reply::CustomAgent(_)));
    let probe = || async {
        let Reply::AgentAvailability(probe) = client
            .call(Request::Probe {
                agent: agent.clone(),
                refresh: true,
            })
            .await
            .unwrap()
        else {
            panic!("CC-OPERATIONS: the agent's availability comes through the client");
        };
        *probe
    };
    let AgentAvailability::NotSetUp { auth_methods, .. } = probe().await else {
        panic!("CC-OPERATIONS: a signed-out agent is not set up");
    };
    assert_eq!(
        auth_methods
            .iter()
            .map(|method| method.id.as_str())
            .collect::<Vec<_>>(),
        ["fixture-browser"],
        "CC-OPERATIONS: the client lists the ACP sign-in the agent offers"
    );
    let agent = &agent;
    let sign_in = |method: &'static str| async move {
        let Reply::String(id) = client
            .call(Request::SignInStart {
                agent: agent.clone(),
                repo: None,
                method: Some(method.into()),
            })
            .await
            .unwrap()
        else {
            panic!("CC-OPERATIONS: an ACP sign-in starts through the client");
        };
        tokio::time::timeout(LIMIT, async {
            loop {
                match client
                    .call(Request::SignInState { id: id.clone() })
                    .await
                    .unwrap()
                {
                    Reply::Login(LoginState::Waiting) => tokio::time::sleep(LOGIN_CHECK).await,
                    Reply::Login(settled) => break settled,
                    _ => panic!("CC-OPERATIONS: the sign-in's state comes through the client"),
                }
            }
        })
        .await
        .expect("CC-OPERATIONS: an ACP sign-in settles")
    };
    assert!(
        matches!(sign_in("not-offered").await, LoginState::Failed { .. }),
        "CC-OPERATIONS: a way the agent did not offer signs nothing in"
    );
    assert!(!login.exists());
    assert!(
        matches!(sign_in("fixture-browser").await, LoginState::Completed),
        "CC-OPERATIONS: the agent signs itself in with the ACP sign-in chosen in the client"
    );
    assert_eq!(
        std::fs::read_to_string(&login).unwrap(),
        "fixture-browser",
        "the agent was asked to sign in with the chosen method"
    );
    assert!(
        matches!(probe().await, AgentAvailability::Ready { .. }),
        "CC-OPERATIONS: once signed in, the agent is ready"
    );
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
    let registry = Registry::start().await;
    let fixture = Fixture::start_prepared(
        tempfile::tempdir().unwrap(),
        "registry-install",
        |command, _, _| {
            command.env("NO_PROXY", "127.0.0.1");
        },
    )
    .await;
    let client = &fixture.client;
    let spec = RegistryInstallSpec {
        registry_id: "fixture-registry".parse().unwrap(),
        display_name: "Fixture Registry".into(),
        exact_version: "1.2.3".into(),
        platform: "fixture".into(),
        distribution_kind: DistributionKind::Binary,
        package_or_url: registry.url.clone(),
        args: vec![],
        env_pairs: Default::default(),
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
                .join("fixture-registry")
        ),
        "CC-OPERATIONS: the public entrypoint identifies the pinned version"
    );
    assert!(
        matches!(client.call(Request::Catalog).await.unwrap(), Reply::AgentCatalog(entries)
        if entries.iter().any(|row| row.id == spec.registry_id && row.tier == AgentTier::Registry && row.registry.as_ref() == Some(&spec))),
        "CC-OPERATIONS: catalog exposes the installed entry and its exact consented specification"
    );
}
