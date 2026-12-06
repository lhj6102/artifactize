use crate::support::{
    Host, Project, WATCHDOG, artifact, checked_output, json_output, platform, runtime, until,
};
use artifactize_core::{
    changes::Subscription,
    config::read_workspace_config,
    human, inspect,
    limits::Limits,
    project::{self, VerifyOptions, selection::Selection},
    query, review, runs,
    runtime::Verdict,
    types::{FailureCode, RequestStatus, RunId, RunStatus},
};
use serde_json::json;
use std::{fs, future::ready, time::Duration};
use time::OffsetDateTime;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn library_action_wait_returns_a_failure_while_other_work_is_running() {
    let project = Project::new();
    let failing = artifact("bad", &runtime("check", "gate-first-red"));
    let running = artifact("slow", &runtime("check", "gate"));
    project.declare(&format!("{failing}{running}"));
    let context = project.context();
    let run = runs::start(&context, &Selection::All, &VerifyOptions::default(), None)
        .await
        .unwrap()
        .run;
    project.ready().await;
    until(|| async {
        fs::read_to_string(project.repo.join("ready-first"))
            .is_ok_and(|text| text == "ready")
            .then_some(())
    })
    .await;

    let observe = runs::wait_for_action(
        &context,
        &run,
        runs::ActionWaitBound::Task,
        CancellationToken::new(),
    );
    tokio::pin!(observe);
    tokio::select! {
        biased;
        result = &mut observe => panic!("LIB-WAIT-FOR-ACTION: returned before failure: {result:?}"),
        () = ready(()) => fs::write(project.repo.join("release-first"), "release").unwrap(),
    }
    let summary = tokio::time::timeout(WATCHDOG, observe)
        .await
        .expect("LIB-WAIT-FOR-ACTION: failure returns without releasing the other eval")
        .unwrap();
    assert_eq!(summary.run, run);
    assert_eq!(summary.action, Some(runs::Action::RequestFailed));
    assert_eq!(summary.state, runs::State::Running);
    assert_eq!(summary.counts.get(&RequestStatus::Running), Some(&1));
    let [failed] = summary.requests_needing_action.as_slice() else {
        panic!("LIB-WAIT-FOR-ACTION: expected only the failed request: {summary:?}");
    };
    assert_eq!(failed.eval, "bad/check");
    assert!(matches!(failed.status, runs::ActionStatus::Red));

    project.release();
    let settled = runs::wait(&context, &run, Some(WATCHDOG), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(settled.state, runs::State::Red);
    let summary = tokio::time::timeout(
        WATCHDOG,
        runs::wait_for_action(
            &context,
            &run,
            runs::ActionWaitBound::Task,
            CancellationToken::new(),
        ),
    )
    .await
    .expect("LIB-WAIT-FOR-ACTION: a fresh observer sees the failed Run has settled")
    .unwrap();
    assert_eq!(summary.run, run);
    assert_eq!(summary.state, runs::State::Red);
    assert_eq!(summary.action, Some(runs::Action::Settled));
}

#[tokio::test]
async fn library_action_wait_returns_when_only_a_signoff_remains() {
    let project = Project::new();
    let running = artifact("slow", &runtime("check", "gate"));
    let signoff = artifact(
        "review",
        r#"eval sign : human = {
            title = "Review"
            instruction = "Inspect @{artf slow}."
        }"#,
    );
    project.declare(&format!("{running}{signoff}"));
    // Keep the unanswered sign-off open past the observer's watchdog.
    Limits::set_signoff_idle_grace(&project.state, Duration::from_secs(600)).unwrap();
    let context = project.context();
    let run = runs::start(&context, &Selection::All, &VerifyOptions::default(), None)
        .await
        .unwrap()
        .run;
    project.ready().await;

    let observe = runs::wait_for_action(
        &context,
        &run,
        runs::ActionWaitBound::Task,
        CancellationToken::new(),
    );
    tokio::pin!(observe);
    tokio::select! {
        biased;
        result = &mut observe => panic!("LIB-WAIT-FOR-ACTION: returned with work still running: {result:?}"),
        () = ready(()) => project.release(),
    }
    let summary = tokio::time::timeout(WATCHDOG, observe)
        .await
        .expect("LIB-WAIT-FOR-ACTION: only sign-offs remain; the observer must return")
        .unwrap();
    assert_eq!(summary.run, run);
    assert_eq!(summary.action, Some(runs::Action::NoMachineWork));
    assert_eq!(summary.state, runs::State::WaitingHuman);
    assert_eq!(
        summary.counts,
        [(RequestStatus::Green, 1), (RequestStatus::Deferred, 1)].into()
    );
    let [signoff] = summary.waiting_signoffs.as_slice() else {
        panic!("LIB-RUN-SUMMARY: expected the pending sign-off: {summary:?}");
    };
    assert_eq!(signoff.eval, "review/sign");
    assert!(matches!(signoff.status, runs::SignoffStatus::Deferred));

    runs::cancel(&context, &run).await.unwrap();
    let settled = runs::wait(&context, &run, Some(WATCHDOG), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(settled.state, runs::State::Cancelled);
}

#[tokio::test]
async fn library_action_wait_returns_the_latest_summary_at_its_bound() {
    let project = Project::new();
    let first = artifact("first", &runtime("check", "gate-first"));
    let running = artifact("slow", &runtime("check", "gate"));
    project.declare(&format!("{first}{running}"));
    let context = project.context();
    let run = runs::start(&context, &Selection::All, &VerifyOptions::default(), None)
        .await
        .unwrap()
        .run;
    project.ready().await;
    until(|| async {
        fs::read_to_string(project.repo.join("ready-first"))
            .is_ok_and(|text| text == "ready")
            .then_some(())
    })
    .await;
    let initial = runs::summary(&context, &run).await.unwrap();
    assert_eq!(initial.counts, [(RequestStatus::Running, 2)].into());
    assert_eq!(initial.action, None);

    let observe = runs::wait_for_action(
        &context,
        &run,
        runs::ActionWaitBound::Inline,
        CancellationToken::new(),
    );
    tokio::pin!(observe);
    tokio::select! {
        biased;
        result = &mut observe => panic!("LIB-WAIT-FOR-ACTION: returned before expiry or action: {result:?}"),
        () = async {
            fs::write(project.repo.join("release-first"), "release").unwrap();
            until(|| async {
                let current = runs::summary(&context, &run).await.unwrap();
                (current.counts.get(&RequestStatus::Green) == Some(&1)).then_some(())
            }).await;
        } => {},
    }

    // Move only the library observer's clock, not the separate engine process or its fixture.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(runs::INLINE_WAIT_SECONDS)).await;
    tokio::time::resume();
    let summary = tokio::time::timeout(WATCHDOG, observe)
        .await
        .expect("LIB-WAIT-FOR-ACTION: the bounded observer must return without an action")
        .unwrap();
    assert_eq!(summary.run, run);
    assert_eq!(summary.state, runs::State::Running);
    assert_eq!(summary.action, None);
    assert_eq!(
        summary.counts,
        [(RequestStatus::Green, 1), (RequestStatus::Running, 1)].into(),
        "LIB-WAIT-FOR-ACTION: expiry returns the changed state, not the opening snapshot"
    );

    project.release();
    let settled = runs::wait(&context, &run, Some(WATCHDOG), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(settled.state, runs::State::Green);
}

#[tokio::test]
async fn cancelling_or_dropping_a_library_action_wait_leaves_the_run_active() {
    let project = Project::new();
    project.gate();
    let context = project.context();
    let run = runs::start(&context, &Selection::All, &VerifyOptions::default(), None)
        .await
        .unwrap()
        .run;
    project.ready().await;

    for cancel in [true, false] {
        let token = CancellationToken::new();
        {
            let observe =
                runs::wait_for_action(&context, &run, runs::ActionWaitBound::Task, token.clone());
            tokio::pin!(observe);
            tokio::select! {
                biased;
                result = &mut observe => panic!("LIB-WAIT-FOR-ACTION: returned while the only eval is gated: {result:?}"),
                before = runs::summary(&context, &run) => {
                    assert_eq!(before.unwrap().counts.get(&RequestStatus::Running), Some(&1));
                },
            }
            if cancel {
                token.cancel();
                tokio::time::timeout(WATCHDOG, observe)
                    .await
                    .expect("LIB-WAIT-FOR-ACTION: cancelling the observer ends the wait")
                    .expect_err("LIB-WAIT-FOR-ACTION: the wait reports cancellation");
            }
        } // The second observer's polled future is dropped with its token still live.
        let active = runs::summary(&context, &run).await.unwrap();
        assert_eq!(active.state, runs::State::Running);
        assert_eq!(active.counts.get(&RequestStatus::Running), Some(&1));
    }

    project.release();
    let settled = tokio::time::timeout(
        WATCHDOG,
        runs::wait_for_action(
            &context,
            &run,
            runs::ActionWaitBound::Task,
            CancellationToken::new(),
        ),
    )
    .await
    .expect("LIB-WAIT-FOR-ACTION: a fresh observer sees the Run finish")
    .unwrap();
    assert_eq!(settled.run, run);
    assert_eq!(settled.state, runs::State::Green);
    assert_eq!(settled.action, Some(runs::Action::Settled));
}

#[tokio::test]
async fn library_graph_prediction_fingerprints_and_reuse_are_one_flow() {
    let project = Project::new();
    project.declare(&format!(
        "{}{}",
        artifact("basis", "basis = true"),
        artifact(
            "app",
            &runtime("check", "count")
                .replace("title = \"check\"", "title = \"check\"\n deps = [basis]")
        )
    ));
    let config = read_workspace_config(&project.repo).unwrap();
    let graph = query::graph(&config, &Selection::All).unwrap();
    let [edge] = graph.relations.as_slice() else {
        panic!("LIB-OWNS-FLOWS: expected the declared dependency edge");
    };
    assert_eq!(
        edge.relation.source, "basis",
        "LIB-OWNS-FLOWS: dependency edge starts at the actual input"
    );
    assert_eq!(
        edge.relation.target, "app",
        "LIB-OWNS-FLOWS: dependency edge ends at the consumer"
    );
    assert_eq!(
        graph.evals[0].id, "app/check",
        "LIB-OWNS-FLOWS: configured eval appears in the public graph"
    );
    let host = Host::start(project.command(), false, None).await;
    let cli_graph = project.json("CLI-JSON", &["config", "graph", "--json"]);
    assert_eq!(
        host.read(
            "MCP-VERIFY-TOOLS",
            "config_graph",
            json!({"scope":{"kind":"all"}})
        )
        .await,
        cli_graph,
        "CLI-JSON / LIB-ONE-RESULT: graph JSON is the same through CLI and MCP"
    );
    assert_eq!(
        serde_json::to_value(graph).unwrap(),
        cli_graph,
        "LIB-ONE-RESULT: library graph is that same operation"
    );
    let predict = || async {
        project::status(
            &project.repo,
            Some(&project.state),
            &Selection::All,
            &VerifyOptions::default(),
            CancellationToken::new(),
        )
        .await
    };
    let before = predict().await.unwrap();
    assert_eq!(
        before.counts.execute, 1,
        "LIB-OWNS-FLOWS: predict an execution before observing evidence"
    );
    let context = project.context();
    let first = runs::start(&context, &Selection::All, &VerifyOptions::default(), None)
        .await
        .unwrap()
        .run;
    let first = runs::wait(&context, &first, Some(WATCHDOG), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        first.state,
        runs::State::Green,
        "LIB-OWNS-FLOWS: schedule and observe a runtime eval through the library"
    );
    let executed = runs::view(&context, &first.run).await.unwrap();
    let log = inspect::logs(
        &project.state,
        &executed.requests[0].id,
        inspect::LogQuery::default(),
    )
    .await
    .unwrap();
    assert!(
        log.streams
            .iter()
            .flat_map(|stream| &stream.lines)
            .any(|line| line.text == "contract runtime ran"),
        "LIB-OWNS-FLOWS: the library inspects the runtime's recorded stdout directly"
    );
    use artifactize_core::monitor::live::{self, Plan};
    let current = live::scan(
        &project.repo,
        &project.state,
        CancellationToken::new(),
        |_| {},
    )
    .await
    .unwrap();
    assert!(
        current
            .artifacts
            .iter()
            .any(|artifact| artifact.name == "app" && artifact.plan == Plan::Reuse),
        "LIB-FOLLOW: the worktree's current view shows the reusable review"
    );
    let reused = predict().await.unwrap();
    assert_eq!(
        reused.counts.reuse, 1,
        "VE-UNCHANGED: unchanged evidence is reusable"
    );
    let cli_reused = project.json("VE-UNCHANGED", &["verify", "--all", "--wait", "--json"]);
    assert_eq!(
        cli_reused["requests"][0]["source"]["runId"],
        first.run.as_str(),
        "VE-UNCHANGED: CLI reuses a library-submitted Run's evidence"
    );
    let marker = project.repo.join("runtime-count");
    assert_eq!(
        fs::read_to_string(&marker).unwrap(),
        "ran\n",
        "VE-UNCHANGED: the original eval executed once and an unchanged Verify did not run it again"
    );
    // Change the worktree while one scan is publishing its steps, not before a
    // second scan. A one-shot final snapshot cannot pass this callback contract.
    let plan_of = |snapshot: &live::Current| {
        snapshot
            .artifacts
            .iter()
            .find(|artifact| artifact.name == "app")
            .unwrap()
            .plan
    };
    let mut plans = Vec::new();
    let current = live::scan(
        &project.repo,
        &project.state,
        CancellationToken::new(),
        |snapshot| {
            let plan = plan_of(&snapshot);
            if plans.is_empty() {
                assert_eq!(
                    plan,
                    Plan::Check,
                    "LIB-FOLLOW: subscriber first sees this eval awaiting fingerprints"
                );
                fs::write(
                    project.repo.join("content.txt"),
                    "changed fingerprint input",
                )
                .unwrap();
            }
            plans.push(plan);
        },
    )
    .await
    .unwrap();
    assert_eq!(plan_of(&current), Plan::Run);
    assert_eq!(
        plans.first(),
        Some(&Plan::Check),
        "LIB-FOLLOW: the scan emitted its initial live state"
    );
    assert_eq!(
        plans.last(),
        Some(&Plan::Run),
        "LIB-FOLLOW: the same worktree follower publishes the changed plan with no new Run"
    );
    let changed = predict().await.unwrap();
    assert_eq!(
        changed.counts.execute, 1,
        "VE-UNCHANGED: updated content invalidates evidence"
    );
    assert_ne!(
        before.evals[0].key, changed.evals[0].key,
        "VE-UNCHANGED: derive a different reuse identity for different inputs"
    );
    assert_eq!(
        project.json("VE-UNCHANGED", &["verify", "--all", "--wait", "--json"])["status"],
        "GREEN"
    );
    assert_eq!(
        fs::read_to_string(marker).unwrap(),
        "ran\nran\n",
        "VE-UNCHANGED: changed input positively executes again"
    );
    host.close().await;
}

#[tokio::test]
async fn a_dependent_eval_starts_only_after_its_actual_prerequisite_passes() {
    let project = Project::new();
    let base = artifact("base", &runtime("check", "gate-cli"));
    let app = artifact(
        "app",
        &runtime("check", "gate-library")
            .replace("title = \"check\"", "title = \"check\"\n deps = [base]"),
    );
    project.declare(&format!("{base}{app}"));
    let context = project.context();
    let run = runs::start(&context, &Selection::All, &VerifyOptions::default(), None)
        .await
        .unwrap()
        .run;
    until(|| async {
        fs::read_to_string(project.repo.join("ready-cli"))
            .is_ok_and(|text| text == "ready")
            .then_some(())
    })
    .await;
    let active = runs::view(&context, &run).await.unwrap();
    let dependent = active
        .requests
        .iter()
        .find(|request| request.eval_id == "app/check")
        .unwrap();
    assert_eq!(
        dependent.status(),
        RequestStatus::WaitDependency,
        "VE-UNCHANGED: the consumer waits while its declared prerequisite runs"
    );
    assert!(
        !project.repo.join("ready-library").exists(),
        "VE-UNCHANGED: the dependent eval has not started prematurely"
    );
    project.release();
    let outcome = runs::wait(&context, &run, Some(WATCHDOG), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        outcome.state,
        runs::State::Green,
        "VE-UNCHANGED: prerequisite success admits the dependent eval"
    );
    assert_eq!(
        fs::read_to_string(project.repo.join("ready-library")).unwrap(),
        "ready",
        "VE-UNCHANGED: the dependent actually executed"
    );
}

#[tokio::test]
async fn verify_admits_the_same_selection_from_cli_mcp_and_library() {
    let project = Project::new();
    project.declare(&format!(
        "{}{}",
        artifact("app", &runtime("check", "gate")),
        artifact("unselected", &runtime("check", "red")),
    ));
    // Separate states make all three submissions fresh admissions with no reuse or retry shortcut.
    let mcp_state = project.state.with_file_name("mcp-state");
    let library_state = project.state.with_file_name("library-state");
    let context_for = |state: &std::path::Path| {
        runs::Context::new(&project.repo, Some(state), project.executable()).unwrap()
    };
    let mut server = project.command_for_state(&project.repo, &mcp_state);
    server.arg("--repo").arg(&project.repo);
    let host = Host::start(server, false, None).await;
    let eval = "app/check";
    let comment = "Check only the selected eval";
    let cli = project.json(
        "LIB-ONE-RESULT",
        &["verify", "--eval", eval, "--comment", comment, "--json"],
    );
    let mcp = host
        .tool(
            "LIB-ONE-RESULT",
            "verify",
            json!({"scope":{"kind":"eval","evalId":eval},"comment":comment}),
        )
        .await;
    let direct_context = context_for(&library_state);
    let direct = runs::start(
        &direct_context,
        &Selection::Eval {
            eval_id: eval.parse().unwrap(),
        },
        &VerifyOptions {
            comment: Some(comment.parse().unwrap()),
            ..Default::default()
        },
        None,
    )
    .await
    .unwrap();
    // The ordinary MCP submission returns only a reference. Compare the Run each
    // reference names while the selected eval is held, rather than timing-sensitive states
    // captured during the three submissions.
    let admissions = [
        (
            "CLI",
            context_for(&project.state),
            cli["run"].as_str().unwrap().parse().unwrap(),
        ),
        (
            "MCP",
            context_for(&mcp_state),
            mcp["run"].as_str().unwrap().parse().unwrap(),
        ),
        ("library", direct_context, direct.run),
    ];
    for (surface, context, id) in &admissions {
        let admitted = runs::status(context, id).await.unwrap();
        assert!(
            !admitted.state.is_terminal(),
            "LIB-ONE-RESULT: {surface} returns a reference to a live Run before its eval can finish"
        );
    }

    project.release();
    for (surface, context, id) in admissions {
        let settled = runs::wait(&context, &id, Some(WATCHDOG), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            settled.state,
            runs::State::Green,
            "LIB-ONE-RESULT: {surface}"
        );
        let view = runs::view(&context, &id).await.unwrap();
        assert_eq!(
            view.run.comment.as_deref(),
            Some(comment),
            "LIB-ONE-RESULT: {surface} admits the submitted comment"
        );
        let evals: Vec<_> = view
            .requests
            .iter()
            .map(|request| request.eval_id.as_str())
            .collect();
        assert_eq!(
            evals,
            [eval],
            "LIB-ONE-RESULT: {surface} admits exactly the selected eval"
        );
    }
    host.close().await;
}

#[tokio::test]
async fn watch_shared_run_reference_from_cli_mcp_and_library_at_the_same_time() {
    let project = Project::new();
    project.gate();
    let first = Host::start(project.command(), false, None).await;
    let second = Host::start(project.command(), false, None).await;
    let id = first
        .tool(
            "MCP-VERIFY-TOOLS",
            "verify",
            json!({"scope":{"kind":"all"}}),
        )
        .await["run"]
        .as_str()
        .unwrap()
        .to_owned();
    project.ready().await;
    let run: RunId = id.parse().unwrap();
    let context = project.context();
    let view = runs::view(&context, &run).await.unwrap();
    assert_eq!(
        view.run.id, run,
        "LIB-RUN-REFERENCE: MCP ref opens in the library"
    );
    let mut workspace = runs::Follow::new(&project.state).await;
    let initial = tokio::time::timeout(WATCHDOG, workspace.next())
        .await
        .unwrap();
    assert!(
        initial.finished.is_empty(),
        "an active Run has not completed"
    );
    let observation = runs::wait(&context, &run, Some(WATCHDOG), CancellationToken::new());
    let trigger = async {
        let (one, two) = tokio::join!(
            first.read("VE-STATE-SHARED", "run_show", json!({"run":run})),
            second.read("VE-STATE-SHARED", "run_show", json!({"run":run})),
        );
        let cli = project.json("VE-STATE-SHARED", &["run", "show", &id]);
        for snapshot in [&one, &two, &cli] {
            assert_eq!(
                snapshot["id"], id,
                "VE-STATE-SHARED / LIB-RUN-REFERENCE: concurrent readers share one Run ref"
            );
            assert_eq!(
                snapshot["status"], "RUNNING",
                "VE-STATE-SHARED: independent processes read the active writer's state"
            );
        }
        project.release();
    };
    let (observed, ()) = tokio::join!(observation, trigger);
    assert_eq!(
        observed.unwrap().state,
        runs::State::Green,
        "LIB-FOLLOW: library observer follows the Run to settlement"
    );
    let completion = tokio::time::timeout(WATCHDOG, async {
        loop {
            let update = workspace.next().await;
            if let Some(completion) = update.finished.into_iter().next() {
                break completion;
            }
        }
    })
    .await
    .expect("LIB-FOLLOW: state-wide observer sees the Run settle");
    assert_eq!(completion.run, run);
    assert_eq!(
        completion.place,
        artifactize_core::monitor::live::Place::Folder(project.repo.clone()),
        "LIB-FOLLOW: completion identifies the recorded workspace without a selection"
    );
    workspace.close().await.unwrap();
    let result = runs::view(&context, &run).await.unwrap();
    let cli = project.json("CLI-JSON", &["run", "show", &id]);
    let mcp = first.read("CLI-JSON", "run_show", json!({"run":run})).await;
    assert_eq!(
        mcp, cli,
        "LIB-ONE-RESULT / CLI-JSON: inspection returns the same Run JSON after settlement"
    );
    assert_eq!(
        serde_json::to_value(query::run_output(&result, OffsetDateTime::UNIX_EPOCH)).unwrap(),
        cli,
        "LIB-ONE-RESULT: same library Run representation consumed by the surfaces"
    );
    first.close().await;
    second.close().await;
}

#[tokio::test]
async fn independent_cli_mcp_and_library_writers_share_one_verify_engine() {
    let project = Project::new();
    project.declare(
        &["cli", "mcp", "library"]
            .map(|surface| artifact(surface, &runtime("check", &format!("gate-{surface}"))))
            .join("\n"),
    );
    let fixture_tag = project
        .state
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        platform::fixture_processes(fixture_tag).is_empty(),
        "VE-STATE-SHARED: no Verify engine process runs before a submission demands it"
    );
    let host = Host::start(project.command(), false, None).await;
    let context = project.context();
    let mut cli = tokio::process::Command::from(project.command());
    cli.args(["verify", "cli", "--json"]).kill_on_drop(true);
    let lib_scope = Selection::Artifact {
        artifact_id: "library".parse().unwrap(),
    };
    let options = VerifyOptions::default();
    let (cli_ack, mcp_ack, lib_ack) = tokio::time::timeout(WATCHDOG, async {
        tokio::join!(
            cli.output(),
            host.tool(
                "VE-STATE-SHARED",
                "verify",
                json!({"scope":{"kind":"artifact","artifactId":"mcp"}})
            ),
            runs::start(&context, &lib_scope, &options, None),
        )
    })
    .await
    .expect("VE-STATE-SHARED: independent writers each receive acceptance");
    let cli_ack = cli_ack.unwrap();
    assert!(cli_ack.status.success(), "VE-STATE-SHARED: {cli_ack:?}");
    let ids: [RunId; 3] = [
        json_output(&cli_ack)["run"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap(),
        mcp_ack["run"].as_str().unwrap().parse().unwrap(),
        lib_ack.unwrap().run,
    ];
    assert_eq!(
        ids.iter().collect::<std::collections::BTreeSet<_>>().len(),
        3,
        "VE-STATE-SHARED: no independent submission is lost or silently merged"
    );
    until(|| async {
        ["cli", "mcp", "library"]
            .iter()
            .all(|surface| {
                fs::read_to_string(project.repo.join(format!("ready-{surface}")))
                    .is_ok_and(|text| text == "ready")
            })
            .then_some(())
    })
    .await;
    for (surface, id) in ["cli", "mcp", "library"].iter().zip(&ids) {
        let audit = host
            .read("LIB-RUN-REFERENCE", "run_show", json!({"run":id}))
            .await;
        assert_eq!(
            audit["id"],
            id.as_str(),
            "LIB-RUN-REFERENCE: MCP resolves {surface} Run"
        );
        assert_eq!(
            audit["requests"][0]["evalId"],
            format!("{surface}/check"),
            "VE-STATE-SHARED: each concurrent write retained its own selection"
        );
        assert_eq!(
            audit["status"], "RUNNING",
            "VE-STATE-SHARED: all writers made progress under the Verify engine"
        );
    }
    let mut engine_owners = std::collections::BTreeSet::new();
    for id in &ids {
        let view = runs::view(&context, id).await.unwrap();
        if let Some(control) = view.run.control {
            if let runs::Worker::Admitted { owner } = control.worker {
                engine_owners.insert(owner.pid.get());
            }
            engine_owners.extend(control.supervisor.map(|owner| owner.pid.get()));
        }
    }
    assert_eq!(
        engine_owners.len(),
        1,
        "VE-STATE-SHARED: one Verify engine process owns all concurrent Runs on a state directory; owners {engine_owners:?}"
    );
    let permitted: std::collections::BTreeSet<_> =
        engine_owners.iter().copied().chain([host.pid]).collect();
    let live_processes = platform::fixture_processes(fixture_tag);
    assert!(
        live_processes.contains(&host.pid),
        "VE-STATE-SHARED: process inventory observes the live stdio positive control"
    );
    assert!(
        live_processes.is_subset(&permitted),
        "VE-STATE-SHARED: only the stdio host and the single Verify engine process may access fixture state; live {live_processes:?}, allowed {permitted:?}"
    );
    host.close().await;
    assert!(
        platform::fixture_processes(fixture_tag).is_subset(&engine_owners),
        "VE-STATE-SHARED: the Verify engine keeps Runs active after its submitter exits"
    );
    project.release();
    for id in &ids {
        let result = runs::wait(&context, id, Some(WATCHDOG), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            result.state,
            runs::State::Green,
            "VE-STATE-SHARED: durable Run completes after its submitter exits"
        );
        let from_cli = project.json("LIB-RUN-REFERENCE", &["run", "show", id.as_str()]);
        assert_eq!(
            from_cli["status"], "GREEN",
            "LIB-ONE-RESULT: CLI reads the same settled result"
        );
    }
    until(|| async {
        platform::fixture_processes(fixture_tag)
            .is_empty()
            .then_some(())
    })
    .await;
}

#[tokio::test]
async fn concurrent_overlapping_verifies_deduplicate_shared_evals_without_lock_errors() {
    let project = Project::new();
    let mut declarations = String::new();
    declarations.push_str(&artifact("shared", &runtime("check", "gate-count")));
    // Six simultaneous submissions (mixing CLI and library entry points) exceed typical dual-run
    // contention while keeping CI fixture memory and process spawn overhead modest.
    const CONCURRENT: usize = 6;
    for index in 0..CONCURRENT {
        let name = format!("leaf-{index}");
        let eval = runtime("check", "pass")
            .replace("title = \"check\"", "title = \"check\"\n  deps = [shared]");
        declarations.push('\n');
        declarations.push_str(&artifact(&name, &eval));
    }
    project.declare(&declarations);
    let fixture_tag = project
        .state
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    let context = project.context();
    let options = VerifyOptions {
        modes: runs::RunModes {
            speculate: true,
            ignore_gates: false,
        },
        recursive: true,
        ..Default::default()
    };

    // Launch CONCURRENT overlapping verify requests simultaneously across CLI and library.
    let mut submissions = Vec::with_capacity(CONCURRENT);
    for index in 0..CONCURRENT {
        let target = format!("leaf-{index}");
        if index % 2 == 0 {
            let mut cli = tokio::process::Command::from(project.command());
            cli.args(["verify", &target, "--recursive", "--speculate", "--json"])
                .kill_on_drop(true);
            submissions.push(tokio::spawn(async move {
                let output = cli.output().await.unwrap();
                assert!(
                    output.status.success(),
                    "VE-STATE-SHARED: concurrent CLI verify {target} must succeed without store contention: {output:?}"
                );
                json_output(&output)["run"]
                    .as_str()
                    .unwrap()
                    .parse::<RunId>()
                    .unwrap()
            }));
        } else {
            let ctx = context.clone();
            let opts = options.clone();
            submissions.push(tokio::spawn(async move {
                let scope = Selection::Artifact {
                    artifact_id: target.parse().unwrap(),
                };
                runs::start(&ctx, &scope, &opts, None)
                    .await
                    .expect("VE-STATE-SHARED: concurrent library verify must succeed without store contention")
                    .run
            }));
        }
    }
    let mut run_ids = Vec::with_capacity(CONCURRENT);
    for task in submissions {
        run_ids.push(
            tokio::time::timeout(WATCHDOG, task)
                .await
                .expect("VE-STATE-SHARED: concurrent submission finished")
                .unwrap(),
        );
    }

    // Wait until the shared eval is actively running while all CONCURRENT Runs overlap.
    until(|| async {
        fs::read_to_string(project.repo.join("ready-count"))
            .is_ok_and(|text| text == "ready")
            .then_some(())
    })
    .await;
    let mut engine_owners = std::collections::BTreeSet::new();
    for id in &run_ids {
        let view = runs::view(&context, id).await.unwrap();
        if let Some(control) = view.run.control
            && let runs::Worker::Admitted { owner } = control.worker
        {
            engine_owners.insert(owner.pid.get());
        }
    }
    assert_eq!(
        engine_owners.len(),
        1,
        "VE-STATE-SHARED: all {CONCURRENT} concurrent verifies share one Verify engine owner"
    );

    project.release();
    for id in &run_ids {
        let settled = runs::wait(&context, id, Some(WATCHDOG), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            settled.state,
            runs::State::Green,
            "VE-STATE-SHARED: concurrent Run {id} must settle GREEN with zero database lock errors"
        );
    }
    let count_log = fs::read_to_string(project.repo.join("runtime-count")).unwrap();
    let invocations: Vec<_> = count_log.lines().collect();
    assert_eq!(
        invocations.len(),
        1,
        "VE-STATE-SHARED: shared eval across {CONCURRENT} concurrent overlapping verifies must execute exactly once, saw {invocations:?}"
    );
    until(|| async {
        platform::fixture_processes(fixture_tag)
            .is_empty()
            .then_some(())
    })
    .await;
}

#[tokio::test]
async fn verify_engine_crash_recovers_open_runs_and_restarts_cleanly() {
    let project = Project::new();
    project.declare(&artifact("app", &runtime("check", "gate")));
    let context = project.context();
    let submitted = runs::start(&context, &Selection::All, &VerifyOptions::default(), None)
        .await
        .unwrap();
    until(|| async {
        fs::read_to_string(project.repo.join("ready"))
            .is_ok_and(|text| text == "ready")
            .then_some(())
    })
    .await;
    let view = runs::view(&context, &submitted.run).await.unwrap();
    let runs::Worker::Admitted { owner } = view.run.control.unwrap().worker else {
        panic!("VE-STATE-SHARED: expected admitted engine owner");
    };
    platform::kill_process(owner.pid.get()).unwrap();
    let fixture_tag = project
        .state
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    until(|| async {
        (!platform::fixture_processes(fixture_tag).contains(&owner.pid.get())).then_some(())
    })
    .await;

    let recovered = runs::status(&context, &submitted.run).await.unwrap();
    assert_eq!(
        recovered.state,
        runs::State::Error,
        "VE-STATE-SHARED: open Run recovers cleanly to ERROR when its engine ends unexpectedly"
    );

    // A fresh verify starts a new Verify engine on demand and completes GREEN.
    project.release();
    let next = runs::start(&context, &Selection::All, &VerifyOptions::default(), None)
        .await
        .unwrap();
    let settled = runs::wait(
        &context,
        &next.run,
        Some(WATCHDOG),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(
        settled.state,
        runs::State::Green,
        "VE-STATE-SHARED: fresh Verify engine starts on demand after prior crash"
    );
    until(|| async {
        platform::fixture_processes(fixture_tag)
            .is_empty()
            .then_some(())
    })
    .await;
}

#[tokio::test]
async fn library_persists_provider_settings_for_the_cli() {
    use artifactize_core::{
        auth::providers::{Custom, KeyChange, save_custom},
        config::HttpProvider,
    };

    let project = Project::new();
    save_custom(
        Some(&project.state),
        Some(&project.repo),
        "contract-provider".parse().unwrap(),
        Custom::Alias {
            provider: HttpProvider::Gemini,
        },
        KeyChange::Keep,
    )
    .await
    .unwrap();
    let list = project.json("LIB-OWNS-FLOWS", &["provider", "list", "--json"]);
    assert_eq!(
        list["custom"]["contract-provider"],
        json!({"kind":"alias","provider":"gemini"}),
        "LIB-OWNS-FLOWS / LIB-ONE-RESULT: the CLI sees the provider setting written through the library"
    );
}

#[tokio::test]
async fn library_owns_review_follow_claim_and_submit_and_persists_limits() {
    let project = Project::new();
    project.declare(
        r#"
        tool contract = { human preview = builtin(op = "read", args = ["@{path self}"]) }
        artf app : files & contract = {
            path = "content.txt"
            eval sign : human = {
                title = "Review contract input"
                instruction = "Read the contract input."
            }
        }
    "#,
    );
    let grace = Duration::from_secs(600);
    Limits::set_signoff_idle_grace(&project.state, grace).unwrap();
    assert_eq!(
        Limits::read(&project.state).unwrap().signoff_idle_grace(),
        grace,
        "LIB-OWNS-FLOWS: library owns persisted limits"
    );
    assert_eq!(
        project.json("LIB-ONE-RESULT", &["limits", "--json"])["signoffIdleGraceSeconds"],
        600,
        "LIB-ONE-RESULT: CLI sees the library's setting"
    );
    let context = project.context();
    let run = runs::start(&context, &Selection::All, &VerifyOptions::default(), None)
        .await
        .unwrap()
        .run;
    let waiting = until(|| async {
        let view = runs::view(&context, &run).await.unwrap();
        (view.run.status() == RunStatus::WaitingHuman
            && view
                .requests
                .first()
                .is_some_and(|request| request.status().is_human_wait()))
        .then_some(view)
    })
    .await;
    let action = tokio::time::timeout(
        WATCHDOG,
        runs::wait_for_action(
            &context,
            &run,
            runs::ActionWaitBound::Task,
            CancellationToken::new(),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(action.action, Some(runs::Action::NoMachineWork));
    assert_eq!(action.state, runs::State::WaitingHuman);
    let [signoff] = action.waiting_signoffs.as_slice() else {
        panic!("one outstanding Human sign-off")
    };
    assert_eq!(signoff.request, waiting.requests[0].id);
    let id = waiting.requests[0].id.clone();
    let detail = inspect::request_context(&project.state, &id).await.unwrap();
    assert_eq!(
        detail.target,
        review::Target::from(waiting.requests[0].as_ref())
    );
    assert_eq!(detail.run.run.id, run);
    assert_eq!(detail.requests[0].request.id, id);
    let request = inspect::request_show(&project.state, &id, OffsetDateTime::UNIX_EPOCH)
        .await
        .unwrap();
    assert_eq!(
        request["id"],
        id.as_str(),
        "LIB-OWNS-FLOWS: open an individual request by its reference"
    );
    assert_eq!(
        request["status"],
        waiting.requests[0].status().to_string(),
        "LIB-FOLLOW: read the waiting review itself"
    );
    let reviewer = "contract-reviewer".parse().unwrap();
    let other = "another-reviewer".parse().unwrap();
    let answer = human::Submission::new(Verdict::Green, vec![]).unwrap();
    assert!(
        human::submit_and_publish(
            &project.state,
            &id,
            &reviewer,
            &answer,
            CancellationToken::new()
        )
        .await
        .is_err(),
        "LIB-OWNS-FLOWS: no review can be submitted before claiming it"
    );
    let mut changes = Subscription::new(&project.state).await;
    tokio::time::timeout(WATCHDOG, changes.next_state())
        .await
        .unwrap();
    let claim = human::claim_request(&project.state, &id, &reviewer)
        .await
        .unwrap();
    assert_eq!(
        claim.request_id, id,
        "LIB-OWNS-FLOWS: library claims the waiting Human request"
    );
    tokio::time::timeout(WATCHDOG, async {
        loop {
            changes.next_reconciled().await;
            let review::Review { exact, owner, .. } =
                review::read(&project.state, &id).await.unwrap();
            if exact.request.id == id
                && owner.request.status().is_human_wait()
                && owner.claim.as_ref() == Some(&claim)
                && review::claim_is_current(&project.state, &claim)
                    .await
                    .unwrap()
            {
                break;
            }
        }
    })
    .await
    .expect(
        "LIB-FOLLOW: the waiting review follower sees the exact claim while the Run remains open",
    );
    changes.close().await.unwrap();
    assert!(
        human::claim_request(&project.state, &id, &other)
            .await
            .is_err(),
        "LIB-OWNS-FLOWS: first claim excludes a competing reviewer"
    );
    let tool = "contract_preview_app".parse().unwrap();
    let direct = human::run_request_tool(
        &project.state,
        &id,
        &reviewer,
        &tool,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let cli = project.json(
        "LIB-ONE-RESULT",
        &[
            "request",
            "tool",
            id.as_str(),
            "contract_preview_app",
            "--reviewer",
            reviewer.as_str(),
            "--json",
        ],
    );
    assert_eq!(
        serde_json::to_value(direct).unwrap(),
        cli,
        "LIB-ONE-RESULT: a claimed Review tool yields the same result through library and CLI"
    );
    assert_eq!(cli["isError"], false);
    assert!(
        cli["content"][0]["text"]
            .as_str()
            .is_some_and(|text| text.contains("original fingerprint input"))
    );
    let released = human::unclaim_request(&project.state, &id, &reviewer)
        .await
        .unwrap();
    assert_eq!(
        released.request_id, id,
        "LIB-OWNS-FLOWS: the same reviewer releases its waiting claim"
    );
    assert!(
        !review::claim_is_current(&project.state, &claim)
            .await
            .unwrap()
    );
    let unclaimed = project.json("LIB-FOLLOW", &["request", "show", id.as_str(), "--json"]);
    assert_eq!(unclaimed.get("claim"), Some(&serde_json::Value::Null));
    human::claim_request(&project.state, &id, &reviewer)
        .await
        .unwrap();
    let follow = runs::wait(&context, &run, Some(WATCHDOG), CancellationToken::new());
    let submit = human::submit_and_publish(
        &project.state,
        &id,
        &reviewer,
        &answer,
        CancellationToken::new(),
    );
    let (observed, answered) = tokio::join!(follow, submit);
    assert_eq!(
        answered.unwrap().status(),
        RequestStatus::Green,
        "LIB-OWNS-FLOWS: library submits the Human verdict"
    );
    assert_eq!(
        observed.unwrap().state,
        runs::State::Green,
        "LIB-FOLLOW: existing Run observer follows the sign-off"
    );
    let listing = inspect::request_list(
        &project.state,
        Some(&run),
        Some(&project.repo),
        OffsetDateTime::now_utc(),
    )
    .await
    .unwrap();
    let listed = serde_json::to_value(listing).unwrap();
    assert_eq!(
        listed[0]["id"],
        id.as_str(),
        "LIB-FOLLOW: review listing still refers to the same request"
    );
    assert_eq!(
        listed[0]["status"], "GREEN",
        "LIB-FOLLOW: review listing leaves waiting state after submission"
    );
    assert_eq!(
        listed[0]["result"],
        json!({"kind": "human", "verdict": "GREEN", "issues": []}),
        "VE-OWN-RECORDS: the Human sign-off contains only the submitted Verify result"
    );
    let audit = project.run(&["run", "show", run.as_str()]);
    assert_eq!(
        json_output(&audit)["requests"][0]["id"],
        id.as_str(),
        "LIB-RUN-REFERENCE: CLI inspection identifies the reviewed library request"
    );
}

#[tokio::test]
async fn following_the_state_retires_a_removed_workspaces_signoff_without_a_review_search() {
    let project = Project::new();
    project.declare(&artifact(
        "app",
        r#"eval sign : human = {
            title = "Review"
            instruction = "Read the input."
        }"#,
    ));
    Limits::set_signoff_idle_grace(&project.state, Duration::ZERO).unwrap();
    let context = project.context();
    let run = runs::start(&context, &Selection::All, &VerifyOptions::default(), None)
        .await
        .unwrap()
        .run;
    let observed = runs::wait(&context, &run, Some(WATCHDOG), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(observed.state, runs::State::Yellow);
    let view = runs::view(&context, &run).await.unwrap();
    let id = &view.requests[0].id;
    assert!(view.requests[0].status().is_human_wait());
    let mut follow = runs::Follow::new(&project.state).await;
    let baseline = tokio::time::timeout(WATCHDOG, follow.next()).await.unwrap();
    assert!(
        baseline.finished.is_empty(),
        "a past completion is not replayed"
    );

    fs::remove_dir_all(&project.repo).unwrap();
    let retired = tokio::time::timeout(WATCHDOG, async {
        loop {
            let update = follow.next().await;
            assert!(
                update.finished.is_empty(),
                "review retirement did not finish a second Run"
            );
            let read = inspect::request(&project.state, id).await.unwrap();
            if !read.request.status().is_human_wait() {
                break read.request;
            }
        }
    })
    .await
    .expect("LIB-OWNS-FLOWS: removal retires the sign-off while following state alone");
    assert_eq!(retired.status(), RequestStatus::Error);
    assert_eq!(retired.error_code(), Some(FailureCode::RepositoryRemoved));
    follow.close().await.unwrap();
}

#[tokio::test]
async fn cancellation_of_a_live_run_agrees_across_cli_mcp_and_library() {
    #[derive(Debug)]
    enum Surface {
        Cli,
        Mcp,
        Library,
    }
    for surface in [Surface::Cli, Surface::Mcp, Surface::Library] {
        let project = Project::new();
        project.gate();
        let started = project.json("LIB-RUN-REFERENCE", &["verify", "--all", "--json"]);
        let id: RunId = started["run"].as_str().unwrap().parse().unwrap();
        project.ready().await;
        let context = project.context();
        let ack = match surface {
            Surface::Cli => project.json("LIB-ONE-RESULT", &["run", "cancel", id.as_str()]),
            Surface::Mcp => {
                let host = Host::start(project.command(), false, None).await;
                let ack = host
                    .tool("LIB-ONE-RESULT", "run_cancel", json!({"run":id}))
                    .await;
                host.close().await;
                ack
            }
            Surface::Library => {
                serde_json::to_value(runs::cancel(&context, &id).await.unwrap()).unwrap()
            }
        };
        assert_eq!(
            ack,
            json!({"run":id,"state":"cancelling","cancellation_requested":true}),
            "LIB-ONE-RESULT: {surface:?} acknowledges the same cancellation of its live target"
        );
        assert_eq!(
            runs::wait(&context, &id, Some(WATCHDOG), CancellationToken::new())
                .await
                .unwrap()
                .state,
            runs::State::Cancelled,
            "LIB-ONE-RESULT / LIB-FOLLOW: {surface:?} cancellation settles the targeted Run"
        );
    }
}

#[tokio::test]
async fn team_review_store_shares_a_published_result_between_isolated_states() {
    use artifactize_core::{
        auth::remote::{self, Share},
        remote::Session,
    };
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, BufReader};

    let publisher = Project::new();
    let reader = Project::new();
    let declaration = artifact("app", &runtime("check", "count"));
    publisher.declare(&declaration);
    reader.declare(&declaration);
    let service_state = publisher.state.with_file_name("team-store");
    let mut command =
        tokio::process::Command::from(publisher.command_for_state(&publisher.repo, &service_state));
    let mut server = command
        .args(["server", "run", "--listen", "127.0.0.1:0"])
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut announcement = BufReader::new(server.stdout.take().unwrap()).lines();
    let line = tokio::time::timeout(WATCHDOG, announcement.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let url = remote::parse_url(
        line.strip_prefix("Listening on ")
            .expect("team store announces its real listening address"),
    )
    .unwrap();
    let token = |name: &str, scopes: &str| {
        let output = checked_output(
            publisher
                .command_for_state(&publisher.repo, &service_state)
                .args(["server", "token", "add", name, "--scopes", scopes, "--json"]),
        );
        assert!(
            output.status.success(),
            "LIB-OWNS-FLOWS: the team store provisions access to the test publisher and reader"
        );
        json_output(&output)["token"].as_str().unwrap().to_owned()
    };
    let publisher_token = token("fixture-publisher", "read,publish");
    let reader_token = token("fixture-reader", "read");
    // The authenticated team review store is also a real HTTP service, but does
    // not offer either Streamable HTTP MCP or the old event-stream transport.
    assert_not_mcp_over_http(&url, &reader_token).await;
    remote::login(
        Some(&publisher.state),
        Some(&publisher.repo),
        url.clone(),
        Share::Summary,
        remote::BearerToken::try_from(publisher_token).unwrap(),
    )
    .await
    .unwrap();
    remote::login(
        Some(&reader.state),
        Some(&reader.repo),
        url,
        Share::Summary,
        remote::BearerToken::try_from(reader_token).unwrap(),
    )
    .await
    .unwrap();
    let published = checked_output(
        publisher
            .command()
            .env_remove("ARTIFACTIZE_REMOTE")
            .args(["verify", "--all", "--wait", "--json"]),
    );
    assert!(
        published.status.success(),
        "LIB-OWNS-FLOWS: Verify publishes reusable evidence through the team store: {published:?}"
    );
    let audit = json_output(&published);
    assert_eq!(
        fs::read_to_string(publisher.repo.join("runtime-count")).unwrap(),
        "ran\n",
        "VE-UNCHANGED: the publishing fixture executes and records its evidence once"
    );
    let key = audit["requests"][0]["key"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let session = Session::open(Some(&reader.state), Some(&reader.repo))
        .unwrap()
        .unwrap();
    let records = until(|| async {
        let records = session.lookup(std::slice::from_ref(&key)).await.unwrap();
        (!records.is_empty()).then_some(records)
    })
    .await;
    assert_eq!(
        records.len(),
        1,
        "LIB-OWNS-FLOWS: independent library client finds shared evidence without opening the publisher's state"
    );
    let consumer = checked_output(
        reader
            .command()
            .env_remove("ARTIFACTIZE_REMOTE")
            .args(["verify", "--all", "--wait", "--json"]),
    );
    assert!(
        consumer.status.success(),
        "VE-UNCHANGED: a second machine can use the team store: {consumer:?}"
    );
    let consumer = json_output(&consumer);
    assert_eq!(
        consumer["requests"][0]["source"]["kind"], "remote",
        "VE-UNCHANGED: Verify reuses the shared verdict"
    );
    assert_eq!(
        consumer["requests"][0]["source"]["runId"], audit["id"],
        "LIB-ONE-RESULT: remote reuse resolves the original Run"
    );
    let marker = reader.repo.join("runtime-count");
    assert!(
        !marker.exists(),
        "VE-UNCHANGED: the remote reuse did not run the eval on the second machine"
    );
    let forced = reader.json(
        "VE-UNCHANGED",
        &["verify", "--all", "--wait", "--force", "--json"],
    );
    assert_eq!(forced["status"], "GREEN");
    assert_eq!(
        fs::read_to_string(marker).unwrap(),
        "ran\n",
        "VE-UNCHANGED: executing this same eval on the reader writes the marker"
    );
    server.kill().await.unwrap();
}

async fn assert_not_mcp_over_http(url: &url::Url, token: &str) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let address = url.socket_addrs(|| None).unwrap()[0];
    let initialize = json!({"jsonrpc":"2.0","id":47,"method":"initialize","params":{
        "protocolVersion":rmcp::model::ProtocolVersion::LATEST_WITH_INITIALIZE,
        "capabilities":{},"clientInfo":{"name":"verify-contract","version":"1"},
    }})
    .to_string();
    for (method, route, body) in [
        ("POST", "/mcp", initialize.as_str()),
        ("POST", "/", initialize.as_str()),
        ("GET", "/sse", ""),
    ] {
        let reply = tokio::time::timeout(WATCHDOG, async {
            let mut connection = tokio::net::TcpStream::connect(address).await.unwrap();
            connection.write_all(format!("{method} {route} HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", token, body.len()).as_bytes()).await.unwrap();
            let mut reply = String::new();
            connection.read_to_string(&mut reply).await.unwrap();
            reply
        }).await.expect("MCP-STANDARD: the HTTP review-store probe does not start a persistent MCP session");
        let (headers, body) = reply
            .split_once("\r\n\r\n")
            .expect("fixture received an HTTP response");
        assert!(
            !headers
                .to_ascii_lowercase()
                .contains("content-type: text/event-stream")
                && !serde_json::from_str::<serde_json::Value>(body)
                    .is_ok_and(|value| value["jsonrpc"] == "2.0" && value["id"] == 47),
            "MCP-STANDARD: team review store is not an alternate MCP transport at {method} {route}: {reply}"
        );
    }
}

#[tokio::test]
async fn human_signoff_does_not_join_failed_owner_and_review_groups_waiting_runs() {
    let project = Project::new();
    project.declare(
        r#"
        tool contract = { human preview = builtin(op = "read", args = ["@{path self}"]) }
        artf app : files & contract = {
            path = "content.txt"
            eval sign : human = {
                title = "Review contract input"
                instruction = "Read the contract input."
            }
        }
    "#,
    );
    Limits::set_signoff_idle_grace(&project.state, Duration::from_secs(600)).unwrap();
    let context = project.context();

    // Run 1 starts the Human sign-off and Run 2 joins Run 1's live Human execution.
    let failed_run = runs::start(&context, &Selection::All, &VerifyOptions::default(), None)
        .await
        .unwrap()
        .run;
    let first_execution_id = until(|| async {
        let view = runs::view(&context, &failed_run).await.unwrap();
        view.requests
            .first()
            .filter(|request| request.status().is_human_wait())
            .and_then(|request| request.execution_id.clone())
    })
    .await;

    let second_run = runs::start(&context, &Selection::All, &VerifyOptions::default(), None)
        .await
        .unwrap()
        .run;
    let joined_before_cancel = until(|| async {
        let view = runs::view(&context, &second_run).await.unwrap();
        view.requests
            .first()
            .filter(|request| request.status().is_human_wait())
            .cloned()
    })
    .await;
    assert_eq!(
        joined_before_cancel.execution_id.as_ref(),
        Some(&first_execution_id),
        "VE-STATE-SHARED: concurrent Runs with the same reuse key join the active Human execution"
    );

    // Cancelling Run 1 settles Run 1 as ERROR and closes its execution, while Run 2 moves to a
    // fresh live Human execution rather than inheriting Run 1's error.
    runs::cancel(&context, &failed_run).await.unwrap();
    let _failed_view = until(|| async {
        let view = runs::view(&context, &failed_run).await.unwrap();
        (view.run.status() == RunStatus::Error
            && view
                .requests
                .first()
                .is_some_and(|request| request.status() == RequestStatus::Error))
        .then_some(view)
    })
    .await;
    let second_after_cancel = until(|| async {
        let view = runs::view(&context, &second_run).await.unwrap();
        view.requests
            .first()
            .filter(|request| {
                request.status().is_human_wait()
                    && request.execution_id.as_ref() != Some(&first_execution_id)
            })
            .cloned()
    })
    .await;
    let live_execution_id = second_after_cancel
        .execution_id
        .clone()
        .expect("VE-UNCHANGED: surviving follower moves to a live Human execution");
    assert_ne!(
        live_execution_id, first_execution_id,
        "VE-UNCHANGED: surviving follower no longer references the failed owner's execution"
    );

    // Run 3 with the same reuse key joins the surviving live Human execution, not Run 1's failed one.
    let third_run = runs::start(&context, &Selection::All, &VerifyOptions::default(), None)
        .await
        .unwrap()
        .run;
    let third_waiting = until(|| async {
        let view = runs::view(&context, &third_run).await.unwrap();
        view.requests
            .first()
            .filter(|request| request.status().is_human_wait())
            .cloned()
    })
    .await;
    assert_eq!(
        third_waiting.execution_id.as_ref(),
        Some(&live_execution_id),
        "VE-STATE-SHARED: a new Run after owner ERROR joins the live Human execution, not the failed one"
    );

    // Review lists one item per waiting Human execution with all waiting Runs attached.
    let query = review::search::DEFAULT.parse().unwrap();
    let reviewer = "contract-reviewer".parse().unwrap();
    let found = review::search::search(&project.state, &query, &reviewer, 0)
        .await
        .unwrap();
    assert_eq!(
        found.requests.len(),
        1,
        "VE-STATE-SHARED: Review lists one waiting Human review per reuse key, not one row per Run"
    );
    let (listed_view, listed_entry) = &found.requests[0];
    assert_eq!(
        listed_view.request.id, second_after_cancel.id,
        "VE-STATE-SHARED: Review lists the live owning request"
    );
    assert!(
        listed_entry.waiting_runs.contains(&second_run)
            && listed_entry.waiting_runs.contains(&third_run)
            && !listed_entry.waiting_runs.contains(&failed_run),
        "VE-STATE-SHARED: grouped Review entry lists every waiting Run and excludes the failed Run: {:?}",
        listed_entry.waiting_runs
    );

    // Opening the follower directly resolves to the live owner and reports both waiting Runs.
    let opened = review::read(&project.state, &third_waiting.id)
        .await
        .unwrap();
    assert_eq!(
        opened.owner.request.id, second_after_cancel.id,
        "LIB-OWNS-FLOWS: opening a joined follower resolves to the live owning request"
    );
    assert!(
        opened.waiting_runs.contains(&second_run)
            && opened.waiting_runs.contains(&third_run)
            && !opened.waiting_runs.contains(&failed_run),
        "VE-STATE-SHARED: review::read reports the waiting Runs for the shared execution: {:?}",
        opened.waiting_runs
    );

    // Follow claim through Subscription, then submit once and verify every waiting Run settles GREEN.
    let mut changes = Subscription::new(&project.state).await;
    let claim = human::claim_request(&project.state, &listed_view.request.id, &reviewer)
        .await
        .unwrap();
    tokio::time::timeout(WATCHDOG, async {
        loop {
            let current = review::read(&project.state, &third_waiting.id)
                .await
                .unwrap();
            if current.owner.claim.as_ref() == Some(&claim) {
                break;
            }
            changes.next_reconciled().await;
        }
    })
    .await
    .expect("LIB-FOLLOW: follower observes the claim on its live owner through state changes");
    changes.close().await.unwrap();

    let answer = human::Submission::new(Verdict::Green, vec![]).unwrap();
    human::submit_and_publish(
        &project.state,
        &listed_view.request.id,
        &reviewer,
        &answer,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    for waiting_run in [&second_run, &third_run] {
        let _settled = until(|| async {
            let view = runs::view(&context, waiting_run).await.unwrap();
            (view.run.status() == RunStatus::Green
                && view
                    .requests
                    .first()
                    .is_some_and(|request| request.status() == RequestStatus::Green))
            .then_some(view)
        })
        .await;
    }
    let after = review::search::search(&project.state, &query, &reviewer, 0)
        .await
        .unwrap();
    assert!(
        after.requests.is_empty(),
        "VE-UNCHANGED: recording the Human result once clears the grouped waiting review"
    );
}
