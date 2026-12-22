use crate::support::wire::Wire;
use crate::support::{
    Host, Project, WATCHDOG, artifact, checked_output, declare_outcomes, platform, runtime, until,
};
use rmcp::model::{
    CallToolResponse, CancelTaskParams, CreateTaskResult, GetTaskParams, ReadResourceRequestParams,
    ReadResourceResponse, ResourceContents, TASKS_EXTENSION_ID, TaskPayload, TaskStatus,
};
use serde_json::{Value, json};
use std::{fs, process::Stdio, time::Duration};
use tokio::io::AsyncWriteExt;

fn verify_args() -> Value {
    json!({"scope":{"kind":"all"},"request_key":"same-key"})
}

async fn task(host: &Host, args: Value) -> (CreateTaskResult, String) {
    let response = host.call("verify", args).await;
    let CallToolResponse::Task(task) = response else {
        panic!("MCP-TASK: a declaring host must get a Task from verify: {response:?}");
    };
    let run = task.meta.as_ref().unwrap().0["dev.artifactize/run"]
        .as_str()
        .expect("MCP-TASK: the Task seed already carries the Run reference")
        .to_owned();
    let meta = &task.meta.as_ref().unwrap().0;
    assert!(
        meta["verify_url"]
            .as_str()
            .unwrap()
            .ends_with(&format!("/?run={run}"))
    );
    assert!(meta["review_urls"].is_object());
    (task, run)
}

async fn settled(host: &Host, run: &str) -> Value {
    until(|| async {
        let audit = host
            .read(
                "MCP-VERIFY-TOOLS",
                "run_show",
                json!({"run":run,"seconds":1}),
            )
            .await;
        (!matches!(audit["status"].as_str(), Some("RUNNING" | "WAITING_HUMAN"))).then_some(audit)
    })
    .await
}

async fn task_details(host: &Host, id: &str) -> rmcp::model::DetailedTask {
    tokio::time::timeout(WATCHDOG, host.peer.get_task(GetTaskParams::new(id)))
        .await
        .unwrap()
        .expect("MCP-TASK: the returned Task ID resolves at once")
        .task
}

/// Task completion is published independently of the terminal Run record.
async fn completed_task(host: &Host, id: &str) -> rmcp::model::DetailedTask {
    until(|| async {
        let task = task_details(host, id).await;
        match task.status() {
            TaskStatus::Working => None,
            TaskStatus::Completed => Some(task),
            other => panic!("MCP-TASK-OUTCOME: expected completion, got {other:?}"),
        }
    })
    .await
}

#[tokio::test]
async fn tool_catalog_is_the_standard_three_tool_contract_plus_other_released_tools() {
    let project = Project::new();
    let host = Host::start(project.command(), true, None).await;
    assert!(
        host.peer
            .peer_info()
            .expect("MCP-STANDARD: peer advertises capabilities")
            .capabilities
            .supports_tasks(),
        "MCP-TASK: server declares SEP-2663"
    );
    let mut tools: Vec<_> = host
        .peer
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|tool| tool.name.into_owned())
        .collect();
    tools.sort();
    assert_eq!(
        tools,
        [
            "cache_show",
            "config_check",
            "config_expand",
            "config_graph",
            "config_symbols",
            "config_tips",
            "doctor",
            "models",
            "plugin_add",
            "plugin_list",
            "plugin_remove",
            "remote_status",
            "request_list",
            "request_logs",
            "request_show",
            "run_cancel",
            "run_list",
            "run_show",
            "session_show",
            "status",
            "tools_check",
            "verify"
        ],
        "MCP-STANDARD / MCP-VERIFY-TOOLS: tools/list exposes the three Verify tools; every other tool stays as released"
    );
    host.close().await;
}

#[tokio::test]
async fn retired_verify_operations_are_not_callable_with_valid_arguments() {
    let project = Project::new();
    project.gate();
    let host = Host::start(project.command(), false, None).await;
    let run = host.tool("MCP-VERIFY-TOOLS", "verify", verify_args()).await["run"].clone();
    project.ready().await;
    let mut wire = Wire::start(project.command(), "not-a-fixture-secret", false).await;
    for (old, args) in [
        (
            "verify_start",
            json!({"scope":{"kind":"all"},"request_key":"retired-start"}),
        ),
        ("verify_status", json!({"run":run})),
        ("verify_wait", json!({"run":run,"seconds":1})),
        ("verify_watch", json!({"run":run})),
        ("verify_cancel", json!({"run":run})),
    ] {
        assert_retired(&mut wire, old, args).await;
    }
    assert_eq!(
        host.read("MCP-VERIFY-TOOLS", "run_show", json!({"run":run}))
            .await["status"],
        "RUNNING",
        "MCP-VERIFY-TOOLS: retired operations do not cancel the Run"
    );
    assert_eq!(
        host.read("MCP-VERIFY-TOOLS", "run_list", json!({}))
            .await
            .as_array()
            .unwrap()
            .len(),
        1,
        "MCP-VERIFY-TOOLS: retired start does not create a Run"
    );
    project.release();
    let run = run.as_str().unwrap();
    assert_eq!(settled(&host, run).await["status"], "GREEN");
    assert_retired(&mut wire, "verify_result", json!({"run":run})).await;
    wire.close().await;
    host.close().await;
}

async fn assert_retired(wire: &mut Wire, name: &str, args: Value) {
    let reply = wire
        .request(
            "tools/call",
            json!({
                "name":name,"arguments":args,"_meta":{"progressToken":"retired-operation"}
            }),
        )
        .await;
    assert!(
        reply["error"].is_object() || reply["result"]["isError"] == true,
        "MCP-VERIFY-TOOLS: a valid legacy {name} call is refused: {reply}"
    );
}

#[tokio::test]
async fn overlapping_same_key_submissions_share_a_run_and_task_cancel_stays_terminal() {
    let project = Project::new();
    project.gate();
    let tasks = Host::start(project.command(), true, None).await;
    let ordinary = Host::with_capabilities(
        project.command(),
        json!({
            "extensions": {"test.example/unrelated-extension": {}},
        }),
        None,
    )
    .await;
    // Submit the first attempt concurrently, not as a replay after either host has an ack.
    let ((handle, run), replay) = tokio::join!(
        task(&tasks, verify_args()),
        ordinary.tool("MCP-TASK / MCP-RETRY", "verify", verify_args())
    );
    assert_eq!(
        replay["run"], run,
        "MCP-TASK / MCP-RETRY: concurrent ordinary and Task admissions agree"
    );
    project.ready().await;
    assert_eq!(
        task_details(&tasks, &handle.task.task_id).await.status(),
        TaskStatus::Working,
        "MCP-TASK: the original Task seed returns before gated work finishes"
    );
    assert_eq!(
        ordinary
            .read("MCP-RUN-OWNED", "run_show", json!({"run":run}))
            .await["status"],
        "RUNNING",
        "MCP-RUN-OWNED: another host can inspect the active Run"
    );
    tasks
        .peer
        .cancel_task(CancelTaskParams::new(handle.task.task_id.clone()))
        .await
        .unwrap();
    assert_eq!(
        task_details(&tasks, &handle.task.task_id).await.status(),
        TaskStatus::Cancelled,
        "MCP-TASK-CANCEL: Task cancellation ends the working Task"
    );
    ordinary.close().await;

    let reconnected = Host::start(project.command(), false, None).await;
    for (field, changed) in [
        ("comment", json!("a different attempt")),
        ("scope", json!({"kind":"eval","evalId":"app/check"})),
    ] {
        let mut different = verify_args();
        different[field] = changed;
        assert_eq!(
            reconnected.result("verify", different).await.is_error,
            Some(true),
            "MCP-RETRY: conflicting {field} is refused after reconnect"
        );
    }
    assert_eq!(
        reconnected.tool("MCP-RETRY", "verify", verify_args()).await["run"],
        run,
        "MCP-RETRY: another host replays the same durable key"
    );
    let listing = reconnected.read("MCP-RETRY", "run_list", json!({})).await;
    assert_eq!(
        listing.as_array().unwrap().len(),
        1,
        "MCP-RETRY: overlapping and conflicting attempts leave one Run"
    );
    project.release();
    assert_eq!(
        settled(&reconnected, &run).await["status"],
        "GREEN",
        "MCP-TASK-CANCEL: detached Run did all its work"
    );
    assert_eq!(
        task_details(&tasks, &handle.task.task_id).await.status(),
        TaskStatus::Cancelled,
        "MCP-TASK-OUTCOME: the cancelled Task does not become completed when the Run settles"
    );
    tasks.close().await;
    reconnected.close().await;
}

