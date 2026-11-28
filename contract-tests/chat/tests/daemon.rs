use artifactize_chat_client::{
    Block, Follow, Item, Reply, Request, TaskStatus, TurnState,
    settings::{Plugin, Skill},
};
use serde_json::Value;
use std::time::Duration;
mod support;
use support::{Fixture, LIMIT, next, observed};

#[tokio::test]
async fn cd_single_owner_and_cc_operations_with_private_state() {
    let fixture = Fixture::start().await;
    let duplicate = support::daemon(&fixture.state).output().await.unwrap();
    assert!(
        !duplicate.status.success(),
        "CD-SINGLE-OWNER: a second owner must fail"
    );
    assert!(
        String::from_utf8_lossy(&duplicate.stderr).contains("already owns"),
        "CD-SINGLE-OWNER: duplicate start identifies ownership conflict"
    );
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
        std::fs::canonicalize(&moving.worktree).unwrap() == std::fs::canonicalize(moved).unwrap(),
        "CD-SESSION-WORKSPACE / CC-OPERATIONS"
    );
    assert!(
        matches!(fixture.client.call(Request::Projects { launch: None }).await.unwrap(), Reply::Projects(list) if list.sessions.iter().any(|row| row.id == session.id)),
        "CC-OPERATIONS: projects and sessions"
    );
    let target = fixture.configure_agent().await;
    let artifactize_chat_client::Target::Acp { agent, .. } = &target else {
        unreachable!()
    };
    fixture.allow(agent, &moving.worktree).await;
    assert!(
        matches!(fixture.client.call(Request::Choose { id: session.id.clone(), target }).await.unwrap(), Reply::Session(saved) if saved.target.is_some()),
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
        fixture
            .client
            .call(Request::Read { id: session.id })
            .await
            .is_err(),
        "CC-OPERATIONS: removal is durable"
    );
    assert!(
        fixture.worktree.read_dir().unwrap().next().is_none(),
        "CD-OWN-STORE: Chat state is not written into a workspace"
    );
}

#[tokio::test]
async fn cd_survives_clients_and_permission_once_with_cc_ordered_attach() {
    tokio::time::timeout(LIMIT, async {
        let fixture = Fixture::start().await;
        let target = fixture.configure_agent().await;
        let session = fixture.session(Some(target)).await;
        let mut early = fixture.client.attach(session.id.clone()).await.unwrap();
        assert!(matches!(next(&mut early).await, Follow::Replay { view, .. } if view.turns.is_empty()), "CC-ATTACH: empty replay first");
        fixture.post(&session.id, "permission fixture").await;
        let prompt = next(&mut early).await;
        assert!(matches!(prompt, Follow::Change { item: Item::User { text }, .. } if text == "permission fixture"), "CC-ATTACH / CC-TYPED: replay followed by first change");
        let permission = observed(&mut early, |event| matches!(changed_block(event), Some(Block::Permission { .. }))).await;
        let Some(Block::Permission { permission_id, .. }) = changed_block(&permission) else { unreachable!() };
        let permission_id = permission_id.clone();
        drop(early);
        let mut first = fixture.client.attach(session.id.clone()).await.unwrap();
        let mut second = fixture.client.attach(session.id.clone()).await.unwrap();
        let replay = next(&mut first).await;
        let parallel = next(&mut second).await;
        assert!(matches!(&replay, Follow::Replay { view, .. } if view.session.running && view.turns[0].user == "permission fixture"), "CD-SURVIVES-CLIENTS / CC-ATTACH");
        assert_eq!(serde_json::to_value(&replay).unwrap(), serde_json::to_value(parallel).unwrap(), "CC-MANY-CLIENTS");
        let respond = || Request::Permission { id: session.id.clone(), request: permission_id.clone(), choice: "yes".into() };
        let (left, right) = tokio::join!(fixture.client.call(respond()), fixture.client.call(respond()));
        assert_eq!([left, right].into_iter().filter(|answer| matches!(answer, Ok(Reply::Flag(true)))).count(), 1, "CD-PERMISSION-ONCE");
        for attachment in [&mut first, &mut second] {
            observed(attachment, |event| matches!(event, Follow::Change { item: Item::TurnEnded { state: TurnState::Completed }, .. })).await;
        }
        let Reply::View(view) = fixture.client.call(Request::Read { id: session.id }).await.unwrap() else { panic!("CC-OPERATIONS: read saved conversation") };
        let json = serde_json::to_string(&view).unwrap();
        assert!(!json.contains("CHAT-CONTRACT-e4d98bd0-secret") && !json.contains("UNEXPECTED_CREDENTIAL"), "CD-SCRUBBED: supplied credential withheld and explicit secret redacted");
        assert!(json.contains("[REDACTED]"), "CD-SCRUBBED: explicitly configured secret was handed to agent and scrubbed");
    }).await.unwrap();
}

