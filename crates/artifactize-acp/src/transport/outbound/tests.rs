use super::*;
use crate::{
    State,
    catalog::{self, CustomAgent},
    platform,
    process::LiveChild,
    test_os,
    transport::verify_launch,
    trust,
};
use artifactize_foundation::platform::process::{ChildIdentity, child_identity};
use tokio::io::{AsyncReadExt, duplex};

#[tokio::test]
async fn workspace_send_requires_current_image_and_owner() {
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
            entrypoint_sha256: None,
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
            live: LiveChild::test_binding(image, owner),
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