#[tokio::test]
async fn disconnecting_the_submitting_host_leaves_its_fresh_run_active() {
    for tasks in [false, true] {
        let project = Project::new();
        project.gate();
        let submitting = Host::start(project.command(), tasks, None).await;
        let (task_id, run) = if tasks {
            let (live, run) = task(&submitting, verify_args()).await;
            (Some(live.task.task_id), run)
        } else {
            let result = submitting
                .tool("MCP-RUN-OWNED", "verify", verify_args())
                .await;
            (None, result["run"].as_str().unwrap().to_owned())
        };
        project.ready().await;
        if let Some(id) = task_id {
            assert_eq!(
                task_details(&submitting, &id).await.status(),
                TaskStatus::Working,
                "MCP-RUN-OWNED: the Task is live when the submitting host disconnects"
            );
        }
        submitting.close().await;
        // Let the Run finish with no host connected and without retrying the submission.
        project.release();
        let finished = project.json("MCP-RUN-OWNED", &["run", "show", &run, "--wait"]);
        assert_eq!(
            finished["status"], "GREEN",
            "MCP-RUN-OWNED: the freshly submitted Run settles without an MCP connection (Tasks={tasks})"
        );
        let reconnected = Host::start(project.command(), false, None).await;
        let saved = reconnected
            .read("MCP-RUN-OWNED", "run_show", json!({"run":run}))
            .await;
        assert_eq!(
            saved, finished,
            "MCP-RUN-OWNED: a new host reads the original Run and its outcome (Tasks={tasks})"
        );
        reconnected.close().await;
    }
}

#[tokio::test]
async fn one_bounded_run_show_waits_for_the_controlled_run_change() {
    let project = Project::new();
    project.declare(&format!(
        "{}{}",
        artifact("first", &runtime("check", "gate-first")),
        artifact("held", &runtime("check", "gate"))
    ));
    let request = |audit: &Value, eval: &str| {
        audit["requests"]
            .as_array()
            .unwrap()
            .iter()
            .find(|request| request["evalId"] == eval)
            .unwrap()["status"]
            .clone()
    };
    let host = Host::start(project.command(), false, None).await;
    let run = host.tool("MCP-VERIFY-TOOLS", "verify", verify_args()).await["run"].clone();
    project.ready().await;
    until(|| async { project.repo.join("ready-first").is_file().then_some(()) }).await;
    let mut wire = Wire::start(project.command(), "not-a-fixture-secret", false).await;
    let held = wire.tool("run_show", json!({"run":run})).await;
    assert_eq!(
        request(&single_page("MCP-VERIFY-TOOLS", &held), "first/check"),
        "RUNNING",
        "MCP-VERIFY-TOOLS: the immediate read shows the still-gated request"
    );
    let id = wire
        .begin(
            "tools/call",
            json!({"name":"run_show","arguments":{"run":run,"seconds":30}}),
        )
        .await;
    // Same pipe, independent shorter deadline and no writes. This gives a read that
    // ignores `seconds` an opportunity to reply before we change the Run ourselves.
    let still_held = tokio::time::timeout(
        Duration::from_secs(10),
        wire.tool("run_show", json!({"run":run,"seconds":1})),
    )
    .await
    .expect("MCP-VERIFY-TOOLS: a one-second held read respects its bound");
    assert_eq!(
        single_page("MCP-VERIFY-TOOLS", &still_held)["status"],
        "RUNNING",
        "MCP-VERIFY-TOOLS: expiry returns the still-gated Run"
    );
    assert!(
        !wire.has_reply(id),
        "MCP-VERIFY-TOOLS: the longer read must not return a held snapshot immediately"
    );
    fs::write(project.repo.join("release-first"), "release").unwrap();
    let changed = single_page("MCP-VERIFY-TOOLS", &wire.reply(id).await);
    assert_eq!(
        changed["id"], run,
        "MCP-VERIFY-TOOLS: the same request observes the original Run"
    );
    assert_eq!(
        request(&changed, "first/check"),
        "GREEN",
        "MCP-VERIFY-TOOLS: the original long read sees the released eval, not the initial snapshot"
    );
    assert_eq!(request(&changed, "held/check"), "RUNNING");
    assert_eq!(
        changed["status"], "RUNNING",
        "MCP-VERIFY-TOOLS: a change returns before the whole Run settles"
    );
    project.release();
    assert_eq!(
        settled(&host, run.as_str().unwrap()).await["status"],
        "GREEN",
        "MCP-VERIFY-TOOLS: the released Run eventually settles"
    );
    wire.close().await;
    host.close().await;
}

fn single_page(clause: &str, reply: &Value) -> Value {
    assert!(
        reply["error"].is_null() && reply["result"]["isError"] != true,
        "{clause}: inspection succeeds: {reply}"
    );
    assert_eq!(
        reply["result"]["structuredContent"]["next_cursor"],
        Value::Null,
        "{clause}: the small fixture inspection fits one page: {reply}"
    );
    let text = reply["result"]["structuredContent"]["entries"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{clause}: inspection contains a text entry: {reply}"));
    serde_json::from_str(text)
        .unwrap_or_else(|error| panic!("{clause}: inspection contains valid JSON: {error}"))
}

#[tokio::test]
async fn every_run_outcome_completes_a_task_and_yellow_names_waiting_review() {
    let project = Project::new();
    declare_outcomes(&project);
    let host = Host::start(project.command(), true, None).await;
    let ordinary = Host::start(project.command(), false, None).await;
    let context = project.context();
    for (kind, id, status) in [
        ("artifact", "green", "GREEN"),
        ("artifact", "red", "RED"),
        ("artifact", "error", "ERROR"),
        ("eval", "incomplete/check", "INCOMPLETE"),
        ("artifact", "yellow", "YELLOW"),
    ] {
        let field = if kind == "eval" {
            "evalId"
        } else {
            "artifactId"
        };
        let (task, run) = task(&host, json!({"scope":{"kind":kind,field:id}})).await;
        let audit = settled(&ordinary, &run).await;
        assert_eq!(
            audit["status"], status,
            "MCP-TASK-OUTCOME: independent Run inspection agrees with fixture"
        );
        if status == "ERROR" {
            let summary = ordinary
                .read(
                    "LIB-RUN-SUMMARY",
                    "run_show",
                    json!({"run":run,"summary":true}),
                )
                .await;
            assert_eq!(summary["counts"]["ERROR"], 1);
            assert_eq!(summary["requests_needing_action"][0]["eval"], "error/check");
            assert_eq!(summary["requests_needing_action"][0]["status"], "ERROR");
        }
        let cli = project.json("CLI-JSON", &["run", "show", &run, "--json"]);
        assert_eq!(
            cli, audit,
            "CLI-JSON / LIB-ONE-RESULT: both inspection surfaces return the same {status} Run"
        );
        let direct = artifactize_core::runs::view(&context, &run.parse().unwrap())
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(
                artifactize_core::runs::links::audit(
                    &context,
                    &direct,
                    time::OffsetDateTime::UNIX_EPOCH,
                )
                .await
            )
            .unwrap(),
            audit,
            "LIB-ONE-RESULT: the library returns the same {status} Run as CLI and MCP"
        );
        let detail = completed_task(&host, &task.task.task_id).await;
        let TaskPayload::Completed { result } = detail.payload else {
            panic!(
                "MCP-TASK-OUTCOME / MCP-SIGNOFFS: {status} must be completed, not {:?}",
                detail.status()
            );
        };
        let outcome = &result["structuredContent"];
        host.conforms("verify", outcome);
        assert_eq!(outcome["verify_url"], audit["verify_url"]);
        assert_eq!(outcome["review_urls"], audit["review_urls"]);
        assert_eq!(
            outcome["run"], run,
            "MCP-TASK-OUTCOME: final result carries seed Run reference"
        );
        assert_eq!(
            outcome["outcome"], status,
            "MCP-TASK-OUTCOME: final result carries the outcome"
        );
        if status == "YELLOW" {
            assert_eq!(
                outcome["waiting_signoff_count"], 1,
                "MCP-SIGNOFFS: YELLOW reports pending sign-off, not input_required; Task: {outcome}; Run: {audit}"
            );
            assert_eq!(
                outcome["waiting_signoffs"][0]["eval"], "yellow/sign",
                "MCP-SIGNOFFS: identifies the eval to answer in Review"
            );
            let waiting = audit["requests"]
                .as_array()
                .unwrap()
                .iter()
                .find(|request| request["evalId"] == "yellow/sign")
                .unwrap();
            assert!(
                matches!(
                    waiting["status"].as_str(),
                    Some("WAITING_HUMAN" | "DEFERRED")
                ),
                "MCP-SIGNOFFS: ordinary Run inspection also identifies the waiting review"
            );
            let requests = host
                .read("MCP-SIGNOFFS", "request_list", json!({"run":run}))
                .await;
            assert_eq!(
                outcome["waiting_signoffs"][0]["request"], requests[0]["id"],
                "MCP-SIGNOFFS: identifies the exact waiting request"
            );
            let request = waiting["id"].as_str().unwrap();
            assert!(
                outcome["review_urls"][request]
                    .as_str()
                    .unwrap()
                    .ends_with(&format!("/?request={request}"))
            );
            let reviewer = "contract-yellow-reviewer";
            project.json(
                "MCP-SIGNOFFS",
                &[
                    "request",
                    "claim",
                    request,
                    "--reviewer",
                    reviewer,
                    "--json",
                ],
            );
            let answer = project.json(
                "MCP-SIGNOFFS",
                &[
                    "request",
                    "submit",
                    request,
                    "--reviewer",
                    reviewer,
                    "--verdict",
                    "GREEN",
                    "--json",
                ],
            );
            assert_eq!(
                answer["result"]["verdict"], "GREEN",
                "MCP-SIGNOFFS: the exact request is answerable in Review after YELLOW"
            );
            let rerun = project.json("VE-UNCHANGED", &["verify", "yellow", "--wait", "--json"]);
            assert_eq!(
                rerun["status"], "GREEN",
                "VE-UNCHANGED: the answered sign-off satisfies the unchanged project"
            );
            assert_eq!(
                rerun["requests"][0]["source"]["requestId"], request,
                "VE-UNCHANGED: the new Run reuses the exact Human answer"
            );
        }
    }
    assert!(
        !host.asked_for_input(),
        "MCP-SIGNOFFS: no sign-off is requested even with an input-capable host"
    );
    ordinary.close().await;
    host.close().await;
}