#[tokio::test]
async fn cd_recovery_interrupts_and_reaps_an_agent_and_refuses_its_old_permission() {
    tokio::time::timeout(LIMIT, async {
        let mut fixture = Fixture::start().await;
        let target = fixture.configure_agent().await;
        let session = fixture.session(Some(target)).await;
        let mut attached = fixture.client.attach(session.id.clone()).await.unwrap();
        next(&mut attached).await;
        fixture.post(&session.id, "permission fixture").await;
        let permission = observed(&mut attached, |event| matches!(changed_block(event), Some(Block::Permission { .. }))).await;
        let Some(Block::Permission { permission_id, .. }) = changed_block(&permission) else { unreachable!() };
        let permission_id = permission_id.clone();
        let pid = fixture.observations().iter().find(|row| row["role"] == "agent").unwrap()["pid"].as_u64().unwrap() as u32;
        assert!(support::running(pid), "CD-RECOVERY: live pre-crash agent");
        fixture.restart().await;
        let mut after = fixture.client.attach(session.id.clone()).await.unwrap();
        assert!(matches!(next(&mut after).await, Follow::Replay { view, .. } if !view.session.running && matches!(view.turns[0].state, TurnState::Interrupted) && view.turns[0].user == "permission fixture"), "CD-RECOVERY: keep accepted conversation but never restart its turn");
        while support::running(pid) { tokio::time::sleep(Duration::from_millis(10)).await; }
        assert_eq!(fixture.observations().iter().filter(|row| row["role"] == "prompt").count(), 1, "CD-RECOVERY: no second prompt");
        let answer = fixture.client.call(Request::Permission { id: session.id, request: permission_id, choice: "yes".into() }).await;
        assert!(!matches!(answer, Ok(Reply::Flag(true))), "CD-PERMISSION-ONCE: refuse pre-restart permission");
    }).await.unwrap();
}

#[tokio::test]
async fn cd_plugins_and_task_completion_survive_daemon_restart_with_opaque_links() {
    tokio::time::timeout(LIMIT, async {
        let mut fixture = Fixture::start().await;
        let target = fixture.configure_agent().await;
        let gate = fixture.root.path().join("complete-task");
        let plugin = Plugin {
            name: "fixture".into(), command: support::native_fixture(),
            args: vec!["mcp".into(), gate.to_str().unwrap().into(), fixture.observations.to_str().unwrap().into()],
            env: Default::default(), skills: vec![Skill { name: "fixture-skill".into(), instructions: "Contract instruction available to the agent".into() }],
        };
        fixture.client.call(Request::ConfigurePlugins { plugins: vec![plugin] }).await.unwrap();
        let session = fixture.session(Some(target)).await;
        let mut attached = fixture.client.attach(session.id.clone()).await.unwrap();
        next(&mut attached).await;
        fixture.post(&session.id, "plugin fixture").await;
        let working = observed(&mut attached, |event| matches!(changed_block(event), Some(Block::Task { task }) if task.status == TaskStatus::Working)).await;
        assert!(matches!(changed_block(&working), Some(Block::Task { task }) if task.links[0].uri == "opaque:original/%2F?case=Yes#Here"), "CD-LINKS-OPAQUE / CD-TASKS");
        let initial = fixture.observations();
        assert!(initial.iter().any(|row| row["role"] == "extension" && row["tasks"] == true), "CD-TASKS: standard extension negotiated");
        assert!(initial.iter().any(|row| row["role"] == "prompt" && row["text"].as_str().unwrap().contains("Contract instruction available to the agent")), "CD-PLUGINS: configured skill is available to ACP target");
        assert!(initial.iter().any(|row| row["role"] == "plugin" && row["leak"] == false), "CD-SCRUBBED: managed secret not inherited by plugin");
        drop(attached);
        fixture.restart().await;
        let mut attached = fixture.client.attach(session.id.clone()).await.unwrap();
        next(&mut attached).await;
        std::fs::write(gate, "complete").unwrap();
        let completed = observed(&mut attached, |event| matches!(changed_block(event), Some(Block::Task { task }) if task.status == TaskStatus::Completed)).await;
        assert!(matches!(changed_block(&completed), Some(Block::Task { task }) if task.result.as_deref().is_some_and(|text| text.contains("durable tool result")) && task.links.iter().any(|link| link.uri == "uninterpreted:final/%2f")), "CD-TASKS / CD-LINKS-OPAQUE: completion after reconnect entails result and links");
        assert_eq!(fixture.observations().iter().filter(|row| row["role"] == "admitted-task").count(), 1, "CD-TASKS / CD-RECOVERY: poll the original Task without repeating its effect");
        fixture.post(&session.id, "Continue on request.").await;
        observed(&mut attached, |event| matches!(event, Follow::Change { item: Item::TurnEnded { state: TurnState::Completed }, .. })).await;
        assert!(fixture.observations().iter().any(|row| row["role"] == "prompt" && row["text"].as_str().is_some_and(|prompt| prompt.ends_with("Continue on request.") && prompt.contains("durable tool result"))), "CD-TASKS: the next explicit turn receives the completed result without resuming the interrupted turn");
    }).await.unwrap();
}

