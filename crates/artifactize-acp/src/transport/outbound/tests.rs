use super::*;
use crate::{
    State,
    catalog::{self, CustomAgent},
    platform,
    process::LiveChild,
    test_os,
    transport::{VerifiedAcpLaunch, verify_launch},
    trust,
    wire::Connection,
};
use artifactize_foundation::platform::process::{ChildIdentity, child_identity};
use tokio::io::{AsyncReadExt, duplex};

async fn workspace_launch() -> (tempfile::TempDir, VerifiedAcpLaunch) {
    let root = test_os::tempdir();
    let cwd = root.path().join("workspace");
    let state = State::at(&root.path().join("state"));
    std::fs::create_dir(&cwd).unwrap();
    let current_exe = test_os::current_executable();
    let source = test_os::executable_named(root.path(), "test-agent");
    std::fs::copy(&current_exe, &source).unwrap();
    test_os::make_executable(&source);
    let agent_id = "test-agent".parse::<crate::AgentId>().unwrap();
    catalog::save_custom_agent(
        &state,
        Some(&cwd),
        CustomAgent {
            id: agent_id.clone(),
            name: "Test agent".into(),
            command: platform::path_text(&source),
            args: vec![],
            env: Default::default(),
            secret_env_keys: vec![],
            registry: None,
            entrypoint_sha256: Some(
                artifactize_foundation::platform::executable::Executable::open(&source)
                    .unwrap()
                    .sha256(),
            ),
        },
        Default::default(),
        &[],
    )
    .await
    .unwrap();
    let requirement = verify_launch(&state, &cwd, &agent_id)
        .unwrap()
        .err()
        .unwrap();
    trust::grant_trust(
        &state,
        Some(&cwd),
        requirement.agent_id,
        requirement.scope,
        requirement.fingerprint,
    )
    .await
    .unwrap();
    let launch = verify_launch(&state, &cwd, &agent_id).unwrap().unwrap();
    (root, launch)
}

#[tokio::test]
async fn workspace_send_requires_current_image_and_owner() {
    let (root, launch) = workspace_launch().await;
    let cwd = root.path().join("workspace");
    let current_exe = test_os::current_executable();
    let source = test_os::executable_named(root.path(), "test-agent");
    let environment = launch.spec.build_env(true);
    let workspace =
        platform::file_identity(&platform::open_verified_worktree(&cwd).unwrap()).unwrap();
    let owner = child_identity(std::process::id()).unwrap();
    let stale_owner = ChildIdentity {
        start_time: owner.start_time.wrapping_add(1),
        ..owner
    };
    let redactor = StreamRedactor::new(Vec::<String>::new());
    let frame = serde_json::json!({"jsonrpc": "2.0", "method": "session/prompt"});
    // Only the attestation varies: consent, launch inputs, cwd and wire sink remain valid.
    for (image, owner, allowed) in [
        (&current_exe, owner, true),
        (&source, owner, false),
        (&current_exe, stale_owner, false),
    ] {
        let authority = WorkspaceAuthority {
            launch: launch.clone(),
            worktree: cwd.clone(),
            workspace,
            environment: environment.clone(),
            stages: Vec::new(),
            live: Arc::new(LiveChild::test_binding(image, owner)),
        };
        let (stdin, mut receiver) = duplex(256);
        let mut outbound = Outbound::new(stdin, Authority::Workspace(Arc::new(authority)));
        let mut before_write_called = false;
        let result = outbound
            .send(&frame, "Test agent", &redactor, || {
                before_write_called = true;
                Ok(())
            })
            .await;
        drop(outbound);
        let mut received = String::new();
        receiver.read_to_string(&mut received).await.unwrap();
        if allowed {
            result.unwrap();
            assert_eq!(received, format!("{frame}\n"));
        } else {
            assert!(
                matches!(result, Err(Problem::Failed(message)) if message.contains("image or owner"))
            );
            assert!(received.is_empty());
        }
        assert_eq!(before_write_called, allowed);
    }
}

