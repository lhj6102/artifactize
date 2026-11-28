use crate::support::{Host, Project, WATCHDOG, artifact, declare_outcomes, runtime, until};
use rmcp::model::{
    CallToolResponse, CancelTaskParams, CreateTaskResult, GetTaskParams, TaskPayload, TaskStatus,
};
use serde_json::{Value, json};
use std::{fs, io::Write, process::Stdio};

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
    assert_eq!(
        task.meta.as_ref().unwrap().0["links"][0]["uri"],
        run_uri(&run),
        "MCP-TASK: the Task seed carries the Run reference as a link a host relays"
    );
    (task, run)
}

fn run_uri(run: &str) -> String {
    format!("artifactize:run/{run}")
}

/// The `resource_link` content blocks of a tool result, by URI.
fn linked(content: &Value) -> Vec<String> {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "resource_link")
        .filter_map(|block| block["uri"].as_str().map(str::to_owned))
        .collect()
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

#[tokio::test]
async fn tool_catalog_is_the_standard_three_tool_contract_plus_released_inspections() {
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
        "MCP-STANDARD / MCP-VERIFY-TOOLS: tools/list advertises the exact public surface, no Human or retired Verify actions"
    );
    for old in [
        "verify_start",
        "verify_status",
        "verify_wait",
        "verify_watch",
        "verify_result",
        "verify_cancel",
    ] {
        assert_eq!(
            host.result(old, json!({})).await.is_error,
            Some(true),
            "MCP-VERIFY-TOOLS: {old} is not callable despite its absence from tools/list"
        );
    }
    host.close().await;
}

#[tokio::test]
async fn cancel_task_after_another_host_reads_run_then_reconnect_and_retry() {
    let project = Project::new();
    project.gate();
    let tasks = Host::start(project.command(), true, None).await;
    let plain = Host::start(project.command(), false, None).await;
    let (task, run) = task(&tasks, verify_args()).await;
    project.ready().await;
    assert_eq!(
        task_details(&tasks, &task.task.task_id).await.status(),
        TaskStatus::Working,
        "MCP-TASK: verify returns before gated work finishes"
    );
    let ordinary = plain.result("verify", verify_args()).await;
    assert_ne!(ordinary.is_error, Some(true), "MCP-RETRY: {ordinary:?}");
    assert_eq!(
        linked(&serde_json::to_value(&ordinary.content).unwrap()),
        [run_uri(&run)],
        "MCP-TASK: the ordinary result carries the Run reference as a link from the start"
    );
    let replay = ordinary
        .structured_content
        .expect("MCP-TASK: the ordinary result is structured");
    assert_eq!(
        replay["run"], run,
        "MCP-TASK / MCP-RETRY: non-Task response refers to the identical attempt"
    );
    assert_eq!(
        plain
            .read("MCP-RUN-OWNED", "run_show", json!({"run":run}))
            .await["status"],
        "RUNNING",
        "MCP-RUN-OWNED: a second host can observe the working Run"
    );
    assert!(
        plain
            .peer
            .get_task(GetTaskParams::new(task.task.task_id.clone()))
            .await
            .is_err(),
        "MCP-TASK: a nondeclaring client cannot use Tasks methods"
    );
    let second_tasks = Host::start(project.command(), true, None).await;
    assert!(
        second_tasks
            .peer
            .cancel_task(CancelTaskParams::new(task.task.task_id.clone()))
            .await
            .is_err(),
        "MCP-TASK-CANCEL: only the admitting local connection may cancel its Task"
    );
    second_tasks.close().await;

    tasks
        .peer
        .cancel_task(CancelTaskParams::new(task.task.task_id.clone()))
        .await
        .unwrap();
    assert_eq!(
        task_details(&tasks, &task.task.task_id).await.status(),
        TaskStatus::Cancelled,
        "MCP-TASK-CANCEL / MCP-TASK-OUTCOME: cancelling the Task ends the Task alone"
    );
    tasks.close().await;
    plain.close().await;

    let reconnected = Host::start(project.command(), false, None).await;
    let saved = reconnected
        .read("MCP-RUN-OWNED", "run_show", json!({"run":run}))
        .await;
    assert_eq!(
        saved["status"], "RUNNING",
        "MCP-RUN-OWNED / MCP-TASK-CANCEL: no hosts remained connected and the Run is still working"
    );
    let mut different = verify_args();
    different["comment"] = json!("a different attempt");
    assert_eq!(
        reconnected.result("verify", different).await.is_error,
        Some(true),
        "MCP-RETRY: conflicting argument lost neither the Run nor the key"
    );
    assert_eq!(
        reconnected.tool("MCP-RETRY", "verify", verify_args()).await["run"],
        run,
        "MCP-RETRY: reconnect replays durable key"
    );
    let still_held = reconnected
        .read(
            "MCP-VERIFY-TOOLS",
            "run_show",
            json!({"run":run,"seconds":1}),
        )
        .await;
    assert_eq!(
        still_held["status"], "RUNNING",
        "MCP-VERIFY-TOOLS: positive bounded read of unchanged Run returns while still held"
    );
    let observing = reconnected.read(
        "MCP-VERIFY-TOOLS",
        "run_show",
        json!({"run":run,"seconds":40}),
    );
    tokio::pin!(observing);
    tokio::select! {
        biased;
        actual = &mut observing => panic!("MCP-VERIFY-TOOLS: requested wait returned before the held work changed: {actual}"),
        active = reconnected.read("MCP-VERIFY-TOOLS", "run_show", json!({"run":run})) => {
            assert_eq!(active["status"], "RUNNING", "MCP-VERIFY-TOOLS: immediate reads remain usable during a bounded wait");
        }
    }
    project.release();
    let updated = observing.await;
    assert_eq!(
        updated["id"], run,
        "MCP-RUN-OWNED: bounded read returns the same Run"
    );
    assert_eq!(
        updated["requests"][0]["status"], "GREEN",
        "MCP-VERIFY-TOOLS: bounded read sees the controlled change, not its pre-wait snapshot"
    );
    let finished = settled(&reconnected, &run).await;
    assert_eq!(
        finished["status"], "GREEN",
        "MCP-RUN-OWNED / MCP-TASK-CANCEL: detached Run did all its work"
    );
}