#[tokio::test]
async fn cc_cli_ls_logs_and_cd_ssh_same_relay_protocol() {
    let fixture = Fixture::start().await;
    let session = fixture.session(None).await;
    let id = session.id.to_string();
    let output = fixture.cli().args(["ls"]).output().await.unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains(&id),
        "CC-CLI: discovery uses the same daemon as the library"
    );
    let logs = fixture
        .cli()
        .args(["--json", "logs", &id])
        .output()
        .await
        .unwrap();
    assert!(logs.status.success(), "CC-CLI: logs");
    let json: Value = serde_json::from_slice(&logs.stdout).unwrap();
    assert_eq!(json["session"]["id"], id, "CC-ONE-SEAM / CC-CLI");
    use tokio::io::AsyncBufReadExt;
    let mut attached = fixture
        .cli()
        .args(["--json", "attach", &id])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut first = String::new();
    let mut messages = tokio::io::BufReader::new(attached.stdout.take().unwrap());
    tokio::time::timeout(LIMIT, messages.read_line(&mut first))
        .await
        .unwrap()
        .unwrap();
    let replay: Value = serde_json::from_str(&first).unwrap();
    assert!(
        replay["kind"] == "replay" && replay["view"]["session"]["id"] == id,
        "CC-CLI: attach replays the same session as logs"
    );
    attached.kill().await.unwrap();
    let remote = fixture.root.path().join("remote.chat");
    let mut remote_daemon = support::daemon(&remote).spawn().unwrap();
    support::await_daemon(&remote, &mut remote_daemon).await;
    support::install_ssh(fixture.root.path()).unwrap();
    let output = fixture
        .cli_remote()
        .args(["--json", "ls"])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "CC-REMOTE-SAME / CD-SSH: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["kind"], "sessions", "CC-REMOTE-SAME: same typed reply");
    assert!(
        json["data"].as_array().unwrap().is_empty(),
        "CD-SSH: remote uses the remote account's endpoint, not the local state"
    );
    let _ = remote_daemon.kill().await;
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
async fn cd_targets_and_cd_plugins_use_the_same_conversation_for_direct_provider() {
    tokio::time::timeout(LIMIT, async {
        let provider = support::provider::Provider::start().await;
        let fixture = Fixture::start_for(Some(&provider.endpoint)).await;
        let gate = fixture.root.path().join("finished-direct-task");
        std::fs::write(&gate, "already complete").unwrap();
        std::fs::write(fixture.worktree.join("notes.txt"), "direct-private-notes").unwrap();
        let plugin = Plugin {
            name: "fixture".into(), command: support::native_fixture(),
            args: vec!["mcp".into(), gate.to_str().unwrap().into(), fixture.observations.to_str().unwrap().into()],
            env: Default::default(), skills: vec![Skill { name: "fixture-skill".into(), instructions: "Contract instruction available to the direct model".into() }],
        };
        fixture.client.call(Request::ConfigurePlugins { plugins: vec![plugin] }).await.unwrap();
        let output = fixture.cli().args(["--json", "run"]).arg(&fixture.worktree).args(["Read notes, then use the plugin.", "--backend", "gemini", "--model", "gemini-2.5-flash"]).output().await.unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "CC-CLI / CD-TARGETS: {stdout} {}", String::from_utf8_lossy(&output.stderr));
        let session: Value = serde_json::from_str(stdout.lines().next().unwrap()).unwrap();
        let id = session["id"].as_str().unwrap().parse().unwrap();
        let Reply::View(view) = fixture.client.call(Request::Read { id }).await.unwrap() else { panic!("CC-ONE-SEAM: CLI-created session accessible by client API") };
        assert!(view.turns[0].blocks.iter().any(|block| matches!(block, Block::Task { task } if task.status == TaskStatus::Completed)), "CD-TASKS / CD-TARGETS: same Task records as ACP");
        assert!(view.turns[0].blocks.iter().any(|block| matches!(block, Block::Text { text } if text.contains("both workspace and plugin tool results reached the direct model"))), "CD-TARGETS / CD-TASKS: actual workspace file and completed plugin result reach the direct model");
        assert_eq!(view.turns[0].state, TurnState::Completed, "CC-TYPED: same final turn state as ACP");
    }).await.unwrap();
}