#[test]
fn cancel_reaches_the_agent_after_slow_workspace_revalidation() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .start_paused(true)
        .build()
        .unwrap()
        .block_on(async {
            let (root, launch) = workspace_launch().await;
            let cwd = root.path().join("workspace");
            let image = test_os::current_executable();
            let owner = child_identity(std::process::id()).unwrap();
            let authority = WorkspaceAuthority {
                environment: launch.spec.build_env(true),
                workspace: platform::file_identity(&platform::open_verified_worktree(&cwd).unwrap()).unwrap(),
                live: Arc::new(LiveChild::test_binding(&image, owner)),
                worktree: cwd,
                launch: launch.clone(),
                stages: Vec::new(),
            };
            let (client, mut agent) = duplex(256);
            let (reader, writer) = tokio::io::split(client);
            let mut connection = Connection::new(
                &launch.spec, reader, StreamRedactor::new(Vec::<String>::new()),
                Authority::Workspace(Arc::new(authority)), writer,
            );

            // Hold the only blocking worker so the real workspace check cannot start. Advance
            // past the cancel pipe deadline while there has been no attempt to write.
            let (occupied, ready) = tokio::sync::oneshot::channel();
            let (release, blocked) = std::sync::mpsc::channel();
            let worker = tokio::task::spawn_blocking(move || {
                occupied.send(()).unwrap();
                blocked.recv().unwrap();
            });
            ready.await.unwrap();
            {
                let mut cancel = std::pin::pin!(connection.send_cancel("fixture"));
                assert!(futures_util::poll!(&mut cancel).is_pending());
                tokio::time::advance(Duration::from_secs(1)).await;
                let expired = futures_util::poll!(&mut cancel).is_ready();
                release.send(()).unwrap();
                worker.await.unwrap();
                if !expired {
                    cancel.await;
                }
            }
            drop(connection);
            let mut input = String::new();
            agent.read_to_string(&mut input).await.unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&input).expect("the agent received session/cancel"),
                serde_json::json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": "fixture"}}),
            );
        });
}

#[tokio::test]
async fn a_checked_frame_can_only_be_written_to_its_own_pipe_before_another_check() {
    let (root, launch) = workspace_launch().await;
    let cwd = root.path().join("workspace");
    let authority = Arc::new(WorkspaceAuthority {
        environment: launch.spec.build_env(true),
        workspace: platform::file_identity(&platform::open_verified_worktree(&cwd).unwrap())
            .unwrap(),
        live: Arc::new(LiveChild::test_binding(
            &test_os::current_executable(),
            child_identity(std::process::id()).unwrap(),
        )),
        worktree: cwd,
        launch,
        stages: Vec::new(),
    });
    let redactor = StreamRedactor::new(Vec::<String>::new());
    let frame = serde_json::json!({"jsonrpc": "2.0", "id": 1, "result": {}});
    let (first, _) = duplex(256);
    let (second, mut receiver) = duplex(256);
    let mut first = Outbound::new(first, Authority::Workspace(authority.clone()));
    let mut second = Outbound::new(second, Authority::Workspace(authority));
    let foreign = first.recheck(None, &redactor).await.unwrap();
    let old = second.recheck(None, &redactor).await.unwrap();
    let next = second.recheck(None, &redactor).await.unwrap();
    for proof in [foreign, old] {
        assert!(
            second
                .send_rechecked(proof, &frame, "Test agent", STDIN_WRITE_TIMEOUT, || {
                    panic!(
                        "a check from a different pipe or earlier frame must not consume a grant"
                    )
                })
                .await
                .is_err()
        );
    }
    second
        .send_rechecked(next, &frame, "Test agent", STDIN_WRITE_TIMEOUT, || Ok(()))
        .await
        .unwrap();
    drop(second);
    let mut output = String::new();
    receiver.read_to_string(&mut output).await.unwrap();
    assert_eq!(output, format!("{frame}\n"));
}

#[tokio::test]
async fn each_workspace_wire_authority_check_builds_exactly_one_fresh_plan() {
    let (root, launch) = workspace_launch().await;
    let cwd = root.path().join("workspace");
    let authority = WorkspaceAuthority {
        environment: launch.spec.build_env(true),
        workspace: platform::file_identity(&platform::open_verified_worktree(&cwd).unwrap())
            .unwrap(),
        live: Arc::new(LiveChild::test_binding(
            &test_os::current_executable(),
            child_identity(std::process::id()).unwrap(),
        )),
        worktree: cwd,
        launch,
        stages: Vec::new(),
    };
    let redactor = StreamRedactor::new(Vec::<String>::new());
    for _ in 0..2 {
        let (checked, plans) = crate::launcher::count_plans(|| authority.check(&redactor));
        checked.unwrap();
        assert_eq!(plans, 1);
    }
}
