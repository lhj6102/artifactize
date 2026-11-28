use crate::support::{Host, Project, WATCHDOG, artifact, json_output, runtime, until};
use artifactize_core::{
    changes::Subscription,
    config::read_workspace_config,
    human, inspect,
    limits::Limits,
    project::{self, VerifyOptions, selection::Selection},
    query, runs,
    runtime::Verdict,
    types::{RequestStatus, RunId, RunStatus},
};
use serde_json::json;
use std::{fs, time::Duration};
use time::OffsetDateTime;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn library_graph_prediction_fingerprints_and_reuse_are_one_flow() {
    let project = Project::new();
    project.declare(&format!(
        "{}{}",
        artifact("basis", "basis = true"),
        artifact(
            "app",
            &runtime("check", "pass")
                .replace("title = \"check\"", "title = \"check\"\n deps = [basis]")
        )
    ));
    let config = read_workspace_config(&project.repo).unwrap();
    let graph = query::graph(&config, &Selection::All).unwrap();
    assert_eq!(
        graph.relations.len(),
        1,
        "VE-ENGINE-OWNS / LIB-OWNS-FLOWS: read the declaration and its dependency edge through the library"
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
        "LIB-SURFACES-CALL / LIB-ONE-RESULT: library graph is that same operation"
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
    let reused = predict().await.unwrap();
    assert_eq!(
        reused.counts.reuse, 1,
        "VE-UNCHANGED / VE-ENGINE-OWNS: unchanged evidence is reusable"
    );
    let cli_reused = project.json("VE-UNCHANGED", &["verify", "--all", "--wait", "--json"]);
    assert_eq!(
        cli_reused["requests"][0]["source"]["runId"],
        first.run.as_str(),
        "VE-UNCHANGED / LIB-SURFACES-CALL: CLI reuses a library-submitted Run's evidence"
    );
    fs::write(
        project.repo.join("content.txt"),
        "changed fingerprint input",
    )
    .unwrap();
    let changed = predict().await.unwrap();
    assert_eq!(
        changed.counts.execute, 1,
        "VE-ENGINE-OWNS / VE-UNCHANGED: updated content invalidates evidence"
    );
    assert_ne!(
        before.evals[0].key, changed.evals[0].key,
        "VE-ENGINE-OWNS: derive a different reuse identity for different inputs"
    );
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
    let mut changes = Subscription::new(&project.state).await;
    // Ignore initial registration. Validate the first subsequently rendered change.
    tokio::time::timeout(WATCHDOG, changes.next_state())
        .await
        .unwrap();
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
    tokio::time::timeout(WATCHDOG, changes.next_state()).await.expect("LIB-FOLLOW: observe a new library worktree-state notification after releasing the fixture");
    changes.close().await.unwrap();
    let result = runs::view(&context, &run).await.unwrap();
    let cli = project.json("CLI-JSON", &["run", "show", &id]);
    let mcp = first.read("CLI-JSON", "run_show", json!({"run":run})).await;
    assert_eq!(
        mcp, cli,
        "LIB-ONE-RESULT / CLI-JSON: inspection returns the same Run JSON after settlement"
    );
    assert_eq!(
        serde_json::to_value(query::run_output(&result, OffsetDateTime::now_utc())).unwrap(),
        cli,
        "LIB-SURFACES-CALL / LIB-ONE-RESULT: same library Run representation consumed by the surfaces"
    );
    first.close().await;
    second.close().await;
}

#[tokio::test]
async fn library_owns_review_follow_claim_and_submit_and_persists_limits() {
    let project = Project::new();
    project.declare(&artifact(
        "app",
        "eval sign : human = { title = \"Review contract input\"\n instruction = \"Read the contract input.\" }",
    ));
    let grace = Duration::from_secs(600);
    Limits::set_signoff_idle_grace(&project.state, grace).unwrap();
    assert_eq!(
        Limits::read(&project.state).unwrap().signoff_idle_grace(),
        grace,
        "LIB-OWNS-FLOWS: library owns persisted limits"
    );
    assert_eq!(
        project.json("LIB-SURFACES-CALL", &["limits", "--json"])["signoffIdleGraceSeconds"],
        600,
        "LIB-ONE-RESULT: CLI sees the library's setting"
    );
    let context = project.context();
    let run = runs::start(&context, &Selection::All, &VerifyOptions::default(), None)
        .await
        .unwrap()
        .run;
    let id = until(|| async {
        let request = inspect::request_list(
            &project.state,
            Some(&run),
            Some(&project.repo),
            OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();
        let value = serde_json::to_value(request).unwrap();
        matches!(
            value[0]["status"].as_str(),
            Some("WAITING_HUMAN" | "DEFERRED")
        )
        .then(|| value[0]["id"].as_str().unwrap().parse().unwrap())
    })
    .await;
    let waiting = runs::view(&context, &run).await.unwrap();
    assert_eq!(
        waiting.run.status(),
        RunStatus::WaitingHuman,
        "LIB-FOLLOW: library reports waiting review on this Run"
    );
    let reviewer = "contract-reviewer".parse().unwrap();
    let (review, from) = human::open(&project.state, &id).await.unwrap();
    assert_eq!(
        from, project.repo,
        "LIB-RUN-REFERENCE: Review resolves the same project from the request ref"
    );
    let claim = human::claim(&review, &id, &reviewer).await.unwrap();
    assert_eq!(
        claim.request_id, id,
        "LIB-OWNS-FLOWS / VE-ENGINE-OWNS: library claims the waiting Human request"
    );
    let follow = runs::wait(&context, &run, Some(WATCHDOG), CancellationToken::new());
    let answer = human::Submission::new(Verdict::Green, vec![]).unwrap();
    let submit = human::submit(&review, &id, &reviewer, &answer, CancellationToken::new());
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
    review.close().await.unwrap();
    let audit = project.run(&["run", "show", run.as_str()]);
    assert_eq!(
        json_output(&audit)["requests"][0]["id"],
        id.as_str(),
        "LIB-RUN-REFERENCE: CLI inspection identifies the reviewed library request"
    );
}

#[tokio::test]
async fn library_cancels_a_cli_accepted_run_without_direct_state_access() {
    let project = Project::new();
    project.gate();
    let id = project.json("LIB-RUN-REFERENCE", &["verify", "--all", "--json"])["run"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    project.ready().await;
    let context = project.context();
    assert!(
        runs::cancel(&context, &id)
            .await
            .unwrap()
            .cancellation_requested,
        "LIB-OWNS-FLOWS: library can cancel a CLI-submitted Run"
    );
    assert_eq!(
        runs::wait(&context, &id, Some(WATCHDOG), CancellationToken::new())
            .await
            .unwrap()
            .state,
        runs::State::Cancelled,
        "LIB-FOLLOW: observe settled cancelled Run through the library"
    );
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
    let declaration = artifact("app", &runtime("check", "pass"));
    publisher.declare(&declaration);
    reader.declare(&declaration);
    let service_state = publisher.state.with_file_name("team-store");
    let mut command = tokio::process::Command::new(publisher.executable());
    command.arg("--state-dir").arg(&service_state);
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
        let output = std::process::Command::new(publisher.executable())
            .arg("--state-dir")
            .arg(&service_state)
            .args(["server", "token", "add", name, "--scopes", scopes, "--json"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "LIB-OWNS-FLOWS: the team store provisions access to the test publisher and reader"
        );
        remote::BearerToken::try_from(json_output(&output)["token"].as_str().unwrap().to_owned())
            .unwrap()
    };
    let publisher_token = token("fixture-publisher", "read,publish");
    let reader_token = token("fixture-reader", "read");
    remote::login(
        Some(&publisher.state),
        Some(&publisher.repo),
        url.clone(),
        Share::Summary,
        publisher_token,
    )
    .await
    .unwrap();
    remote::login(
        Some(&reader.state),
        Some(&reader.repo),
        url,
        Share::Summary,
        reader_token,
    )
    .await
    .unwrap();
    let published = publisher
        .command()
        .env_remove("ARTIFACTIZE_REMOTE")
        .args(["verify", "--all", "--wait", "--json"])
        .output()
        .unwrap();
    assert!(
        published.status.success(),
        "VE-ENGINE-OWNS / LIB-OWNS-FLOWS: Verify publishes reusable evidence through the team store: {published:?}"
    );
    let audit = json_output(&published);
    let key = audit["requests"][0]["key"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let session = Session::open(Some(&reader.state), Some(&reader.repo))
        .unwrap()
        .unwrap();
    let records = session.lookup(&[key]).await.unwrap();
    assert_eq!(
        records.len(),
        1,
        "LIB-OWNS-FLOWS: independent library client finds shared evidence without opening the publisher's state"
    );
    let consumer = reader
        .command()
        .env_remove("ARTIFACTIZE_REMOTE")
        .args(["verify", "--all", "--wait", "--json"])
        .output()
        .unwrap();
    assert!(
        consumer.status.success(),
        "VE-UNCHANGED: a second machine can use the team store: {consumer:?}"
    );
    let consumer = json_output(&consumer);
    assert_eq!(
        consumer["requests"][0]["source"]["kind"], "remote",
        "VE-ENGINE-OWNS / VE-UNCHANGED: Verify reuses the shared verdict"
    );
    assert_eq!(
        consumer["requests"][0]["source"]["runId"], audit["id"],
        "LIB-ONE-RESULT: remote reuse resolves the original Run"
    );
    server.kill().await.unwrap();
}
