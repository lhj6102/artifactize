use super::{Error, Owner, Receipts};
use std::{io, time::Duration};

#[tokio::test]
async fn cancelled_await_keeps_owner_until_queued_sqlite_write_finishes() {
    const WATCHDOG: Duration = Duration::from_secs(10);
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let state = root.path().join("chat");
    let profile = root.path().join("verify-profile");
    let owner = Owner::take(&state, Some(&profile)).unwrap();
    let receipts = Receipts::new(owner.clone());
    let (started, writing) = tokio::sync::oneshot::channel();
    let (release, released) = std::sync::mpsc::channel();
    let rpc = tokio::spawn(async move {
        receipts
            .call(move |db| {
                let write = db.transaction()?;
                started.send(()).unwrap();
                if released.recv().is_ok() {
                    write.execute_batch("CREATE TABLE lease_test (committed INTEGER)")?;
                    write.commit()?;
                }
                Ok::<_, Error>(())
            })
            .await
    });
    tokio::time::timeout(WATCHDOG, writing)
        .await
        .unwrap()
        .unwrap();
    rpc.abort();
    assert!(rpc.await.unwrap_err().is_cancelled());
    drop(owner);
    assert!(
        matches!(Owner::take(&state, Some(&profile)), Err(error) if error.kind() == io::ErrorKind::AddrInUse)
    );
    release.send(()).unwrap();
    tokio::time::timeout(WATCHDOG, async {
        loop {
            match Owner::take(&state, Some(&profile)) {
                Ok(_owner) => break,
                Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                    tokio::task::yield_now().await
                }
                Err(error) => panic!("unexpected ownership failure: {error}"),
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn mcp_settings_survive_restart_and_never_return_their_secrets() {
    use artifactize_chat_client::mcp::{self, Scope, Transport};
    use std::collections::BTreeMap;

    const TOKEN: &str = "8sQ7";
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("chat");
    let plugin = "default-tools".parse::<mcp::Name>().unwrap();
    {
        let receipts = Receipts::new(Owner::take(&state, None).unwrap());
        // Open an actual schema-2 store, before the MCP migration runs.
        let db = super::sqlite::open(receipts.owner.clone()).unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch("CREATE TABLE chat_agent_catalogues(agent TEXT PRIMARY KEY, data TEXT NOT NULL);
                          CREATE TABLE chat_direct_defaults(backend TEXT PRIMARY KEY, data TEXT NOT NULL);
                          PRAGMA user_version=2;").unwrap();
        drop(db);
        let view = receipts
            .save_mcp(
                None,
                mcp::Edit {
                    name: "my-server".parse().unwrap(),
                    enabled: true,
                    scope: Scope::AllProjects,
                    transport: Transport::Http {
                        url: "https://example.invalid/mcp".parse().unwrap(),
                    },
                    secrets: BTreeMap::from([(
                        "Authorization".into(),
                        Some(format!("Bearer {TOKEN}")),
                    )]),
                },
            )
            .await
            .unwrap();
        assert_eq!(view.secret_keys, ["authorization"]);
        assert!(!serde_json::to_string(&view).unwrap().contains(TOKEN));
        receipts
            .enable_mcp_plugin(plugin.clone(), None, Some(false))
            .await
            .unwrap();
        receipts.close().await.unwrap();
    }

    let receipts = Receipts::new(Owner::take(&state, None).unwrap());
    let settings = receipts.mcp_settings(plugin, None).await.unwrap();
    assert!(!settings.plugin_enabled);
    assert_eq!(settings.servers.len(), 1);
    assert!(!serde_json::to_string(&settings).unwrap().contains(TOKEN));
    let mut server = settings.servers.into_iter().next().unwrap();
    let new_name = "renamed".parse::<mcp::Name>().unwrap();
    server = receipts
        .save_mcp(
            Some(server.name),
            mcp::Edit {
                name: new_name.clone(),
                enabled: true,
                scope: Scope::AllProjects,
                transport: server.transport,
                secrets: BTreeMap::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(server.name, new_name);
    assert_eq!(server.secret_keys, ["authorization"]);

    let selected = receipts
        .mcp_for_project(root.path(), &Default::default())
        .await
        .unwrap()
        .select(&[]);
    let inventory = selected.secrets();
    assert!(!inventory.scrub(TOKEN).contains(TOKEN));
    let (wire, _) = selected.for_agent(
        &[],
        artifactize_acp::transport::McpCapabilities {
            http: true,
            sse: false,
        },
    );
    assert!(!format!("{wire:?}").contains(TOKEN));
    assert_eq!(
        serde_json::to_value(&wire).unwrap()[0]["headers"][0]["value"],
        format!("Bearer {TOKEN}")
    );

    let removed_key = receipts
        .save_mcp(
            Some(new_name.clone()),
            mcp::Edit {
                name: new_name.clone(),
                enabled: true,
                scope: Scope::AllProjects,
                transport: server.transport,
                secrets: BTreeMap::from([("AUTHORIZATION".into(), None)]),
            },
        )
        .await
        .unwrap();
    assert!(removed_key.secret_keys.is_empty());
    assert!(
        !receipts
            .enable_mcp(new_name.clone(), false)
            .await
            .unwrap()
            .enabled
    );
    assert!(receipts.remove_mcp(new_name.clone()).await.unwrap());
    assert!(!receipts.remove_mcp(new_name).await.unwrap());
    receipts.close().await.unwrap();
}

#[tokio::test]
async fn project_scope_and_capabilities_select_the_next_acp_open() {
    use artifactize_acp::transport::{McpCapabilities, McpServer};
    use artifactize_chat_client::mcp::{
        self, AbsolutePath, Scope, SkipReason, Transport, TransportKind,
    };

    let root = tempfile::tempdir().unwrap();
    let here = root.path().join("here");
    let elsewhere = root.path().join("elsewhere");
    for project in [&here, &elsewhere] {
        std::fs::create_dir(project).unwrap();
    }
    let here = crate::workspace::canonical_target(&here).unwrap();
    let elsewhere = crate::workspace::canonical_target(&elsewhere).unwrap();
    let here_root = AbsolutePath::new(here.clone()).unwrap();
    let receipts = Receipts::new(Owner::take(&root.path().join("chat"), None).unwrap());
    let plugin = "default-tools".parse::<mcp::Name>().unwrap();
    let list = || receipts.mcp_settings(plugin.clone(), Some(here_root.clone()));
    assert!(list().await.unwrap().plugin_enabled);
    receipts
        .enable_mcp_plugin(plugin.clone(), Some(here_root.clone()), Some(false))
        .await
        .unwrap();
    assert!(!list().await.unwrap().plugin_enabled);
    let other = receipts
        .mcp_settings(
            plugin.clone(),
            Some(AbsolutePath::new(elsewhere.clone()).unwrap()),
        )
        .await
        .unwrap();
    assert!(other.plugin_enabled);
    receipts
        .enable_mcp_plugin(plugin, Some(here_root.clone()), None)
        .await
        .unwrap();

    let command =
        AbsolutePath::new(artifactize_chat_client::platform::current_executable().unwrap())
            .unwrap();
    let local = Transport::Stdio {
        command: command.clone(),
        args: vec!["--mcp".into()],
    };
    let http = Transport::Http {
        url: "https://example.invalid/mcp".parse().unwrap(),
    };
    let sse = Transport::Sse {
        url: "https://example.invalid/events".parse().unwrap(),
    };
    for (name, transport, scope, enabled) in [
        ("global", local.clone(), Scope::AllProjects, true),
        (
            "project-http",
            http,
            Scope::Projects {
                roots: vec![here_root.clone()],
            },
            true,
        ),
        (
            "project-sse",
            sse,
            Scope::Projects {
                roots: vec![here_root],
            },
            true,
        ),
        ("off", local, Scope::AllProjects, false),
    ] {
        receipts
            .save_mcp(
                None,
                mcp::Edit {
                    name: name.parse().unwrap(),
                    enabled,
                    scope,
                    transport,
                    secrets: Default::default(),
                },
            )
            .await
            .unwrap();
    }
    let relay = McpServer::Stdio {
        name: "default-tools".into(),
        command: command.as_path().to_owned(),
        args: vec![],
        env: vec![],
    };
    let select = |workspace: std::path::PathBuf| {
        let receipts = receipts.clone();
        async move {
            receipts
                .mcp_for_project(&workspace, &Default::default())
                .await
                .unwrap()
                .select(&[])
        }
    };
    let names = |servers: Vec<McpServer>| {
        servers
            .iter()
            .map(|server| server.name().to_owned())
            .collect::<Vec<_>>()
    };
    let (servers, state) = select(here).await.for_agent(
        std::slice::from_ref(&relay),
        McpCapabilities {
            http: true,
            sse: false,
        },
    );
    assert_eq!(names(servers), ["default-tools", "global", "project-http"]);
    assert_eq!(state.enabled_plugins, ["default-tools"]);
    assert_eq!(
        state.skipped,
        [mcp::SkippedServer {
            name: "project-sse".parse().unwrap(),
            transport: TransportKind::Sse,
            reason: SkipReason::UnsupportedTransport
        }]
    );
    let (servers, state) = select(elsewhere)
        .await
        .for_agent(&[], McpCapabilities::default());
    assert_eq!(names(servers), ["global"]);
    assert!(
        state.skipped.is_empty(),
        "out-of-scope and disabled servers are not capability failures"
    );
    receipts.close().await.unwrap();
}