#[tokio::test]
async fn task_read_failure_carries_a_json_rpc_error_not_a_run_outcome() {
    let project = Project::new();
    project.gate();
    let host = Host::start(project.command(), true, None).await;
    let (handle, run) = task(&host, verify_args()).await;
    project.ready().await;
    let task_id = &handle.task.task_id;
    assert_eq!(
        task_details(&host, task_id).await.status(),
        TaskStatus::Working
    );

    // Settle the Run from an ordinary host without polling the Task, then take
    // the entire fixture state directory offline. The regular file in its place
    // induces a read error without depending on the files the store contains.
    let ordinary = Host::start(project.command(), false, None).await;
    project.release();
    assert_eq!(
        settled(&ordinary, &run).await["status"],
        "GREEN",
        "MCP-TASK-OUTCOME: the independent Run succeeded"
    );
    ordinary.close().await;
    let parked = project.state.with_extension("parked");
    // Replacing the directory may wait for the retiring worker's last file handles.
    until(|| async { fs::rename(&project.state, &parked).ok() }).await;
    fs::write(
        &project.state,
        b"fixture state directory temporarily offline",
    )
    .unwrap();
    assert_eq!(
        host.result("run_show", json!({"run":run})).await.is_error,
        Some(true),
        "MCP-TASK-OUTCOME: the successful Run is temporarily unreadable in the admitted project"
    );
    let detail = task_details(&host, task_id).await;
    let TaskPayload::Failed { error } = detail.payload else {
        panic!(
            "MCP-TASK-OUTCOME: a failed Task read carries a JSON-RPC error, not a Run outcome: {detail:?}"
        );
    };
    assert!(
        error["code"].as_i64().is_some() && error["message"].is_string(),
        "MCP-TASK-OUTCOME: failed embeds a JSON-RPC error object: {error:?}"
    );
    fs::remove_file(&project.state).unwrap();
    fs::rename(parked, &project.state).unwrap();
    assert_eq!(
        settled(&host, &run).await["status"],
        "GREEN",
        "MCP-TASK-OUTCOME: observation failure was not a failure of the Run itself"
    );
    host.close().await;
}

#[tokio::test]
async fn explicit_run_cancel_does_not_label_the_task_cancelled() {
    let project = Project::new();
    project.declare(&format!(
        "{}{}",
        artifact("app", &runtime("check", "gate")),
        artifact("other", &runtime("check", "gate-mcp"))
    ));
    let host = Host::start(project.command(), true, None).await;
    let selection = |id| json!({"scope":{"kind":"artifact","artifactId":id}});
    let (task, run) = task(&host, selection("app")).await;
    let ordinary = Host::start(project.command(), false, None).await;
    let other = ordinary
        .tool("MCP-VERIFY-TOOLS", "verify", selection("other"))
        .await;
    let other_run = other["run"].as_str().unwrap();
    until(|| async { project.repo.join("ready-mcp").is_file().then_some(()) }).await;
    project.ready().await;
    let ack = host
        .tool("MCP-VERIFY-TOOLS", "run_cancel", json!({"run":run}))
        .await;
    assert_eq!(
        ack["cancellation_requested"], true,
        "MCP-VERIFY-TOOLS: explicit Run cancellation is acknowledged"
    );
    let audit = settled(&host, &run).await;
    assert_eq!(
        audit["requests"][0]["errorCode"], "CANCELLED",
        "MCP-VERIFY-TOOLS: the selected Run is cancelled"
    );
    let detail = completed_task(&host, &task.task.task_id).await;
    let TaskPayload::Completed { result } = detail.payload else {
        panic!("MCP-TASK-OUTCOME: explicit Run cancel is not Task cancel: {detail:?}");
    };
    assert_eq!(
        result["structuredContent"]["run"], run,
        "MCP-TASK-OUTCOME: completion retains the cancelled Run's reference"
    );
    assert_eq!(
        result["structuredContent"]["outcome"], audit["requests"][0]["errorCode"],
        "MCP-TASK-OUTCOME: completion reports the independently observed Run cancellation outcome"
    );
    assert_eq!(
        ordinary
            .read("MCP-VERIFY-TOOLS", "run_show", json!({"run":other_run}))
            .await["status"],
        "RUNNING",
        "MCP-VERIFY-TOOLS: cancelling one Run leaves another active"
    );
    project.release();
    assert_eq!(
        settled(&ordinary, other_run).await["status"],
        "GREEN",
        "MCP-VERIFY-TOOLS: the unrelated Run completes normally"
    );
    ordinary.close().await;
    host.close().await;
}

#[tokio::test]
async fn project_precedence_and_task_binding_are_stable() {
    let project = Project::new();
    project.gate();
    let alternative = project.sibling("alt");
    let cwd = project.sibling("cwd");
    let explicit = project.sibling("explicit");
    Project::declare_in(&explicit, &artifact("explicit", &runtime("check", "pass")));
    Project::declare_in(
        &alternative,
        &artifact("alternative", &runtime("check", "red")),
    );
    Project::declare_in(&cwd, &artifact("cwd", &runtime("check", "pass")));
    let repo = Host::start(
        project.command_in(&cwd, Some(&alternative)),
        false,
        Some(&[&project.repo]),
    )
    .await;
    let symbol = |artifact: &str| json!({"artifact":artifact});
    for (path, artifact, verdict) in [
        (None, "alternative", "RED"),
        (Some(&explicit), "explicit", "GREEN"),
    ] {
        let mut args = json!({"scope":{"kind":"all"}});
        if let Some(path) = path {
            args["project"] = json!(path);
        }
        let submitted = repo.tool("MCP-PROJECT", "verify", args.clone()).await;
        args.as_object_mut().unwrap().remove("scope");
        args["run"] = submitted["run"].clone();
        let finished = until(|| async {
            let audit = repo.read("MCP-PROJECT", "run_show", args.clone()).await;
            (audit["status"] != "RUNNING").then_some(audit)
        })
        .await;
        assert_eq!(
            finished["requests"][0]["evalId"],
            format!("{artifact}/check"),
            "MCP-PROJECT: the submission uses an explicit project before --repo, or --repo before roots/cwd"
        );
        assert_eq!(finished["status"], verdict);
    }
    repo.close().await;

    let host = Host::start(
        project.command_in(&cwd, None),
        true,
        Some(&[&project.repo, &alternative]),
    )
    .await;
    let ordinary = Host::start(
        project.command_in(&cwd, None),
        false,
        Some(&[&project.repo, &alternative]),
    )
    .await;
    let mut ordinary_args = verify_args();
    ordinary_args["request_key"] = json!("ordinary-original");
    let ordinary_run = ordinary.tool("MCP-PROJECT", "verify", ordinary_args).await["run"].clone();
    let (admitted, run) = task(&host, verify_args()).await;
    project.ready().await;
    host.change_roots(&[&alternative]).await;
    ordinary.change_roots(&[&alternative]).await;
    until(|| async {
        let expanded = host.result("config_expand", symbol("alternative")).await;
        (expanded.is_error != Some(true)).then_some(())
    })
    .await;
    let (_, new_run) = task(&host, verify_args()).await;
    assert_ne!(
        new_run, run,
        "MCP-PROJECT / MCP-RETRY: same key in new root starts a distinct attempt"
    );
    let replacement = settled(&host, &new_run).await;
    assert_eq!(
        replacement["requests"][0]["evalId"], "alternative/check",
        "MCP-PROJECT: later admissions execute at the new root"
    );
    assert_eq!(
        replacement["status"], "RED",
        "MCP-PROJECT: the changed root has a different outcome"
    );
    assert_eq!(
        task_details(&host, &admitted.task.task_id).await.status(),
        TaskStatus::Working,
        "MCP-PROJECT: Task still observes its admitted project after a roots change"
    );
    assert_eq!(
        host.result("run_show", json!({"run":run})).await.is_error,
        Some(true),
        "MCP-PROJECT: a Run is not exposed under a different project"
    );
    project.release();
    let audit = host
        .read(
            "MCP-PROJECT",
            "run_show",
            json!({"run":run,"project":project.repo}),
        )
        .await;
    assert_eq!(
        audit["requests"][0]["evalId"], "app/check",
        "MCP-PROJECT: changing roots cannot change the admitted project's Run"
    );
    let detail = completed_task(&host, &admitted.task.task_id).await;
    let TaskPayload::Completed { result } = detail.payload else {
        panic!("MCP-PROJECT: changes to roots do not interrupt the admitted Task: {detail:?}");
    };
    assert_eq!(
        result["structuredContent"]["run"], run,
        "MCP-PROJECT: completed Task retains its original Run reference"
    );
    assert_eq!(
        result["structuredContent"]["outcome"], "GREEN",
        "MCP-PROJECT: Task completion stays bound to the original root and outcome"
    );
    let ordinary_audit = until(|| async {
        let audit = ordinary
            .read(
                "MCP-PROJECT",
                "run_show",
                json!({"run":ordinary_run,"project":project.repo}),
            )
            .await;
        (audit["status"] != "RUNNING").then_some(audit)
    })
    .await;
    assert_eq!(
        ordinary_audit["requests"][0]["evalId"], "app/check",
        "MCP-PROJECT: ordinary admission keeps its original root too"
    );
    assert_eq!(ordinary_audit["status"], "GREEN");
    ordinary.close().await;
    host.close().await;
    let fallback = Host::start(project.command_in(&cwd, None), false, None).await;
    let submitted = fallback.tool("MCP-PROJECT", "verify", verify_args()).await;
    let audit = settled(&fallback, submitted["run"].as_str().unwrap()).await;
    assert_eq!(
        audit["requests"][0]["evalId"], "cwd/check",
        "MCP-PROJECT: verify uses cwd when no stronger project is named"
    );
    assert_eq!(audit["status"], "GREEN");
    fallback.close().await;
}