#[tokio::test]
async fn cd_versions_reject_an_incompatible_peer_without_changing_the_saved_session() {
    use artifactize_chat_client::{
        platform::Endpoint,
        wire::{self, Hello, REVISION, Welcome},
    };
    let fixture = Fixture::start().await;
    let session = fixture.session(None).await;
    let endpoint = Endpoint::for_state(&fixture.state).unwrap();
    let mut wrong = endpoint.connect().await.unwrap();
    wire::write(
        &mut wrong,
        &Hello {
            minimum: REVISION + 1,
            maximum: REVISION + 1,
        },
    )
    .await
    .unwrap();
    let response: Welcome = wire::read(&mut wrong).await.unwrap();
    assert!(
        response.revision.is_none() && response.maximum == REVISION,
        "CD-VERSIONS: a newer client can identify which side must be updated"
    );
    let mut same = endpoint.connect().await.unwrap();
    wire::write(
        &mut same,
        &Hello {
            minimum: REVISION,
            maximum: REVISION + 1,
        },
    )
    .await
    .unwrap();
    let response: Welcome = wire::read(&mut same).await.unwrap();
    assert_eq!(
        response.revision,
        Some(REVISION),
        "CD-VERSIONS: overlapping revisions work together"
    );
    assert!(
        matches!(fixture.client.call(Request::Read { id: session.id.clone() }).await.unwrap(), Reply::View(view) if view.session.id == session.id),
        "CD-VERSIONS: rejected and accepted handshakes leave the conversation intact"
    );
}

#[tokio::test]
async fn cd_lifecycle_starts_on_first_client_and_owns_only_its_state() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("private-chat");
    let independent = root.path().join("other-stack");
    std::fs::create_dir(&independent).unwrap();
    std::fs::write(independent.join("opaque.sqlite"), "private to another tool").unwrap();
    let lease = root.path().join("exercise");
    std::fs::write(&lease, "keep fixture alive").unwrap();
    let endpoint = artifactize_chat_client::platform::Endpoint::for_state(&state).unwrap();
    assert!(
        endpoint.connect().await.is_err(),
        "CD-LIFECYCLE: the daemon is initially absent"
    );
    let output = support::automatic_cli(root.path(), &lease)
        .arg("--state-dir")
        .arg(&state)
        .args(["--json", "ls"])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "CD-LIFECYCLE: a first request starts the daemon without any other setup: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        endpoint.connect().await.is_ok(),
        "CD-LIFECYCLE: daemon lives past the client"
    );
    assert_eq!(
        std::fs::read_to_string(independent.join("opaque.sqlite")).unwrap(),
        "private to another tool",
        "CD-OWN-STORE / CD-NO-ARTIFACTIZE: no other tool's state is inspected or changed"
    );
    std::fs::remove_file(lease).unwrap();
}