#[tokio::test]
async fn every_run_outcome_completes_a_task_and_yellow_names_waiting_review() {
    let project = Project::new();
    declare_outcomes(&project);
    let host = Host::start(project.command(), true, None).await;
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
        assert_eq!(
            settled(&host, &run).await["status"],
            status,
            "MCP-TASK-OUTCOME / LIB-ONE-RESULT: independent Run inspection agrees with fixture"
        );
        let detail = task_details(&host, &task.task.task_id).await;
        let TaskPayload::Completed { result } = detail.payload else {
            panic!(
                "MCP-TASK-OUTCOME / MCP-SIGNOFFS: {status} must be completed, not {:?}",
                detail.status()
            );
        };
        let outcome = &result["structuredContent"];
        assert_eq!(
            outcome["run"], run,
            "MCP-TASK-OUTCOME: final result carries seed Run reference"
        );
        assert_eq!(
            linked(&result["content"]),
            [run_uri(&run)],
            "MCP-TASK-OUTCOME: final result carries the Run reference as a link"
        );
        assert_eq!(
            outcome["outcome"], status,
            "MCP-TASK-OUTCOME: final result carries the outcome"
        );
        if status == "YELLOW" {
            assert_eq!(
                outcome["waiting_signoff_count"], 1,
                "MCP-SIGNOFFS: YELLOW reports pending sign-off, not input_required"
            );
            assert_eq!(
                outcome["waiting_signoffs"][0]["eval"], "yellow/sign",
                "MCP-SIGNOFFS: identifies the eval to answer in Review"
            );
            let requests = host
                .read("MCP-SIGNOFFS", "request_list", json!({"run":run}))
                .await;
            assert_eq!(
                outcome["waiting_signoffs"][0]["request"], requests[0]["id"],
                "MCP-SIGNOFFS: identifies the exact waiting request"
            );
        }
    }
    host.close().await;
}

#[tokio::test]
async fn explicit_run_cancel_does_not_label_the_task_cancelled() {
    let project = Project::new();
    project.gate();
    let host = Host::start(project.command(), true, None).await;
    let (task, run) = task(&host, verify_args()).await;
    project.ready().await;
    let ack = host
        .tool("MCP-VERIFY-TOOLS", "run_cancel", json!({"run":run}))
        .await;
    assert_eq!(
        ack["cancellation_requested"], true,
        "MCP-VERIFY-TOOLS: explicit Run cancellation is acknowledged"
    );
    settled(&host, &run).await;
    let detail = task_details(&host, &task.task.task_id).await;
    let TaskPayload::Completed { result } = detail.payload else {
        panic!("MCP-TASK-OUTCOME: explicit Run cancel is not Task cancel: {detail:?}");
    };
    assert_eq!(
        result["structuredContent"]["outcome"], "CANCELLED",
        "MCP-TASK-OUTCOME: completion describes cancelled Run"
    );
    host.close().await;
}