#[tokio::test]
async fn managed_secret_stays_out_of_tool_errors_results_and_logs() {
    let project = Project::new();
    // A real saved credential, chosen so the same value can occur in a waiting eval's ID.
    const SECRET: &str = "contractcredentialthatmustnotescape";
    fs::write(
        project.repo.join("log-text"),
        format!("before {SECRET} after"),
    )
    .unwrap();
    login(&project, SECRET).await;

    // Keep an ordinary result containing recorded output and check both representations,
    // any metadata, and notifications before the result or until the pipe closes.
    project.declare(&artifact("app", &runtime("check", "announce")));
    let audit = project.json("MCP-SCRUBBED", &["verify", "--all", "--wait", "--json"]);
    let id = &audit["requests"][0]["id"];
    let mut wire = Wire::start(project.command(), SECRET, false).await;
    let args = json!({"id":id});
    let logs = wire.tool("request_logs", args).await;
    for payload in [
        &logs["result"]["content"],
        &logs["result"]["structuredContent"],
    ] {
        let text = payload.to_string();
        assert!(
            text.contains("before") && text.contains("after"),
            "MCP-SCRUBBED: preserve useful log text in each result representation"
        );
    }

    // This error originates inside Verify and includes a project-authored name,
    // rather than depending on the server refusing any particular client input.
    project.declare(&artifact(
        "app",
        &format!("eval review : {SECRET} = {{ title = \"Broken profile\" }}"),
    ));
    let broken = wire.tool("config_check", json!({})).await;
    assert_eq!(
        broken["result"]["isError"], true,
        "MCP-SCRUBBED: the tool reports a bad declaration without exposing its secret"
    );
    assert!(
        broken["result"]["structuredContent"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "MCP-SCRUBBED: the scrubbed operational diagnostic stays readable"
    );

    // rmcp rejects unsupported protocol metadata before invoking the tool. It normally
    // echoes the rejected value in error data, so this exercises the error path too.
    let bad = wire
        .request(
            "tools/call",
            json!({
                "name":"doctor", "arguments": {},
                "_meta": {"io.modelcontextprotocol/protocolVersion": SECRET}
            }),
        )
        .await;
    assert!(
        bad["error"].is_object(),
        "MCP-STANDARD: unsupported protocol metadata is a JSON-RPC error"
    );
    wire.close().await;

    project.declare(&artifact("app", &format!(
        "eval sign-{SECRET} : human = {{ title = \"Human review\"\n instruction = \"Review the input.\" }}"
    )));
    project.json(
        "MCP-SIGNOFFS",
        &["limits", "--signoff-idle-grace", "0", "--json"],
    );
    let mut wire = Wire::start(project.command(), SECRET, true).await;
    let seed = wire.tool("verify", json!({"scope":{"kind":"all"}})).await;
    let run = seed["result"]["_meta"]["dev.artifactize/run"]
        .as_str()
        .unwrap();
    let task = seed["result"]["taskId"].as_str().unwrap();
    let audit = project.run(&["run", "show", run, "--wait"]);
    assert_eq!(
        audit.status.code(),
        Some(5),
        "MCP-SIGNOFFS: Task's Run settled YELLOW"
    );
    let audit = crate::support::json_output(&audit);
    let original = &audit["requests"][0];
    assert!(
        original["evalId"] == format!("app/sign-{SECRET}"),
        "MCP-SCRUBBED: the unfiltered Run contains the managed credential in its eval ID"
    );
    let request = &original["id"];
    // Wire checks every full envelope, including text and structured mirrors. Verify
    // each inspection still returns the requested record rather than an empty result.
    let shown = wire.tool("run_show", json!({"run":run})).await;
    let shown = single_page("MCP-SCRUBBED", &shown);
    assert_eq!(
        shown["id"], run,
        "MCP-SCRUBBED: run_show still returns the requested Run"
    );
    assert_eq!(
        shown["status"], "YELLOW",
        "MCP-SCRUBBED / MCP-SIGNOFFS: run_show still reports the Run's outcome"
    );
    let listed = wire.tool("request_list", json!({"run":run})).await;
    let detail = wire.tool("request_show", json!({"id":request})).await;
    for view in [
        &shown["requests"][0],
        &single_page("MCP-SCRUBBED", &listed)[0],
        &single_page("MCP-SCRUBBED", &detail),
    ] {
        assert!(
            view["id"] == *request
                && view["evalId"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("app/sign-")),
            "MCP-SCRUBBED: inspection preserves the request and the non-secret part of its eval ID"
        );
    }

    // SEP-2663 carries the completed tool result inline in tasks/get.
    let done = until(async || {
        let detail = wire.request("tasks/get", json!({"taskId":task})).await;
        match detail["result"]["status"].as_str() {
            Some("working") => None,
            Some("completed") => Some(detail),
            other => panic!("MCP-TASK-OUTCOME: expected completion, got {other:?}: {detail}"),
        }
    })
    .await;
    let result = &done["result"]["result"];
    assert_eq!(
        result["structuredContent"]["run"], run,
        "MCP-TASK-OUTCOME: result retains the Run reference"
    );
    assert_eq!(
        result["structuredContent"]["outcome"], "YELLOW",
        "MCP-TASK-OUTCOME: result retains the Run outcome"
    );
    let signoff = &result["structuredContent"]["waiting_signoffs"][0];
    assert!(
        signoff["request"] == *request
            && signoff["eval"]
                .as_str()
                .is_some_and(|id| id.starts_with("app/sign-")),
        "MCP-SCRUBBED / MCP-SIGNOFFS: Task result preserves the waiting request and the non-secret part of its eval ID"
    );
    wire.close().await;
}

/// Save `secret` as a managed key: the key of a custom provider, read from stdin.
async fn login(project: &Project, secret: &str) {
    let mut login = tokio::process::Command::from(project.command())
        .args([
            "provider",
            "add",
            "managed-secret",
            "--api",
            "openai-chat",
            "--url",
            "https://managed-secret.invalid/v1",
            "--key",
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let status = tokio::time::timeout(WATCHDOG, async {
        let mut input = login.stdin.take().unwrap();
        input
            .write_all(format!("{secret}\n").as_bytes())
            .await
            .unwrap();
        drop(input);
        login.wait().await.unwrap()
    })
    .await
    .unwrap();
    assert!(
        status.success(),
        "save a synthetic managed key through the public provider command"
    );
}

#[tokio::test]
async fn a_managed_secret_cannot_be_reconstructed_across_log_pages() {
    let project = Project::new();
    // Deliberately vary line lengths so we can place the credential at the live
    // cursor boundary without knowing the server's page size or JSON overhead.
    let text = (1..=70)
        .map(|i| {
            let body: String = (0..(46 + i % 9))
                .flat_map(|j| [b'a' + i / 26, b'a' + i % 26, b'a' + j / 26, b'a' + j % 26])
                .map(char::from)
                .collect();
            format!("row {i:03} {body}")
        })
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(project.repo.join("log-text"), &text).unwrap();
    project.declare(&artifact("app", &runtime("check", "announce")));
    let audit = project.json("MCP-SCRUBBED", &["verify", "--all", "--wait", "--json"]);
    let id = &audit["requests"][0]["id"];
    let plain = Host::start(project.command(), false, None).await;
    let mut crossing = None;
    for start in 1..=12 {
        let args = json!({"id":id,"stream":"stdout","start":start,"end":70});
        let first = plain
            .tool("MCP-SCRUBBED", "request_logs", args.clone())
            .await;
        let mut next = args.clone();
        next["cursor"] = first["next_cursor"].clone();
        assert!(
            next["cursor"].is_string(),
            "MCP-SCRUBBED: positive control needs multiple log pages"
        );
        let second = plain.tool("MCP-SCRUBBED", "request_logs", next).await;
        let before = first["entries"][0]["text"].as_str().unwrap();
        let after = second["entries"][0]["text"].as_str().unwrap();
        let Some((left, right)) = before.get(before.len() - 18..).zip(after.get(..18)) else {
            continue;
        };
        let candidate = format!("{left}{right}");
        if candidate.bytes().all(|byte| byte.is_ascii_lowercase()) {
            assert_eq!(
                text.matches(&candidate).count(),
                1,
                "MCP-SCRUBBED: the authored credential has exactly one occurrence, straddling the cursor"
            );
            crossing = Some((candidate, args));
            break;
        }
    }
    let (secret, mut args) =
        crossing.expect("find a log credential crossing the actual page boundary");
    plain.close().await;
    login(&project, &secret).await;

    let mut wire = Wire::start(project.command(), &secret, false).await;
    let mut combined = String::new();
    loop {
        let reply = wire.tool("request_logs", args.clone()).await;
        let page = &reply["result"]["structuredContent"];
        combined.push_str(page["entries"][0]["text"].as_str().unwrap());
        if page["next_cursor"].is_null() {
            break;
        }
        args["cursor"] = page["next_cursor"].clone();
    }
    assert!(
        !combined.contains(&secret),
        "MCP-SCRUBBED: joined pages must not recover the managed secret"
    );
    let log: Value = serde_json::from_str(&combined).unwrap();
    assert!(
        log["streams"][0]["lines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| line["text"].as_str().unwrap().starts_with("row 020 ")),
        "MCP-SCRUBBED: the safe surrounding log remains readable"
    );
    wire.close().await;
}

#[tokio::test]
async fn released_logs_are_paged_and_project_bound_and_match_cli() {
    let project = Project::new();
    let other = project.sibling("other");
    // All 200 authored lines fit the released log-query cap, but their JSON must
    // span MCP pages. The independent expectation includes the last line and UTF-8.
    let expected: Vec<_> = (1..=200).map(|line| format!("{line:03}한글")).collect();
    fs::write(project.repo.join("log-text"), expected.join("\n")).unwrap();
    project.declare(&artifact("app", &runtime("check", "announce")));
    let run = project.json("CLI-JSON", &["verify", "--all", "--wait", "--json"]);
    let id = run["requests"][0]["id"].as_str().unwrap();
    let host = Host::start(project.command(), false, None).await;
    let args = json!({"id":id,"stream":"stdout","start":1,"end":200});
    let first = host
        .tool("MCP-VERIFY-TOOLS", "request_logs", args.clone())
        .await;
    assert!(
        first["next_cursor"].is_string(),
        "CLI-JSON / MCP-VERIFY-TOOLS: large exact log output is paged"
    );
    let mut foreign_query = args.clone();
    foreign_query["cursor"] = first["next_cursor"].clone();
    foreign_query["end"] = json!(199);
    assert_eq!(
        host.result("request_logs", foreign_query).await.is_error,
        Some(true),
        "MCP-VERIFY-TOOLS: continuation cursor is bound to the original inspection"
    );
    let cli = project.json(
        "CLI-JSON",
        &[
            "request", "logs", id, "--stream", "stdout", "--start", "1", "--end", "200", "--json",
        ],
    );
    let mcp = host.read("MCP-VERIFY-TOOLS", "request_logs", args).await;
    assert_eq!(
        mcp, cli,
        "CLI-JSON / MCP-VERIFY-TOOLS / LIB-ONE-RESULT: concatenate pages without losing UTF-8 or CLI log data"
    );
    let expected: Vec<_> = expected
        .iter()
        .enumerate()
        .map(|(index, text)| {
            json!({
                "number": index + 1, "text": text, "clipped": false,
            })
        })
        .collect();
    assert_eq!(
        mcp["streams"][0]["lines"],
        json!(expected),
        "CLI-JSON / MCP-VERIFY-TOOLS: pagination preserves every authored line and its UTF-8"
    );
    assert!(mcp["streams"][0]["next_start"].is_null());
    let library = artifactize_core::inspect::logs(
        &project.state,
        &id.parse().unwrap(),
        artifactize_core::inspect::LogOptions {
            stream: artifactize_core::inspect::Stream::Stdout,
            start: Some(1),
            end: Some(200),
            ..Default::default()
        }
        .try_into()
        .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        mcp,
        serde_json::to_value(library).unwrap(),
        "LIB-ONE-RESULT: exact log query agrees through all three surfaces"
    );
    let default = host
        .read("MCP-VERIFY-TOOLS", "request_logs", json!({"id":id}))
        .await;
    assert_eq!(
        default,
        project.json("CLI-RELEASED", &["request", "logs", id, "--json"])
    );
    assert_eq!(
        default["streams"][0]["lines"],
        json!(expected[150..]),
        "CLI-RELEASED: without range/stream flags a log contains the last 50 lines of each stream"
    );
    assert_eq!(default["streams"][1]["stream"], "stderr");
    assert_eq!(
        host.result("request_logs", json!({"id":id,"project":other}))
            .await
            .is_error,
        Some(true),
        "MCP-PROJECT: another project cannot inspect a request by knowing its ID"
    );
    host.close().await;
}

#[tokio::test]
async fn released_plugin_mutations_share_the_cli_mcp_and_library_project() {
    use artifactize_core::config::plugins;

    // MCP-VERIFY-TOOLS: "Every other tool stays as released" includes plugin mutations.
    let project = Project::new();
    let package = project.sibling("package");
    fs::write(
        package.join("plugin.toml"),
        "namespace = \"fixture\"\ntitle = \"Contract plugin\"\n",
    )
    .unwrap();
    fs::write(
        package.join("fixture.artf"),
        r#"tool fixture = {
 agent inspect = builtin(op = "read", description = "Read fixture content")
}
"#,
    )
    .unwrap();
    let host = Host::start(project.command(), false, None).await;
    let mut added = host
        .tool("MCP-VERIFY-TOOLS", "plugin_add", json!({"path":package}))
        .await;
    assert_eq!(
        added["namespace"], "fixture",
        "MCP-VERIFY-TOOLS: released plugin installation is still supported"
    );
    let first = host
        .read("MCP-VERIFY-TOOLS", "plugin_list", json!({}))
        .await;
    assert_eq!(
        first,
        project.json("CLI-JSON", &["plugin", "list", "--json"]),
        "MCP-VERIFY-TOOLS / CLI-JSON: plugin state is shared with the CLI"
    );
    assert!(
        first
            .as_array()
            .unwrap()
            .iter()
            .any(|plugin| plugin["namespace"] == "fixture"),
        "MCP-VERIFY-TOOLS: installed project plugin is discoverable"
    );
    assert_eq!(
        serde_json::to_value(plugins::list(&project.repo).unwrap()).unwrap(),
        first,
        "LIB-ONE-RESULT: CLI, MCP and library list the same installed plugins"
    );
    let removed = host
        .tool(
            "MCP-VERIFY-TOOLS",
            "plugin_remove",
            json!({"namespace":"fixture"}),
        )
        .await;
    assert_eq!(
        removed,
        json!({"namespace":"fixture","action":"removed"}),
        "MCP-VERIFY-TOOLS: released plugin removal result"
    );
    assert!(
        !host
            .read("MCP-VERIFY-TOOLS", "plugin_list", json!({}))
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|plugin| plugin["namespace"] == "fixture"),
        "MCP-VERIFY-TOOLS: removed plugin is no longer installed"
    );
    let installed = project.json(
        "CLI-JSON",
        &["plugin", "add", package.to_str().unwrap(), "--json"],
    );
    assert_eq!(
        installed,
        json!({"namespace":"fixture","title":"Contract plugin","builtin":false,"viewer":false}),
        "CLI-JSON: plugin add prints the released plugin information"
    );
    assert_eq!(
        project.json("CLI-JSON", &["plugin", "remove", "fixture", "--json"]),
        json!("fixture"),
        "CLI-JSON: plugin remove prints the released namespace result"
    );
    let direct = plugins::add(&project.repo, &package)
        .expect("LIB-ONE-RESULT: library can reinstall the same package after CLI removal");
    // MCP adds a transport action to the same plugin information CLI and library expose.
    added.as_object_mut().unwrap().remove("action");
    assert_eq!(
        serde_json::to_value(&direct).unwrap(),
        installed,
        "LIB-ONE-RESULT: library and CLI install the same plugin"
    );
    assert_eq!(
        added, installed,
        "LIB-ONE-RESULT: MCP reports the same installed plugin as CLI and library"
    );
    plugins::remove(&project.repo, &direct.name).unwrap();
    let remaining = host.read("LIB-ONE-RESULT", "plugin_list", json!({})).await;
    assert!(
        !remaining
            .as_array()
            .unwrap()
            .iter()
            .any(|plugin| plugin["namespace"] == "fixture"),
        "LIB-ONE-RESULT: library removal also takes effect on the other surfaces"
    );
    host.close().await;
}

#[tokio::test]
async fn a_live_human_review_never_becomes_mcp_input_required() {
    for tasks in [false, true] {
        let project = Project::new();
        project.declare(&artifact("app", "eval sign : human = { title = \"Human Review only\"\n instruction = \"Inspect the evidence.\" }"));
        project.json(
            "MCP-SIGNOFFS",
            &["limits", "--signoff-idle-grace", "600", "--json"],
        );
        let mut capabilities = json!({"elicitation":{"form":{}}});
        if tasks {
            capabilities["extensions"] = json!({TASKS_EXTENSION_ID:{}});
        }
        let host = Host::with_capabilities(project.command(), capabilities, None).await;
        // Both cases submit a fresh Run. A bug that prompts only on initial
        // admission, only on ordinary requests, or only with Tasks is observable.
        let (id, run) = if tasks {
            let (handle, run) = task(&host, verify_args()).await;
            (Some(handle.task.task_id), run)
        } else {
            let submitted = host
                .tool("MCP-TASK / MCP-SIGNOFFS", "verify", verify_args())
                .await;
            (None, submitted["run"].as_str().unwrap().to_owned())
        };
        let waiting = until(|| async {
            let run = host
                .read("MCP-SIGNOFFS", "run_show", json!({"run":run}))
                .await;
            (run["status"] == "WAITING_HUMAN").then_some(run)
        })
        .await;
        if let Some(id) = &id {
            assert_eq!(
                task_details(&host, id).await.status(),
                TaskStatus::Working,
                "MCP-SIGNOFFS: a live Human review does not become input_required"
            );
        }
        assert!(
            !host.asked_for_input(),
            "MCP-SIGNOFFS: no elicitation while the Human review is outstanding (Tasks={tasks})"
        );
        let request = waiting["requests"][0]["id"].as_str().unwrap();
        project.json(
            "MCP-SIGNOFFS",
            &[
                "request",
                "claim",
                request,
                "--reviewer",
                "contract-person",
                "--json",
            ],
        );
        project.json(
            "MCP-SIGNOFFS",
            &[
                "request",
                "submit",
                request,
                "--reviewer",
                "contract-person",
                "--verdict",
                "GREEN",
                "--json",
            ],
        );
        assert_eq!(
            settled(&host, &run).await["status"],
            "GREEN",
            "MCP-SIGNOFFS: approval came through the separate Review seam"
        );
        if let Some(id) = &id {
            let detail = completed_task(&host, id).await;
            let TaskPayload::Completed { result } = detail.payload else {
                panic!(
                    "MCP-SIGNOFFS: a Human answer through Review completes the Task: {detail:?}"
                );
            };
            assert_eq!(result["structuredContent"]["outcome"], "GREEN");
        }
        assert!(
            !host.asked_for_input(),
            "MCP-SIGNOFFS: the server never prompts a capable host (Tasks={tasks})"
        );
        host.close().await;
    }
}

#[tokio::test]
async fn an_inline_action_wait_returns_a_failure_before_other_machine_work_finishes() {
    let project = Project::new();
    let failing = artifact("bad", &runtime("check", "gate-first-red"));
    let running = artifact("slow", &runtime("check", "gate"));
    let downstream = artifact(
        "downstream",
        &runtime("check", "pass").replace("title = \"check\"", "title = \"check\"\n deps = [bad]"),
    );
    project.declare(&format!("{failing}{running}{downstream}"));
    let host = Host::start(project.command(), false, None).await;
    let submitted = host.tool("MCP-VERIFY-TOOLS", "verify", verify_args()).await;
    let run = submitted["run"].as_str().unwrap();
    project.ready().await;
    until(|| async { project.repo.join("ready-first").is_file().then_some(()) }).await;
    let before = host
        .read(
            "LIB-RUN-SUMMARY",
            "run_show",
            json!({"run":run,"summary":true}),
        )
        .await;
    assert_eq!(before["counts"]["RUNNING"], 2);
    assert!(before["action"].is_null());
    assert!(before.get("requests").is_none());
    let conflict = host
        .result(
            "run_show",
            json!({"run":run,"wait_for_action":true,"seconds":0}),
        )
        .await;
    assert_eq!(
        conflict.is_error,
        Some(true),
        "MCP-WAIT-FOR-ACTION: two wait modes are refused"
    );
    let release_failure =
        async { fs::write(project.repo.join("release-first"), "release").unwrap() };
    let (action, ()) = tokio::join!(
        host.read(
            "MCP-WAIT-FOR-ACTION",
            "run_show",
            json!({"run":run,"wait_for_action":true})
        ),
        release_failure,
    );
    assert_eq!(action["action"], "request_failed");
    assert_eq!(action["state"], "running");
    assert_eq!(action["counts"]["RUNNING"], 1);
    let failed = &action["requests_needing_action"][0];
    assert_eq!(failed["status"], "RED");
    let detail = host
        .read(
            "LIB-RUN-SUMMARY",
            "request_show",
            json!({"id":failed["request"]}),
        )
        .await;
    assert_eq!(detail["evalId"], "bad/check");
    project.release();
    let saved = settled(&host, run).await;
    let final_summary = host
        .read(
            "LIB-RUN-SUMMARY",
            "run_show",
            json!({"run":run,"summary":true}),
        )
        .await;
    assert_eq!(final_summary["state"], "red");
    assert_eq!(final_summary["action"], "settled");
    assert_eq!(
        final_summary["counts"]["BLOCKED"], 1,
        "MCP-WAIT-FOR-ACTION: the downstream request is blocked in the settled summary; summary: {final_summary}; Run: {saved}"
    );
    let blocked = final_summary["requests_needing_action"]
        .as_array()
        .unwrap()
        .iter()
        .find(|request| request["status"] == "BLOCKED")
        .unwrap();
    assert_eq!(blocked["eval"], "downstream/check");
    assert_eq!(blocked["blocked_by"], json!(["bad/check"]));
    assert!(
        final_summary["unmet_obligations"]
            .as_array()
            .unwrap()
            .contains(&json!("downstream"))
    );
    let direct = artifactize_core::runs::summary(&project.context(), &run.parse().unwrap())
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(
            artifactize_core::runs::links::summary(&project.context(), direct).await
        )
        .unwrap(),
        final_summary,
        "LIB-ONE-RESULT: both surfaces use the same summary"
    );
    host.close().await;
}

#[tokio::test]
async fn action_tasks_notify_when_only_signoffs_remain_and_cancel_only_observation() {
    let project = Project::new();
    let running = artifact("slow", &runtime("check", "gate"));
    let human = artifact(
        "review",
        r#"eval sign : human = { title = "Sign off"
 instruction = "Inspect the fixture." }"#,
    );
    project.declare(&format!("{running}{human}"));
    project.json(
        "MCP-SIGNOFFS",
        &["limits", "--signoff-idle-grace", "600", "--json"],
    );
    let mut host = Host::start(project.command(), true, None).await;
    let (verify, run) = task(&host, verify_args()).await;
    project.ready().await;

    let start_observer = async |host: &Host| {
        let CallToolResponse::Task(wait) = host
            .call("run_show", json!({"run":run,"wait_for_action":true}))
            .await
        else {
            panic!("MCP-WAIT-FOR-ACTION: a Tasks host receives an observation handle");
        };
        let meta = wait.meta.unwrap().0;
        assert_eq!(meta["dev.artifactize/run"], run);
        assert_eq!(
            meta["verify_url"],
            verify.meta.as_ref().unwrap().0["verify_url"]
        );
        wait.task.task_id
    };
    let cancelled = start_observer(&host).await;
    assert_eq!(
        task_details(&host, &cancelled).await.status(),
        TaskStatus::Working
    );
    host.peer
        .cancel_task(CancelTaskParams::new(&cancelled))
        .await
        .unwrap();
    assert_eq!(
        task_details(&host, &cancelled).await.status(),
        TaskStatus::Cancelled
    );
    let wait = start_observer(&host).await;
    assert_eq!(
        task_details(&host, &wait).await.status(),
        TaskStatus::Working
    );
    project.release();
    let update = host.task_update(&wait).await;
    let TaskPayload::Completed { result } = update.payload else {
        panic!("MCP-WAIT-FOR-ACTION: an action summary is a successful Task result");
    };
    let page = &result["structuredContent"];
    host.conforms("run_show", page);
    assert!(page["next_cursor"].is_null());
    let summary: Value =
        serde_json::from_str(page["entries"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(summary["state"], "waiting_human");
    assert_eq!(summary["action"], "no_machine_work");
    assert_eq!(summary["counts"], json!({"GREEN":1,"DEFERRED":1}));
    assert_eq!(summary["waiting_signoffs"][0]["eval"], "review/sign");
    assert_eq!(summary["waiting_signoffs"][0]["status"], "DEFERRED");
    let request = summary["waiting_signoffs"][0]["request"].as_str().unwrap();
    assert!(
        page["review_urls"][request]
            .as_str()
            .unwrap()
            .ends_with(&format!("/?request={request}"))
    );
    assert_eq!(page["review_urls"], summary["review_urls"]);
    assert_eq!(page["verify_url"], summary["verify_url"]);
    assert_eq!(
        task_details(&host, &wait).await.status(),
        TaskStatus::Completed
    );
    assert_eq!(
        task_details(&host, &verify.task.task_id).await.status(),
        TaskStatus::Working,
        "MCP-TASK-OUTCOME: the action observer completed, not the Run"
    );
    host.tool("MCP-RUN-OWNED", "run_cancel", json!({"run":run}))
        .await;
    settled(&host, &run).await;
    host.close().await;
}

#[tokio::test]
async fn a_superseded_signoff_is_counted_but_does_not_trigger_an_action() {
    let project = Project::new();
    let running = artifact("slow", &runtime("check", "gate")).replace("content.txt", "slow.txt");
    fs::write(project.repo.join("slow.txt"), "Unchanged runtime input").unwrap();
    let human = artifact(
        "review",
        r#"eval sign : human = { title = "Sign off"
 instruction = "Inspect the fixture." }"#,
    );
    project.declare(&format!("{running}{human}"));
    let host = Host::start(project.command(), false, None).await;
    let original = host.tool("MCP-VERIFY-TOOLS", "verify", verify_args()).await;
    let run = &original["run"];
    project.ready().await;
    until(|| async {
        let summary = host
            .read(
                "LIB-RUN-SUMMARY",
                "run_show",
                json!({"run":run,"summary":true}),
            )
            .await;
        (summary["waiting_signoffs"][0]["status"] == "DEFERRED").then_some(())
    })
    .await;
    fs::write(
        project.repo.join("content.txt"),
        "A new revision for Review",
    )
    .unwrap();
    let replaced = host
        .tool(
            "MCP-VERIFY-TOOLS",
            "verify",
            json!({"scope":{"kind":"artifact","artifactId":"review"}}),
        )
        .await;
    let replacement = &replaced["run"];
    let summary = until(|| async {
        let summary = host
            .read(
                "LIB-RUN-SUMMARY",
                "run_show",
                json!({"run":run,"summary":true}),
            )
            .await;
        (summary["counts"]["ERROR"] == 1).then_some(summary)
    })
    .await;
    assert_eq!(summary["counts"]["RUNNING"], 1);
    assert_eq!(summary["requests_needing_action"], json!([]));
    assert_eq!(summary["waiting_signoffs"], json!([]));
    assert!(summary["action"].is_null());
    project.release();
    host.tool("MCP-RUN-OWNED", "run_cancel", json!({"run":replacement}))
        .await;
    settled(&host, run.as_str().unwrap()).await;
    settled(&host, replacement.as_str().unwrap()).await;
    host.close().await;
}

/// One `resources/read` round-trip: the single contents entry, or the JSON-RPC error.
async fn read_resource(host: &Host, uri: &str) -> Result<ResourceContents, rmcp::ErrorData> {
    let response = tokio::time::timeout(
        WATCHDOG,
        host.peer
            .read_resource_once(ReadResourceRequestParams::new(uri)),
    )
    .await
    .unwrap();
    match response {
        Ok(ReadResourceResponse::Complete(mut result)) => {
            assert_eq!(result.contents.len(), 1, "MCP-RUN-RESOURCE: one document");
            Ok(result.contents.remove(0))
        }
        Ok(other) => panic!("MCP-SIGNOFFS: a resource read never asks for input: {other:?}"),
        Err(rmcp::ServiceError::McpError(error)) => Err(error),
        Err(other) => panic!("MCP-STANDARD: resources/read round-trip: {other:?}"),
    }
}

/// The JSON text a Run link reads as.
async fn run_resource(host: &Host, uri: &str) -> Value {
    let ResourceContents::TextResourceContents {
        uri: named,
        mime_type,
        text,
        ..
    } = read_resource(host, uri)
        .await
        .expect("MCP-RUN-RESOURCE: a Run link reads")
    else {
        panic!("MCP-RUN-RESOURCE: the Run reads as text");
    };
    assert_eq!(named, uri, "MCP-RUN-RESOURCE: the contents name the link");
    assert_eq!(mime_type.as_deref(), Some("application/json"));
    serde_json::from_str(&text).expect("MCP-RUN-RESOURCE: the Run reads as JSON")
}

#[tokio::test]
async fn a_run_link_verify_returns_reads_as_the_run_on_both_protocol_eras() {
    let project = Project::new();
    declare_outcomes(&project);
    // Declaring roots makes the fixture host negotiate the initialize-era protocol;
    // `--repo` still names the project, so both hosts serve the same one.
    let modern = Host::start(project.command(), false, None).await;
    let legacy = Host::start(project.command(), false, Some(&[&project.repo])).await;
    for host in [&modern, &legacy] {
        assert!(
            host.peer
                .peer_info()
                .expect("MCP-STANDARD: peer advertises capabilities")
                .capabilities
                .resources
                .is_some(),
            "MCP-RUN-RESOURCE: the server declares resources"
        );
        let result = host
            .result(
                "verify",
                json!({"scope":{"kind":"artifact","artifactId":"green"}}),
            )
            .await;
        let run = result.structured_content.as_ref().unwrap()["run"]
            .as_str()
            .unwrap()
            .to_owned();
        let link = result
            .content
            .iter()
            .find_map(|block| block.as_resource_link())
            .expect("MCP-RUN-RESOURCE: a verify result carries a Run link");
        assert_eq!(link.uri, format!("artifactize:run/{run}"));
        let audit = settled(host, &run).await;
        let submission = result.structured_content.as_ref().unwrap();
        assert_eq!(submission["verify_url"], audit["verify_url"]);
        assert_eq!(submission["review_urls"], json!({}));
        assert_eq!(
            run_resource(host, &link.uri).await,
            audit,
            "MCP-RUN-RESOURCE: the link reads the same JSON as run_show"
        );
        for (tool, args) in [
            ("run_show", json!({"run": run, "summary": true})),
            ("run_cancel", json!({"run": run})),
        ] {
            let result = host.result(tool, args).await;
            assert_ne!(result.is_error, Some(true), "{tool}: {result:?}");
            let response = result.structured_content.as_ref().unwrap();
            assert_eq!(response["verify_url"], audit["verify_url"]);
            assert_eq!(response["review_urls"], json!({}));
            let links: Vec<_> = result
                .content
                .iter()
                .filter_map(|block| block.as_resource_link())
                .map(|link| link.uri.as_str())
                .collect();
            assert_eq!(
                links,
                [link.uri.as_str()],
                "MCP-RUN-RESOURCE: a {tool} result carries its Run link"
            );
        }
        let missing = host
            .result("run_show", json!({"run": "run-never-saved"}))
            .await;
        assert_eq!(missing.is_error, Some(true));
        assert!(
            missing
                .content
                .iter()
                .all(|block| block.as_resource_link().is_none()),
            "MCP-RUN-RESOURCE: a failed call links to no Run"
        );
    }
    let run = modern
        .tool(
            "MCP-VERIFY-TOOLS",
            "verify",
            json!({"scope":{"kind":"artifact","artifactId":"red"}}),
        )
        .await["run"]
        .as_str()
        .unwrap()
        .to_owned();
    modern.close().await;
    let other = Host::start(project.command(), false, None).await;
    let audit = settled(&other, &run).await;
    assert_eq!(
        run_resource(&other, &format!("artifactize:run/{run}")).await,
        audit,
        "MCP-RUN-RESOURCE: another host of the project reads the link"
    );
    for uri in [
        "artifactize:run/run-never-saved",
        "artifactize:request/request-never-saved",
        "file:///content.txt",
    ] {
        let error = read_resource(&other, uri)
            .await
            .expect_err("MCP-RUN-RESOURCE: only a saved Run link reads");
        assert_eq!(
            error.code,
            rmcp::model::ErrorCode::INVALID_PARAMS,
            "MCP-RUN-RESOURCE: {uri} is an invalid-params error"
        );
    }
    other.close().await;
    legacy.close().await;
}

#[tokio::test]
async fn paged_run_summaries_link_every_waiting_request() {
    let project = Project::new();
    // Enough waiting requests to exceed a single summary page and the Task preview.
    const REVIEWS: usize = 60;
    project.declare(
        &(0..REVIEWS)
            .map(|index| {
                artifact(
                    &format!("part{index}"),
                    r#"eval sign : human = { title = "Sign off"
 instruction = "Read the input." }"#,
                )
            })
            .collect::<String>(),
    );
    project.json(
        "MCP-WEB-LINKS",
        &["limits", "--signoff-idle-grace", "0", "--json"],
    );
    let host = Host::start(project.command(), false, None).await;
    let submit = host.tool("MCP-WEB-LINKS", "verify", verify_args()).await;
    let id = submit["run"].as_str().unwrap();
    let audit = crate::support::json_output(&project.run(&["run", "show", id, "--wait"]));
    assert_eq!(audit["status"], "YELLOW");
    let mut args = json!({"run":id,"summary":true});
    let mut text = String::new();
    loop {
        let page = host.tool("MCP-WEB-LINKS", "run_show", args.clone()).await;
        assert_eq!(page["verify_url"], audit["verify_url"]);
        assert!(!page["review_urls"].as_object().unwrap().is_empty());
        text.push_str(page["entries"][0]["text"].as_str().unwrap());
        if page["next_cursor"].is_null() {
            break;
        }
        assert_ne!(args["cursor"], page["next_cursor"]);
        args["cursor"] = page["next_cursor"].clone();
    }
    assert!(
        args["cursor"].is_string(),
        "MCP-WEB-LINKS: exercised a continuation"
    );
    let summary: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(summary["review_urls"], audit["review_urls"]);
    let history = host.read("MCP-WEB-LINKS", "run_list", json!({})).await;
    assert_eq!(history[0]["review_urls"], audit["review_urls"]);
    assert_eq!(history[0]["verify_url"], audit["verify_url"]);
    let requests = summary["waiting_signoffs"].as_array().unwrap();
    assert_eq!(requests.len(), REVIEWS);
    for entry in requests {
        let request = entry["request"].as_str().unwrap();
        assert!(
            summary["review_urls"][request]
                .as_str()
                .unwrap()
                .ends_with(&format!("/?request={request}"))
        );
    }
    // A browser server can idle out after YELLOW. Reading the saved Run must return
    // a live link again, whether or not the OS happens to assign the same port.
    artifactize_core::web::shutdown(&project.state, project.executable())
        .await
        .unwrap();
    let reopened = host
        .tool(
            "MCP-WEB-LINKS",
            "run_show",
            json!({"run":id, "summary":true}),
        )
        .await;
    let url = reopened["review_urls"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .as_str()
        .unwrap();
    assert!(
        reqwest::Client::builder()
            .no_proxy()
            .timeout(WATCHDOG)
            .build()
            .unwrap()
            .get(url)
            .send()
            .await
            .unwrap()
            .status()
            .is_success(),
        "MCP-WEB-LINKS: the fresh Review link opens after YELLOW"
    );
    host.close().await;
    artifactize_core::web::shutdown(&project.state, project.executable())
        .await
        .unwrap();
}

#[tokio::test]
async fn every_tool_declares_a_title_and_the_schema_of_its_results() {
    let project = Project::new();
    // Enough Artifacts that the graph spans more than one inspection page.
    project.declare(
        &(0..80)
            .map(|index| artifact(&format!("part{index}"), &runtime("check", "pass")))
            .collect::<String>(),
    );
    let host = Host::start(project.command(), false, None).await;
    for tool in host.peer.list_all_tools().await.unwrap() {
        assert!(
            tool.title.as_deref().is_some_and(|title| !title.is_empty()),
            "MCP-OUTPUT-SCHEMA: {} declares a title",
            tool.name
        );
        assert!(
            tool.output_schema.is_some(),
            "MCP-OUTPUT-SCHEMA: {} declares an outputSchema",
            tool.name
        );
    }
    // Host::tool checks every successful structured result against its tool's schema.
    let run = host
        .tool(
            "MCP-OUTPUT-SCHEMA",
            "verify",
            json!({"scope":{"kind":"artifact","artifactId":"part0"}}),
        )
        .await["run"]
        .as_str()
        .unwrap()
        .to_owned();
    settled(&host, &run).await;
    host.read("MCP-OUTPUT-SCHEMA", "run_list", json!({})).await;
    host.tool("MCP-OUTPUT-SCHEMA", "run_cancel", json!({"run":run}))
        .await;
    let first = host
        .tool("MCP-OUTPUT-SCHEMA", "config_graph", json!({}))
        .await;
    assert!(
        first["next_cursor"].is_string(),
        "MCP-OUTPUT-SCHEMA: the fixture graph is a paged result: {first}"
    );
    host.read("MCP-OUTPUT-SCHEMA", "config_graph", json!({}))
        .await;
    let failed = host
        .result("run_show", json!({"run":"run-never-saved"}))
        .await;
    assert_eq!(failed.is_error, Some(true));
    let error = failed.structured_content.unwrap();
    assert!(
        error["code"].is_string() && error["message"].is_string(),
        "MCP-OUTPUT-SCHEMA: a result marked isError carries {{code, message}}: {error}"
    );
    host.close().await;
}

#[tokio::test]
async fn a_read_only_server_serves_only_tools_that_start_nothing_in_the_project() {
    let project = Project::new();
    project.gate();
    let package = project.sibling("package");
    fs::write(
        package.join("plugin.toml"),
        "namespace = \"fixture\"\ntitle = \"Contract plugin\"\n",
    )
    .unwrap();
    let plugins = project.json("CLI-JSON", &["plugin", "list", "--json"]);
    let host = Host::with_options(project.command(), &["--read-only"]).await;
    let listed = host.peer.list_all_tools().await.unwrap();
    let mut names: Vec<_> = listed.iter().map(|tool| tool.name.to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "cache_show",
            "config_check",
            "config_expand",
            "config_graph",
            "config_symbols",
            "config_tips",
            "doctor",
            "models",
            "plugin_list",
            "remote_status",
            "request_list",
            "request_logs",
            "request_show",
            "run_list",
            "run_show",
            "session_show",
            "tools_check",
        ],
        "MCP-READ-ONLY: verify, run_cancel, status and the plugin changes are not listed"
    );
    assert!(
        listed.iter().all(|tool| tool
            .annotations
            .as_ref()
            .and_then(|hints| hints.read_only_hint)
            == Some(true)),
        "MCP-READ-ONLY: every listed tool is marked read-only"
    );
    for (name, args) in [
        ("verify", json!({"scope":{"kind":"all"}})),
        ("run_cancel", json!({"run":"run-never-saved"})),
        ("status", json!({})),
        ("plugin_add", json!({"path":package})),
        ("plugin_remove", json!({"namespace":"fixture"})),
    ] {
        let result = host.result(name, args).await;
        assert_eq!(
            result.is_error,
            Some(true),
            "MCP-READ-ONLY: {name} is not accepted"
        );
    }
    for (name, args) in [
        ("config_graph", json!({})),
        ("request_logs", json!({"id":"request-never-saved"})),
        ("config_check", json!({})),
        ("config_expand", json!({})),
        ("config_symbols", json!({})),
        ("config_tips", json!({})),
        ("run_list", json!({})),
        ("run_show", json!({"run":"run-never-saved"})),
        ("request_list", json!({})),
        ("request_show", json!({"id":"request-never-saved"})),
        ("session_show", json!({"reference":"request-never-saved"})),
        ("tools_check", json!({})),
        ("doctor", json!({})),
        ("models", json!({"provider":"not-configured"})),
        ("remote_status", json!({})),
        ("cache_show", json!({"key":"never-saved"})),
        ("plugin_list", json!({})),
    ] {
        host.result(name, args).await;
    }
    assert_eq!(
        host.read("MCP-READ-ONLY", "run_list", json!({})).await,
        json!([]),
        "MCP-READ-ONLY: no call submitted a Run"
    );
    assert!(
        !project.repo.join("ready").exists(),
        "MCP-READ-ONLY: no call ran the command the project declares"
    );
    assert_eq!(
        project.json("CLI-JSON", &["plugin", "list", "--json"]),
        plugins,
        "MCP-READ-ONLY: no call added or removed a plugin"
    );
    // An open Run that exists is no more cancellable than one that never did.
    let ordinary = Host::start(project.command(), false, None).await;
    let submitted = ordinary
        .tool(
            "MCP-VERIFY-TOOLS",
            "verify",
            json!({"scope":{"kind":"all"}}),
        )
        .await;
    let run = submitted["run"].as_str().unwrap();
    project.ready().await;
    let refused = host.result("run_cancel", json!({"run":run})).await;
    assert_eq!(
        refused.is_error,
        Some(true),
        "MCP-READ-ONLY: run_cancel is not accepted for an open Run"
    );
    project.release();
    let audit = settled(&ordinary, run).await;
    assert_eq!(
        audit["status"], "GREEN",
        "MCP-READ-ONLY: the open Run went on to finish uncancelled"
    );
    ordinary.close().await;
    host.close().await;
}