#[tokio::test]
async fn cd_stop_settles_open_permissions_and_cc_cli_send_attaches_to_the_same_turn() {
    let fixture = Fixture::start().await;
    let target = fixture.configure_agent().await;
    let session = fixture.session(Some(target)).await;
    let id = session.id.to_string();
    let send = fixture
        .cli()
        .args(["send", &id, "permission fixture"])
        .output()
        .await
        .unwrap();
    assert!(
        send.status.success(),
        "CC-CLI: send replies once the daemon accepts the turn"
    );
    let mut attached = fixture.client.attach(session.id.clone()).await.unwrap();
    let replay = next(&mut attached).await;
    let permission = match replay {
        Follow::Replay { view, .. } => {
            view.turns
                .iter()
                .flat_map(|turn| &turn.blocks)
                .find_map(|block| match block {
                    Block::Permission { permission_id, .. } => Some(permission_id.clone()),
                    _ => None,
                })
        }
        _ => panic!("CC-ATTACH: replay precedes every change"),
    };
    let permission = match permission {
        Some(permission) => permission,
        None => {
            let event = observed(&mut attached, |event| {
                matches!(changed_block(event), Some(Block::Permission { .. }))
            })
            .await;
            let Some(Block::Permission { permission_id, .. }) = changed_block(&event) else {
                unreachable!()
            };
            permission_id.clone()
        }
    };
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
    observed(&mut attached, |event| {
        matches!(
            event,
            Follow::Change {
                item: Item::TurnEnded {
                    state: TurnState::Stopped
                },
                ..
            }
        )
    })
    .await;
    let stale = fixture
        .client
        .call(Request::Permission {
            id: session.id,
            request: permission,
            choice: "yes".into(),
        })
        .await;
    assert!(
        !matches!(stale, Ok(Reply::Flag(true))),
        "CD-PERMISSION-ONCE: stopping invalidates all outstanding permissions"
    );
}

#[tokio::test]
async fn cd_session_workspace_move_during_permission_takes_effect_only_next_turn() {
    tokio::time::timeout(LIMIT, async {
        let fixture = Fixture::start().await;
        let target = fixture.configure_agent().await;
        let next_workspace = fixture.root.path().join("queued-workspace");
        std::fs::create_dir(&next_workspace).unwrap();
        let artifactize_chat_client::Target::Acp { agent, .. } = &target else { unreachable!() };
        fixture.allow(agent, &next_workspace).await;
        let session = fixture.session(Some(target)).await;
        let mut attachment = fixture.client.attach(session.id.clone()).await.unwrap();
        next(&mut attachment).await;
        fixture.post(&session.id, "permission fixture").await;
        let permission = observed(&mut attachment, |change| matches!(changed_block(change), Some(Block::Permission { .. }))).await;
        let Some(Block::Permission { permission_id, .. }) = changed_block(&permission) else { unreachable!() };
        let replied = fixture.client.call(Request::Move { id: session.id.clone(), workspace: next_workspace.clone() }).await.unwrap();
        assert!(matches!(replied, Reply::Session(active) if active.running && active.worktree == session.worktree), "CD-SESSION-WORKSPACE: pending move does not rebind the running turn");
        let choice = fixture.client.call(Request::Permission { id: session.id.clone(), request: permission_id.clone(), choice: "yes".into() }).await.unwrap();
        assert!(matches!(choice, Reply::Flag(true)), "CC-OPERATIONS: active workspace permission remains answerable after the move");
        observed(&mut attachment, |change| matches!(change, Follow::Change { item: Item::TurnEnded { state: TurnState::Completed }, .. })).await;
        observed(&mut attachment, |change| matches!(change, Follow::State { session, .. } if !session.running)).await;
        fixture.post(&session.id, "Continue in new workspace.").await;
        observed(&mut attachment, |change| matches!(change, Follow::Change { item: Item::TurnEnded { state: TurnState::Completed }, .. })).await;
        let observed: Vec<_> = fixture.observations().into_iter().filter(|row| row["role"] == "prompt").map(|row| std::fs::canonicalize(row["cwd"].as_str().unwrap()).unwrap()).collect();
        assert_eq!(observed, [std::fs::canonicalize(&fixture.worktree).unwrap(), std::fs::canonicalize(next_workspace).unwrap()], "CD-SESSION-WORKSPACE: agent working directory changes exactly once, on the next prompt");
    }).await.unwrap();
}