#[tokio::test]
async fn project_precedence_and_task_binding_are_stable() {
    let project = Project::new();
    project.gate();
    let alternative = project.sibling("alt");
    let cwd = project.sibling("cwd");
    Project::declare_in(
        &alternative,
        &artifact("alternative", &runtime("check", "pass")),
    );
    Project::declare_in(&cwd, &artifact("cwd", &runtime("check", "pass")));
    let repo = Host::start(
        project.command_in(&cwd, Some(&alternative)),
        false,
        Some(&[&project.repo]),
    )
    .await;
    let symbol = |artifact: &str| json!({"artifact":artifact});
    let expanded = repo
        .read("MCP-PROJECT", "config_expand", symbol("alternative"))
        .await;
    assert!(
        expanded.to_string().contains("alternative"),
        "MCP-PROJECT: --repo wins over first root and working directory"
    );
    let explicit = repo
        .read(
            "MCP-PROJECT",
            "config_expand",
            json!({"project":cwd,"artifact":"cwd"}),
        )
        .await;
    assert!(
        explicit.to_string().contains("cwd"),
        "MCP-PROJECT: explicit project wins over --repo"
    );
    repo.close().await;

    let host = Host::start(
        project.command_in(&cwd, None),
        true,
        Some(&[&project.repo, &alternative]),
    )
    .await;
    let (admitted, run) = task(&host, verify_args()).await;
    project.ready().await;
    host.change_roots(&[&alternative]).await;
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
    let detail = until(|| async {
        let detail = task_details(&host, &admitted.task.task_id).await;
        detail.status().is_terminal().then_some(detail)
    })
    .await;
    let TaskPayload::Completed { result } = detail.payload else {
        panic!("MCP-PROJECT: changes to roots do not interrupt the admitted Task: {detail:?}");
    };
    assert_eq!(
        result["structuredContent"]["run"], run,
        "MCP-PROJECT: completed Task retains its original Run reference"
    );
    host.close().await;
    let fallback = Host::start(project.command_in(&cwd, None), false, None).await;
    assert!(
        fallback
            .read("MCP-PROJECT", "config_expand", symbol("cwd"))
            .await
            .to_string()
            .contains("cwd"),
        "MCP-PROJECT: use cwd when no stronger project is named"
    );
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
    let mut login = project
        .command()
        .args(["login", "openai", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    writeln!(login.stdin.take().unwrap(), "{SECRET}").unwrap();
    assert!(
        login.wait().unwrap().success(),
        "save a synthetic managed key through public login"
    );

    // Keep an ordinary result containing recorded output and check both representations,
    // any metadata, and notifications before the result or until the pipe closes.
    project.declare(&artifact("app", &runtime("check", "announce")));
    let audit = project.json("MCP-SCRUBBED", &["verify", "--all", "--wait", "--json"]);
    let id = &audit["requests"][0]["id"];
    let mut wire = crate::support::wire::Wire::start(project.command(), SECRET, false).await;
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
        broken.to_string().contains("Unknown profile"),
        "MCP-SCRUBBED: a scrubbed operational diagnostic stays useful"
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
    let mut wire = crate::support::wire::Wire::start(project.command(), SECRET, true).await;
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
    let done = wire.request("tasks/get", json!({"taskId":task})).await;
    assert_eq!(
        done["result"]["status"], "completed",
        "MCP-TASK-OUTCOME: Task settled"
    );
    let result = &done["result"]["result"];
    assert_eq!(
        result["structuredContent"]["run"], run,
        "MCP-TASK-OUTCOME: result retains the Run reference"
    );
    assert_eq!(
        result["structuredContent"]["outcome"], "YELLOW",
        "MCP-TASK-OUTCOME: result retains the Run outcome"
    );
    for payload in [&result["content"], &result["structuredContent"]] {
        assert!(
            payload.to_string().contains("app/sign-"),
            "MCP-SCRUBBED: preserve the nonsecret part of the sign-off reference in the Task result"
        );
    }
    wire.close().await;
}

#[tokio::test]
async fn released_logs_are_paged_and_project_bound_and_match_cli() {
    let project = Project::new();
    let other = project.sibling("other");
    let text: String = (1..=200)
        .map(|line| format!("line {line:03} {}\n", "한글".repeat(32)))
        .collect();
    fs::write(project.repo.join("log-text"), text).unwrap();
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
    assert!(
        mcp["streams"][0]["lines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| line["text"].as_str().unwrap().starts_with("line 001")),
        "LIB-OWNS-FLOWS: log inspection returns the runtime's authored output"
    );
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
async fn released_plugin_mutations_share_the_cli_project() {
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
    let added = host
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
    host.close().await;
}

#[tokio::test]
async fn a_live_human_review_never_becomes_mcp_input_required() {
    let project = Project::new();
    project.declare(&artifact("app", "eval sign : human = { title = \"Human Review only\"\n instruction = \"Inspect the evidence.\" }"));
    project.json(
        "MCP-SIGNOFFS",
        &["limits", "--signoff-idle-grace", "600", "--json"],
    );
    let host = Host::start(project.command(), true, None).await;
    let (task, run) = task(&host, verify_args()).await;
    let waiting = until(|| async {
        let run = host
            .read("MCP-SIGNOFFS", "run_show", json!({"run":run}))
            .await;
        (run["status"] == "WAITING_HUMAN").then_some(run)
    })
    .await;
    assert_eq!(
        task_details(&host, &task.task.task_id).await.status(),
        TaskStatus::Working,
        "MCP-SIGNOFFS: a live Human review does not become input_required"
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
    settled(&host, &run).await;
    let detail = task_details(&host, &task.task.task_id).await;
    let TaskPayload::Completed { result } = detail.payload else {
        panic!(
            "MCP-SIGNOFFS / MCP-TASK-OUTCOME: a Human answer through Review completes the Task: {detail:?}"
        );
    };
    assert_eq!(
        result["structuredContent"]["outcome"], "GREEN",
        "MCP-SIGNOFFS: approval came through the separate Review seam"
    );
    host.close().await;
}