#[tokio::test]
async fn a_confined_server_serves_only_projects_inside_its_repo() {
    let project = Project::new();
    project.declare(&artifact("app", &runtime("check", "pass")));
    let outside = project.sibling("outside");
    Project::declare_in(&outside, &artifact("app", &runtime("check", "pass")));
    let escape = project.repo.join("escape");
    platform::folder_link(&outside, &escape);
    let alias = project.repo.parent().unwrap().join("alias");
    platform::folder_link(&project.repo, &alias);
    let host = Host::with_options(project.command(), &["--confine"]).await;
    let repo = artifactize_core::platform::path_text(&project.repo);
    for refused in [&outside, &escape] {
        let result = host
            .result("config_check", json!({"project":refused}))
            .await;
        assert_eq!(
            result.is_error,
            Some(true),
            "MCP-CONFINE: {refused:?} is outside the --repo folder once links resolve"
        );
        let message = result.structured_content.unwrap()["message"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            message.contains(&repo),
            "MCP-CONFINE: the refusal names the allowed folder {repo}: {message}"
        );
    }
    for accepted in [&project.repo, &alias] {
        host.read("MCP-CONFINE", "config_check", json!({"project":accepted}))
            .await;
    }
    host.close().await;
    let unconfined = Host::start(project.command(), false, None).await;
    unconfined
        .read("MCP-CONFINE", "config_check", json!({"project":outside}))
        .await;
    unconfined.close().await;
    let output = checked_output(
        project
            .command_in(&project.repo, None)
            .args(["mcp", "--confine"])
            .stdin(Stdio::null()),
    );
    assert_ne!(
        output.status.code(),
        Some(0),
        "MCP-CONFINE: --confine without --repo is refused at start"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("--repo"),
        "MCP-CONFINE: the refusal says --confine needs --repo: {output:?}"
    );
}
