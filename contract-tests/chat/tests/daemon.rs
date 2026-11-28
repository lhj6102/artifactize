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
    let duplicate = {
        let _runtime = support::relocate_runtime(&fixture.endpoint, fixture.root.path());
        let mut duplicate = support::daemon(&fixture.state);
        support::different_temp_root(&mut duplicate, fixture.root.path());
        tokio::time::timeout(LIMIT, duplicate.output())
            .await
            .expect("CD-SINGLE-OWNER: a second owner must end, not begin serving")
            .unwrap()
    };
    assert!(
        !duplicate.status.success(),
        "CD-SINGLE-OWNER: second daemon refused"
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
        matches!(fixture.client.call(Request::Projects { launch: None }).await.unwrap(), Reply::Projects(list) if list.sessions.iter().any(|row| row.id == session.id) && list.branches.iter().any(|branch| branch.place == moving.branch)),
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

#[tokio::test]
async fn cd_survives_clients_and_stays_alive_until_a_detached_turn_finishes() {
    let mut fixture = Fixture::start().await;
    let target = fixture.configure_agent().await;
    let session = fixture.session(Some(target)).await;
    let mut attached = fixture.client.attach(session.id.clone()).await.unwrap();
    assert!(matches!(next(&mut attached).await, Follow::Replay { .. }));
    fixture.post(&session.id, "disconnected fixture").await;
    observed(&mut attached, |event| matches!(event, Follow::Change { item: Item::User { text }, .. } if text == "disconnected fixture")).await;
    support::wait_for(|| {
        fixture
            .observations()
            .into_iter()
            .find(|row| row["role"] == "waiting-for-gate")
    })
    .await;
    drop(attached);
    // Both the one-shot Send and the last live attachment are closed before the fixture
    // may continue. Wait for its work before making any new Chat request.
    std::fs::write(fixture.root.path().join("release-agent"), "release turn").unwrap();
    support::wait_for(|| {
        fixture
            .observations()
            .into_iter()
            .find(|row| row["role"] == "finished-detached")
    })
    .await;
    assert!(
        fixture.daemon.try_wait().unwrap().is_none(),
        "CD-SURVIVES-CLIENTS: original daemon stayed alive"
    );
    let saved = fixture.settled(&session.id).await;
    assert_eq!(saved.turns[0].state, TurnState::Completed);
    assert!(saved.turns[0].blocks.iter().any(|block| matches!(block, Block::Text { text } if text.contains("progress after every client disconnected"))));
}

#[tokio::test]
async fn cd_permission_once_the_first_answer_wins_and_only_it_reaches_the_agent() {
    let fixture = Fixture::start().await;
    let target = fixture.configure_agent().await;
    let session = fixture.session(Some(target)).await;
    let mut attached = fixture.client.attach(session.id.clone()).await.unwrap();
    next(&mut attached).await;
    fixture.post(&session.id, "permission fixture").await;
    let mut prefix = Vec::new();
    let permission = loop {
        let event = next(&mut attached).await;
        match &event {
            Follow::Change {
                item: Item::User { text },
                ..
            } if text == "permission fixture" => prefix.push("user"),
            Follow::Change {
                item: Item::TextDelta { text, .. },
                ..
            } if text.contains("begin.") => prefix.push("answer"),
            _ => match changed_block(&event) {
                Some(Block::Plan { .. }) => prefix.push("plan"),
                Some(Block::Permission { permission_id, .. }) => break permission_id.clone(),
                _ => {}
            },
        }
    };
    assert_eq!(
        prefix,
        ["user", "answer", "plan"],
        "CC-TYPED: separate plans and permission cards follow the user message"
    );
    let other = artifactize_chat_client::Client::local(fixture.state.clone());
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
    assert!(
        matches!(
            fixture.client.call(response("yes")).await,
            Ok(Reply::Flag(true))
        ),
        "CD-PERMISSION-ONCE: the first answer was recorded"
    );
    assert!(
        refused_permission(&other.call(response("no")).await),
        "CD-PERMISSION-ONCE: a later different answer is refused"
    );
    assert_eq!(
        fixture.settled(&session.id).await.turns[0].state,
        TurnState::Completed
    );
    for stream in [&mut attached, &mut other_view] {
        observed(stream, |event| matches!(event, Follow::State { session, .. } if !session.running && !session.waiting_permission)).await;
    }
    // A second prompt on the same peer proves that it drained the input after the first
    // answer. Its outer read loop also records any unsolicited/duplicate consent reply.
    fixture.post(&session.id, "fail fixture").await;
    let view = fixture.settled(&session.id).await;
    assert!(
        matches!(view.turns[1].state, TurnState::Failed { .. }),
        "CC-TYPED: failure is distinct from completion, Stop or interruption"
    );
    let rows = fixture.observations();
    assert_eq!(
        rows.iter().filter(|row| row["role"] == "agent").count(),
        1,
        "the post-permission barrier used the same warm peer"
    );
    let outcomes: Vec<_> = rows
        .iter()
        .filter(|row| row["role"] == "permission-response")
        .map(|row| row["outcome"]["optionId"].as_str())
        .collect();
    assert_eq!(
        outcomes,
        [Some("yes")],
        "CD-PERMISSION-ONCE: no duplicate, losing, or cancelled answer reached the agent"
    );
}

#[tokio::test]
async fn cc_attach_joins_replay_and_live_items_in_the_daemons_order_for_each_client() {
    let fixture = Fixture::start().await;
    let target = fixture.configure_agent().await;
    let session = fixture.session(Some(target)).await;
    fixture.post(&session.id, "backpressure fixture").await;
    let baseline = fixture.settled(&session.id).await;
    assert_eq!(baseline.turns[0].state, TurnState::Completed);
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
    loop {
        let event = next(&mut first).await;
        record_change(&mut live_first, &event);
        if marker(&event) == Some("order-0") {
            break;
        }
    }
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
    let replay = view_order(&view.turns[1]);
    std::fs::write(gate.with_extension("finish"), "finish").unwrap();
    async fn finish(
        attached: &mut artifactize_chat_client::Attachment,
        seen: &mut Vec<(u64, Ordered)>,
    ) {
        let mut idle = false;
        let mut complete = false;
        while !idle || !complete {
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
                Follow::State { session, .. } if !session.running => idle = true,
                Follow::Replay { .. } => panic!("CC-ATTACH: duplicate replay"),
                _ => {}
            }
        }
    }
    let mut live_second = Vec::new();
    tokio::join!(
        finish(&mut first, &mut live_first),
        finish(&mut second, &mut live_second)
    );
    let saved = fixture.settled(&session.id).await;
    assert_eq!(saved.turns[1].user, "ordered fixture");
    let authority = view_order(&saved.turns[1]).collect::<Vec<_>>();
    assert_eq!(
        authority
            .iter()
            .filter_map(|item| match item {
                Ordered::Tool(id) => Some(id.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        (0..=32).map(|i| format!("order-{i}")).collect::<Vec<_>>(),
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
        live_second,
        live_first
            .into_iter()
            .filter(|(sequence, _)| *sequence > cursor)
            .collect::<Vec<_>>(),
        "CC-MANY-CLIENTS: same ordered live suffix at the replay cursor"
    );
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Ordered {
    User(String),
    Text(String),
    Tool(String),
    End(TurnState),
}

fn view_order(turn: &artifactize_chat_client::Turn) -> impl Iterator<Item = Ordered> + use<> {
    let mut items = vec![Ordered::User(turn.user.clone())];
    items.extend(turn.blocks.iter().map(|block| match block {
        Block::Text { text } => Ordered::Text(text.clone()),
        Block::Tool {
            call_id: Some(id), ..
        } => Ordered::Tool(id.clone()),
        other => panic!("unexpected ordered fixture block: {other:?}"),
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
        Item::User { text } => Ordered::User(text.clone()),
        Item::TextDelta {
            text,
            thought: false,
        } => Ordered::Text(text.clone()),
        Item::Block { .. } => Ordered::Tool(marker(event).expect("fixture tool call").to_owned()),
        Item::TurnEnded { state } => Ordered::End(state.clone()),
        other => panic!("unexpected ordered fixture change: {other:?}"),
    };
    assert!(seen.last().is_none_or(|(previous, _)| previous < sequence));
    seen.push((*sequence, item));
}

#[tokio::test]
async fn cd_recovery_interrupts_and_reaps_an_agent_and_refuses_its_old_permission() {
    let mut fixture = Fixture::start().await;
    tokio::time::timeout(LIMIT, async {
        std::fs::write(fixture.root.path().join("agent-alive"), "the agent ignores transport EOF").unwrap();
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
        assert!(matches!(next(&mut after).await, Follow::Replay { view, .. } if !view.session.running && matches!(view.turns[0].state, TurnState::Interrupted) && view.turns[0].user == "permission fixture" && view.turns[0].blocks.iter().any(|block| matches!(block, Block::Text { text } if text.contains("begin.")))), "CD-RECOVERY: keep accepted conversation but never restart its turn");
        while support::running(pid) { tokio::time::sleep(Duration::from_millis(10)).await; }
        assert_eq!(fixture.observations().iter().filter(|row| row["role"] == "prompt").count(), 1, "CD-RECOVERY: no second prompt");
        let answer = fixture.client.call(Request::Permission { id: session.id, request: permission_id, choice: "yes".into() }).await;
        assert!(refused_permission(&answer), "CD-PERMISSION-ONCE: healthy successor refuses pre-restart permission");
    }).await.unwrap();
}

#[tokio::test]
async fn cd_plugins_and_task_completion_survive_daemon_restart_with_opaque_links() {
    let mut fixture = Fixture::start().await;
    tokio::time::timeout(LIMIT, async {
        let target = fixture.configure_agent().await;
        let gate = fixture.root.path().join("complete-task");
        let plugin = Plugin {
            name: "fixture".into(), command: support::native_fixture(),
            args: vec!["mcp".into(), gate.to_str().unwrap().into(), fixture.observations.to_str().unwrap().into(), "unauthorized".into()],
            env: Default::default(), skills: vec![Skill { name: "fixture-skill".into(), instructions: "---\nname: fixture-skill\ndescription: ACP fixture skill description\n---\nContract instruction available to the agent".into() }],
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
        assert!(initial.iter().any(|row| row["role"] == "prompt" && row["text"].as_str().is_some_and(|text| text.contains("ACP fixture skill description") && !text.contains("Contract instruction available to the agent"))));
        assert!(initial.iter().any(|row| row["role"] == "skill-result" && row["body"] == "Contract instruction available to the agent"), "CD-PLUGINS: ACP target loads the skill body from the daemon on demand");
        drop(attached);
        fixture.restart().await;
        std::fs::write(gate, "complete").unwrap();
        support::wait_for(|| fixture.observations().into_iter().find(|row| row["role"] == "task-polled-to-end")).await;
        // A separate read through the daemon waits for the saved completion, not merely
        // the plugin replying to its last poll.
        tokio::time::timeout(LIMIT, async {
            loop {
                let view = fixture.settled(&session.id).await;
                if view.turns[0].blocks.iter().any(|b| matches!(b, Block::Task { task } if task.status == TaskStatus::Completed)) { break; }
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        let mut attached = fixture.client.attach(session.id.clone()).await.unwrap();
        let Follow::Replay { view, .. } = next(&mut attached).await else { panic!("CC-ATTACH"); };
        assert!(view.turns[0].blocks.iter().any(|block| matches!(block, Block::Task { task }
            if task.status == TaskStatus::Completed
                && task.result.as_deref().is_some_and(|text| text.contains("durable tool result"))
                && task.links.iter().any(|link| link.uri == "uninterpreted:final/%2f" && link.label.as_deref() == Some("Result"))
                && task.links.iter().any(|link| link.uri == "opaque:original/%2F?case=Yes#Here" && link.label.as_deref() == Some("Open fixture"))
        )), "CD-TASKS / CD-LINKS-OPAQUE: recovery finishes with no attached client and replays both exact links");
        assert_eq!(fixture.observations().iter().filter(|row| row["role"] == "admitted-task").count(), 1, "CD-TASKS / CD-RECOVERY: poll the original Task without repeating its effect");
        fixture.post(&session.id, "Continue on request.").await;
        observed(&mut attached, |event| matches!(event, Follow::Change { item: Item::TurnEnded { state: TurnState::Completed }, .. })).await;
        assert!(fixture.observations().iter().any(|row| row["role"] == "prompt" && row["text"].as_str().is_some_and(|prompt| prompt.ends_with("Continue on request.") && prompt.contains("durable tool result"))), "CD-TASKS: the next explicit turn receives the completed result without resuming the interrupted turn");
    }).await.unwrap();
}

#[tokio::test]
async fn cd_scrubbed_checks_every_live_change_log_and_plugin_launch() {
    let fixture = Fixture::start().await;
    let target = fixture.configure_agent().await;
    let gate = fixture.root.path().join("complete-task");
    std::fs::write(&gate, "complete").unwrap();
    let installed = support::installed_mcp(fixture.root.path());
    let plugin = |name: &str, role: &str, env| Plugin {
        name: name.into(),
        command: if role == "authorized" {
            installed.clone()
        } else {
            support::native_fixture()
        },
        args: vec![
            "mcp".into(),
            gate.to_str().unwrap().into(),
            fixture.observations.to_str().unwrap().into(),
            role.into(),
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
        plugin("unrelated", "unauthorized", Default::default()),
        plugin(
            "artifactize",
            "authorized",
            [("ANTHROPIC_API_KEY".into(), support::PLUGIN_SECRET.into())].into(),
        ),
    ];
    assert!(matches!(
        fixture
            .client
            .call(Request::ConfigurePlugins { plugins })
            .await
            .unwrap(),
        Reply::Accepted
    ));
    for _ in 0..2 {
        let session = fixture.session(Some(target.clone())).await;
        let mut stream = fixture.client.attach(session.id.clone()).await.unwrap();
        support::scrubbed(&serde_json::to_string(&next(&mut stream).await).unwrap());
        fixture.post(&session.id, "plugin fixture").await;
        let view = fixture.settled(&session.id).await;
        assert_eq!(
            view.turns[0].state,
            TurnState::Completed,
            "observations: {:?}",
            fixture
                .observations()
                .into_iter()
                .filter(|row| row["role"] == "plugin-error")
                .collect::<Vec<_>>()
        );
        let live = support::live_turn(&mut stream, TurnState::Completed).await;
        assert!(
            live.iter().any(|event| event["kind"] == "textDelta"
                && event["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("durable tool result"))),
            "CD-TASKS: the current ACP turn receives the completed MCP result"
        );
        let saved = fixture.settled(&session.id).await;
        support::scrubbed(&serde_json::to_string(&saved).unwrap());
        let typed_plugin_call = |block: &Block| {
            matches!(block, Block::Tool { name, plugin_name: Some(plugin), tool_name: Some(tool), .. }
            if name == "artifactize__fixture_tool" && plugin == "artifactize" && tool == "fixture_tool")
        };
        assert!(
            saved.turns[0].blocks.iter().any(typed_plugin_call),
            "CC-TYPED: ACP replay preserves the separate names"
        );
        assert!(
            live.iter()
                .filter_map(|item| serde_json::from_value::<Block>(item["block"].clone()).ok())
                .any(|block| typed_plugin_call(&block)),
            "CC-TYPED: ACP live changes also provide the names"
        );
        assert!(saved.turns[0].blocks.iter().any(|block| matches!(block, Block::Links { links }
            if links.iter().any(|link| link.uri == "opaque:ordinary/%2f?Label=YES#Here" && link.label.as_deref() == Some("Ordinary link")))),
            "CD-LINKS-OPAQUE: ordinary tool links also replay with exact URI and label");
    }
    let rows = fixture.observations();
    let initialized: Vec<_> = rows
        .iter()
        .filter(|row| row["role"] == "installed-plugin")
        .collect();
    assert!(
        initialized.len() >= 2
            && initialized.iter().all(|row| std::path::Path::new(
                row["executable"].as_str().unwrap()
            ) == installed.canonicalize().unwrap()),
        "CD-PLUGINS: an installed Artifactize-like server initializes and can relaunch itself with adjacent resources"
    );
    let launches: Vec<_> = rows.iter().filter(|row| row["role"] == "plugin").collect();
    for label in ["authorized", "unauthorized"] {
        assert!(
            launches.iter().filter(|row| row["label"] == label).count() >= 2,
            "CD-PLUGINS / CD-NO-ARTIFACTIZE: the same plugin declaration works for both sessions, whether or not named Artifactize"
        );
    }
    assert!(
        launches.iter().all(|row| row["ambient"] == false
            && row["agent_only"] == false
            && row["direct_only"] == false
            && row["grantsMatch"] == true
            && row["authorized"] == (row["label"] == "authorized")),
        "CD-SCRUBBED: every plugin gets only its own grant, never the agent's or ambient credentials"
    );
    let agents: Vec<_> = rows.iter().filter(|row| row["role"] == "agent").collect();
    assert!(
        !agents.is_empty()
            && agents.iter().all(|row| row["authorized"] == true
                && row["ambient"] == false
                && row["direct_only"] == false
                && row["grantsMatch"] == true
                && row["plugin_only"] == false),
        "CD-SCRUBBED: each agent gets only its own grant"
    );
    assert!(
        rows.iter()
            .filter(|row| row["role"] == "prompt")
            .all(|row| {
                let prompt = row["text"].as_str().unwrap();
                prompt.contains("Use the unrelated skill")
                    && prompt.contains("Use the artifactize skill")
                    && !prompt.contains("Instruction for")
            })
    );
    assert!(
        rows.iter()
            .filter(|row| row["role"] == "plugin-result" && row["has_result"] == true)
            .count()
            == 2
    );
    fixture.assert_logs_scrubbed();
}

#[tokio::test]
async fn cc_cli_lists_reads_and_attaches_through_the_client_seam() {
    let fixture = Fixture::start().await;
    let session = fixture
        .completed_session("conversation via local CLI")
        .await;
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
    assert_eq!(json["session"]["id"], id, "CC-CLI");
    assert_eq!(json["turns"][0]["user"], "conversation via local CLI");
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
async fn cd_targets_and_cd_plugins_use_the_same_conversation_for_direct_provider() {
    let provider = support::provider::Provider::start().await;
    let fixture = Fixture::start_for(Some(&provider.endpoint)).await;
    tokio::time::timeout(LIMIT, async {
        let gate = fixture.root.path().join("finished-direct-task");
        std::fs::write(&gate, "already complete").unwrap();
        std::fs::write(fixture.worktree.join("notes.txt"), "direct-private-notes").unwrap();
        let plugin = Plugin {
            name: "fixture__server".into(), command: support::native_fixture(),
            args: vec!["mcp".into(), gate.to_str().unwrap().into(), fixture.observations.to_str().unwrap().into(), "unauthorized".into()],
            env: Default::default(), skills: vec![Skill { name: "fixture-skill".into(), instructions: format!("---\nname: fixture-skill\ndescription: {}\n---\n{}", support::provider::SKILL_DESCRIPTION, support::provider::SKILL_BODY) }],
        };
        fixture.client.call(Request::ConfigurePlugins { plugins: vec![plugin] }).await.unwrap();
        for _ in 0..2 {
            let output = fixture.cli().args(["--json", "run"]).arg(&fixture.worktree).args(["Read notes, then use the plugin.", "--backend", "gemini", "--model", "gemini-2.5-flash"]).output().await.unwrap();
            let stdout = support::cli_stdout(output);
            let session: Value = serde_json::from_str(stdout.lines().next().unwrap()).unwrap();
            let id = session["id"].as_str().unwrap().parse().unwrap();
            let Reply::View(view) = fixture.client.call(Request::Read { id }).await.unwrap() else { panic!("CC-CLI: CLI-created session accessible by client API") };
            assert!(view.turns[0].blocks.iter().any(|block| matches!(block, Block::Task { task } if task.status == TaskStatus::Completed)), "CD-TASKS / CD-TARGETS: same Task records as ACP");
            assert!(view.turns[0].blocks.iter().any(|block| matches!(block, Block::Text { text } if text.contains("both workspace and plugin tool results reached the direct model"))), "CD-TARGETS / CD-TASKS: actual workspace file and completed plugin result reach the direct model");
            assert_eq!(view.turns[0].state, TurnState::Completed, "CC-TYPED: same final turn state as ACP");
            assert!(view.turns[0].blocks.iter().any(|block| matches!(block, Block::Tool { name, result: Some(_), .. } if name == "read")),
                "CC-TYPED: ordinary workspace tool calls and results are not flattened to text");
            assert!(view.turns[0].blocks.iter().any(|block| matches!(block, Block::Tool { name, plugin_name: Some(plugin), tool_name: Some(tool), result: Some(_), .. }
                if name == "fixture__server__fixture_tool" && plugin == "fixture__server" && tool == "fixture_tool")), "CC-TYPED: direct provider tool identity is separate and survives replay");
            support::scrubbed(&serde_json::to_string(&view).unwrap());
        }
        let launches: Vec<_> = fixture.observations().into_iter().filter(|row| row["role"] == "plugin").collect();
        assert!(launches.len() >= 2 && launches.iter().all(|row| row["authorized"] == false && row["agent_only"] == false && row["ambient"] == false && row["direct_only"] == false && row["grantsMatch"] == true));
        fixture.assert_logs_scrubbed();
    }).await.unwrap();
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
                    query: None
                })
                .await
                .unwrap(),
            Reply::Sessions(_)
        ),
        "CD-LOCAL-ONLY-USER: owning user continues to reach its endpoint"
    );
}

async fn remote_fixture() -> (Fixture, Fixture) {
    let local = Fixture::start().await;
    let remote = Fixture::start().await;
    support::install_ssh(local.root.path()).unwrap();
    (local, remote)
}

#[tokio::test]
async fn cc_remote_same_and_cc_cli_reach_the_populated_remote_daemon() {
    let (local, remote) = remote_fixture().await;
    tokio::time::timeout(LIMIT, async {
        let local_id = local.session(None).await.id;
        let remote_id = remote.session(None).await.id;
        remote.configure_agent().await;
        support::assert_no_network(local.daemon.id().unwrap());
        support::assert_no_network(remote.daemon.id().unwrap());
        let cli = || local.cli_remote(&remote.endpoint);
        let output = cli().args(["--json", "ls"]).output().await.unwrap();
        let listed = support::cli_json(output);
        assert_eq!(
            listed["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            [remote_id.as_str()]
        );
        let run = cli()
            .args(["--json", "run"])
            .arg(&remote.worktree)
            .args(["first remote prompt", "--agent", "fixture-agent"])
            .output()
            .await
            .unwrap();
        let run = support::cli_stdout(run);
        let row: Value = serde_json::from_str(run.lines().next().unwrap()).unwrap();
        let id = row["id"].as_str().unwrap();
        let parsed = id.parse().unwrap();
        let send = cli()
            .args(["send", id, "second remote prompt"])
            .output()
            .await
            .unwrap();
        support::cli_stdout(send);
        let mut attached = cli()
            .args(["--json", "attach", id])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        use tokio::io::{AsyncBufReadExt, BufReader};
        let mut lines = BufReader::new(attached.stdout.take().unwrap()).lines();
        let mut terminal = false;
        tokio::time::timeout(LIMIT, async {
            let replay: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(replay["view"]["turns"][0]["user"], "first remote prompt");
            terminal |= replay["view"]["turns"][1]["state"]["kind"] == "completed";
            while !terminal {
                let value: Value =
                    serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                terminal = value["item"]["kind"] == "turnEnded"
                    && value["item"]["state"]["kind"] == "completed";
            }
        })
        .await
        .unwrap();
        attached.kill().await.unwrap();
        let remote_logs =
            support::cli_json(cli().args(["--json", "logs", id]).output().await.unwrap());
        let local_logs = support::cli_json(
            remote
                .cli()
                .args(["--json", "logs", id])
                .output()
                .await
                .unwrap(),
        );
        assert_eq!(
            remote_logs, local_logs,
            "CC-REMOTE-SAME: remote and local see the same saved conversation"
        );
        assert_eq!(remote_logs["turns"][1]["user"], "second remote prompt");
        assert!(matches!(
            local.client.call(Request::Read { id: parsed }).await,
            Err(artifactize_chat_client::Error::Refused(_))
        ));
        assert_ne!(id, local_id.as_str());
        support::assert_no_network(remote.daemon.id().unwrap());
    })
    .await
    .expect("remote CLI watchdog");
}

#[tokio::test]
async fn cd_versions_negotiate_compatible_and_incompatible_wire_revisions() {
    let (local, remote) = remote_fixture().await;
    let session = remote
        .completed_session("saved before protocol update")
        .await;
    let id = session.id.as_str();
    let cli = |release| {
        let mut command = local.cli_remote(&remote.endpoint);
        command
            .args(["--json", "logs", id])
            .env("CHAT_FIXTURE_VERSION", release);
        command
    };
    let before = support::cli_json(
        local
            .cli_remote(&remote.endpoint)
            .args(["--json", "logs", id])
            .output()
            .await
            .unwrap(),
    );
    assert_eq!(before["turns"][0]["user"], "saved before protocol update");
    assert_eq!(before["turns"][0]["state"]["kind"], "completed");
    for (release, side) in [("older", "daemon"), ("newer", "client")] {
        let refused = cli(release).output().await.unwrap();
        assert!(!refused.status.success());
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains(&format!("Update the Chat {side}")),
            "CD-VERSIONS: mismatch names the side the user must update"
        );
    }
    let after = support::cli_json(cli("compatible").output().await.unwrap());
    assert_eq!(
        before, after,
        "CD-VERSIONS: a compatible wire range returns the same conversation"
    );
}

#[tokio::test]
async fn cd_versions_reads_the_committed_release_store_without_losing_sessions_or_turns() {
    // Immutable store produced by the original writer through its public Create/Send calls.
    const GOLDEN_DB: &[u8] = include_bytes!("../fixture/store-v1/sessions.sqlite3");
    const GOLDEN_ID: &str = "chat-9c86c5c7-5d7c-40aa-a37e-c7dfb1bdec0a";
    const GOLDEN_TURN: &[u8] = include_bytes!(
        "../fixture/store-v1/chat-sessions/chat-9c86c5c7-5d7c-40aa-a37e-c7dfb1bdec0a.jsonl"
    );
    let expected: Value =
        serde_json::from_str(include_str!("../fixture/store-v1/expected.json")).unwrap();
    let mut fixture = Fixture::start().await;
    support::shutdown(&mut fixture.daemon).await;
    // The stopped fixture daemon supplied an owner-only directory, including the native
    // inherited DACL on Windows. No application storage implementation writes the fixture.
    let db = fixture.state.join("sessions.sqlite3");
    std::fs::remove_file(&db).unwrap();
    support::seed_private_file(&db, GOLDEN_DB);
    let transcripts = fixture.state.join("chat-sessions");
    support::seed_private_folder(&transcripts);
    support::seed_private_file(&transcripts.join(format!("{GOLDEN_ID}.jsonl")), GOLDEN_TURN);
    fixture.start_again().await;
    let Reply::Sessions(listed) = fixture
        .client
        .call(Request::Sessions {
            worktree: None,
            query: None,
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
        .attach(GOLDEN_ID.parse().unwrap())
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
async fn cd_ssh_real_relay_ignores_caller_profile_and_home_overrides() {
    let fixture = Fixture::start().await;
    let session = fixture
        .completed_session("caller-chosen profile must not be reachable through SSH")
        .await;
    let root = fixture.root.path();
    let bootstrap = root.join("relay-bootstrap.json");
    let mut relay = support::real_ssh_relay(root, &bootstrap);
    support::poison_relay_environment(&mut relay, root);
    relay
        .arg("__relay")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut relay = relay.spawn().unwrap();
    use tokio::io::AsyncWriteExt;
    let mut input = relay.stdin.take().unwrap();
    for frame in [
        serde_json::json!({"minimum":1,"maximum":1}),
        serde_json::json!({"operation":"read","id":session.id}),
    ] {
        let bytes = serde_json::to_vec(&frame).unwrap();
        input.write_u32(bytes.len() as u32).await.unwrap();
        input.write_all(&bytes).await.unwrap();
    }
    drop(input);
    let output = tokio::time::timeout(LIMIT, relay.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        !String::from_utf8_lossy(&output.stdout).contains(session.id.as_str()),
        "CD-SSH: the real relay may not read the account or endpoint supplied by a caller"
    );
    if let Ok(record) = std::fs::read_to_string(bootstrap) {
        let record: Value = serde_json::from_str(&record).unwrap();
        for key in ["state", "profile"] {
            let path = std::path::Path::new(record[key].as_str().unwrap());
            assert!(
                path.is_absolute() && !path.starts_with(root),
                "CD-SSH: {key} comes from the SSH process's OS account"
            );
        }
    } else {
        // An already-serving user account can answer the harmless request, but must refuse
        // the fixture's ID. The test never changes that account or starts its real daemon.
        assert!(String::from_utf8_lossy(&output.stdout).contains("No Chat session"));
    }
    let refused = support::real_ssh_relay(root, &root.join("relay-bootstrap-rejected.json"))
        .args(["__relay", "--state-dir"])
        .arg(&fixture.state)
        .output()
        .await
        .unwrap();
    assert!(
        !refused.status.success(),
        "CD-SSH: fixed remote command has no caller parameters"
    );
}

#[tokio::test]
async fn cd_lifecycle_reclaims_a_crashed_endpoint_and_retires_it_on_exit() {
    let mut fixture = Fixture::start().await;
    let endpoint = fixture.endpoint.clone();
    let session = fixture.session(None).await;
    fixture.restart().await;
    assert_eq!(fixture.endpoint, endpoint);
    assert!(matches!(
        fixture.client.call(Request::Read { id: session.id }).await,
        Ok(Reply::View(_))
    ));
    support::shutdown(&mut fixture.daemon).await;
    support::assert_endpoint_retired(&endpoint);
}

#[tokio::test]
async fn cd_lifecycle_a_first_client_starts_the_daemon() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("private-chat");
    let lease = root.path().join("keep-daemon");
    std::fs::write(&lease, "keep fixture alive").unwrap();
    let output = support::automatic_cli(root.path(), &lease)
        .arg("--state-dir")
        .arg(&state)
        .args(["--json", "ls"])
        .output()
        .await
        .unwrap();
    assert_eq!(
        support::cli_json(output)["kind"],
        "sessions",
        "CD-LIFECYCLE: no prior launch or configuration"
    );
    support::wait_for(|| {
        std::fs::read_to_string(lease.with_extension("log"))
            .ok()
            .filter(|log| log.contains("Chat listening on "))
    })
    .await;
    let live = artifactize_chat_client::Client::local_with_daemon(
        state.clone(),
        root.path().join("cannot-start-another"),
    );
    let created = live.call(Request::Create {
        workspace: root.path().join("workspace"),
        branch: None,
        target: None,
    });
    std::fs::create_dir(root.path().join("workspace")).unwrap();
    assert!(
        matches!(created.await, Ok(Reply::Session(_))),
        "CD-LIFECYCLE: the daemon autostarted by the first client can accept and save sessions"
    );
    std::fs::remove_file(&lease).unwrap();
    support::wait_for(|| lease.with_extension("retired").is_file().then_some(())).await;
}

#[tokio::test]
async fn cd_own_store_keeps_verify_separate_and_clients_do_not_fall_back_to_disk() {
    let root = tempfile::tempdir().unwrap();
    let verify_state = root.path().join("verify");
    std::fs::create_dir(&verify_state).unwrap();
    // Invalid as Verify state, on purpose: Chat must not read or update Verify's database.
    let verify_db = verify_state.join("state.sqlite");
    std::fs::write(&verify_db, "opaque Verify-only fixture").unwrap();
    #[cfg(target_os = "linux")] // inotify also detects a read that the caller discards.
    let verify_access = support::observe_reads(&verify_db);
    let fixture = Fixture::start_as(root, "verify", None).await;
    let refused = tokio::time::timeout(
        LIMIT,
        support::daemon(&verify_state)
            .env("ARTIFACTIZE_STATE_HOME", &verify_state)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        !refused.status.success(),
        "CD-OWN-STORE: an explicit path cannot claim the Verify profile"
    );
    let declaration = fixture.worktree.join("canary.artf");
    std::fs::write(&declaration, "intentionally not an Artifactize project").unwrap();
    #[cfg(target_os = "linux")] // Other platforms exercise Chat with the invalid declaration.
    let declaration_access = support::observe_reads(&declaration);
    let session = fixture.completed_session("owned by Chat only").await;
    let id = session.id.as_str();
    let listed = support::cli_json(
        fixture
            .cli_default(&verify_state)
            .args(["--json", "logs", id])
            .output()
            .await
            .unwrap(),
    );
    assert_eq!(listed["turns"][0]["user"], "owned by Chat only");
    #[cfg(target_os = "linux")] // Linux observes discarded reads in addition to RPC behavior.
    {
        declaration_access.assert_unread();
        verify_access.assert_unread();
    }
    assert_eq!(
        std::fs::read_to_string(&verify_db).unwrap(),
        "opaque Verify-only fixture"
    );
    assert_eq!(
        std::fs::read_dir(&verify_state).unwrap().count(),
        1,
        "CD-OWN-STORE: no Chat files in Verify state"
    );
    fixture
        .assert_live_clients_use_daemon(
            &session.id,
            include_bytes!("../fixture/store-v1/sessions.sqlite3"),
        )
        .await;
    fixture.assert_offline_clients_refuse(&session.id).await;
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
    let replies: Vec<_> = fixture
        .observations()
        .into_iter()
        .filter(|row| row["role"] == "permission-response")
        .collect();
    assert!(
        replies
            .iter()
            .any(|row| row["outcome"]["outcome"] == "cancelled"),
        "CD-PERMISSION-ONCE: the stopped turn cancels the open request at the agent"
    );
    let stale = fixture
        .client
        .call(Request::Permission {
            id: session.id,
            request: permission,
            choice: "yes".into(),
        })
        .await;
    assert!(
        refused_permission(&stale),
        "CD-PERMISSION-ONCE: stopping invalidates all outstanding permissions"
    );
}

#[tokio::test]
async fn cd_session_workspace_move_during_permission_takes_effect_only_next_turn() {
    let fixture = Fixture::start().await;
    tokio::time::timeout(LIMIT, async {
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
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cd_targets_grants_trust_to_the_preset_shim_that_runs_the_turn() {
    let fixture = Fixture::start_prepared(
        tempfile::tempdir().unwrap(),
        "verify",
        |command, root, _| {
            let bin = support::install_preset_shim(root);
            command.env("PATH", support::prepend_to_path(&bin));
        },
    )
    .await;
    let agent = "antigravity".parse().unwrap();
    fixture.allow(&agent, &fixture.worktree).await;
    let session = fixture
        .session(Some(artifactize_chat_client::Target::Acp {
            agent,
            config: Vec::new(),
        }))
        .await;
    fixture
        .post(&session.id, "Launch the consented preset")
        .await;
    let view = fixture.settled(&session.id).await;
    assert_eq!(view.turns[0].state, TurnState::Completed);
    assert!(
        view.turns[0].blocks.iter().any(
            |block| matches!(block, Block::Text { text } if text == "trusted preset shim ran")
        )
    );
}
