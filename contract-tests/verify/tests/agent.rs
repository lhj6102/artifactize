use crate::support::{
    Host, Project, json_output,
    provider::{Provider, call, message},
};
use serde_json::json;
use std::fs;

const DECLARATION: &str = r#"
tool contract = {
  agent read = builtin(op = "read", description = "Read this contract's authored content")
}
artf app : files & contract = {
  path = "target/"
  eval review : reviewer = {
    title = "Check the authored input"
    instruction = "Read the fixture and return an independent verdict."
  }
}
"#;

fn agent_project(project: &Project, backend: &str, max_tool_calls: u32) {
    fs::create_dir(project.repo.join("target")).unwrap();
    fs::write(
        project.repo.join("target/content.txt"),
        "authored dependency contract marker",
    )
    .unwrap();
    fs::write(project.repo.join(".artifactize/profiles.artfprofiles"), format!("profile reviewer : agent = {{ backend = \"{backend}\", model = \"contract-model\", max_tool_calls = {max_tool_calls} }}")).unwrap();
    project.declare(DECLARATION);
}

fn register(project: &Project, name: &str, provider: &Provider) {
    project.json(
        "VE-UNCHANGED",
        &[
            "provider",
            "add",
            name,
            "--api",
            "openai-responses",
            "--url",
            &provider.url,
            "--json",
        ],
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scoped_agent_tools_verdict_repair_sessions_and_cli_mcp_parity() {
    let project = Project::new();
    agent_project(&project, "offline", 3);
    let provider = Provider::start(vec![
        call("one"),
        message("invalid verdict"),
        message(r#"{"issues":[]}"#),
        message(r#"{"issues":[]}"#),
    ])
    .await;
    register(&project, "offline", &provider);
    let host = Host::start(project.command(), false, None).await;
    let audit = project.json(
        "VE-UNCHANGED / VE-TOOLS-FROM-ENGINE",
        &["verify", "--all", "--wait", "--json"],
    );
    assert_eq!(
        audit["status"], "GREEN",
        "VE-UNCHANGED: recover from an invalid verdict after the real Agent tool turn"
    );
    let request = &audit["requests"][0];
    assert_eq!(
        request["result"],
        json!({"verdict":"GREEN","kind":"agent","issues":[]}),
        "VE-UNCHANGED: validated Agent verdict has the released meaning and format"
    );
    let requests = provider.requests();
    assert_eq!(
        requests.len(),
        3,
        "VE-UNCHANGED: two Agent turns plus one format repair"
    );
    assert!(
        requests[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "contract_read_app"),
        "VE-TOOLS-FROM-ENGINE: the declared, scoped tool reached the provider"
    );
    assert!(
        requests[1]["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["type"] == "function_call_output"
                && item
                    .to_string()
                    .contains("authored dependency contract marker")),
        "VE-TOOLS-FROM-ENGINE: injected tool actually reads this project's declared target"
    );
    assert!(
        requests[2]["tools"].as_array().is_none_or(Vec::is_empty),
        "VE-UNCHANGED: format repair cannot use tools"
    );
    let run = audit["id"].as_str().unwrap();
    let id = request["id"].as_str().unwrap();
    let key = request["key"].as_str().unwrap();
    let session = project.json("VE-OWN-RECORDS", &["session", "show", id, "--json"]);
    let events = session["events"]
        .as_array()
        .expect("VE-OWN-RECORDS: Verify review audit has events");
    assert!(
        !events.is_empty(),
        "VE-OWN-RECORDS: Agent execution leaves a review session record"
    );
    let raw = fs::read_to_string(
        session["file"]
            .as_str()
            .expect("VE-OWN-RECORDS: CLI identifies its saved review record"),
    )
    .unwrap();
    let saved: Vec<serde_json::Value> = raw
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        &saved, events,
        "VE-OWN-RECORDS: session inspection returns the actual saved record, including any unexpected event"
    );
    assert_eq!(
        saved[0]["kind"], "review",
        "VE-OWN-RECORDS: record starts with a Verify review event"
    );
    assert_eq!(
        saved[0]["runId"], run,
        "VE-OWN-RECORDS: the header belongs to the Verify Run"
    );
    for event in &saved {
        assert!(
            matches!(
                event["kind"].as_str(),
                Some(
                    "review"
                        | "message"
                        | "attempt"
                        | "end"
                        | "answer"
                        | "tooloutcome"
                        | "delivery"
                )
            ),
            "VE-OWN-RECORDS: every saved record has a Verify event kind: {event}"
        );
    }
    let serialized = session.to_string().to_lowercase();
    assert!(
        serialized.contains("contract_read_app") && serialized.contains("green"),
        "VE-OWN-RECORDS: records Verify tool evidence and the verdict"
    );

    let table = [
        (
            "status",
            json!({"scope":{"kind":"all"}}),
            vec!["status", "--all"],
        ),
        ("config_check", json!({}), vec!["config", "check"]),
        (
            "config_expand",
            json!({"artifact":"app"}),
            vec!["config", "expand", "app"],
        ),
        ("config_symbols", json!({}), vec!["config", "symbols"]),
        (
            "run_list",
            json!({"limit":20}),
            vec!["run", "list", "--limit", "20"],
        ),
        ("run_show", json!({"run":run}), vec!["run", "show", run]),
        (
            "request_list",
            json!({"run":run}),
            vec!["request", "list", "--run", run],
        ),
        (
            "request_show",
            json!({"id":id}),
            vec!["request", "show", id],
        ),
        (
            "session_show",
            json!({"reference":id}),
            vec!["session", "show", id],
        ),
        ("tools_check", json!({}), vec!["tools", "check"]),
        ("doctor", json!({}), vec!["doctor"]),
        (
            "models",
            json!({"provider":"offline"}),
            vec!["models", "offline"],
        ),
        ("remote_status", json!({}), vec!["remote", "status"]),
        ("cache_show", json!({"key":key}), vec!["cache", "show", key]),
        ("plugin_list", json!({}), vec!["plugin", "list"]),
    ];
    for (tool, args, mut cli) in table {
        cli.push("--json");
        let output = project.run(&cli);
        let code = if tool == "remote_status" { 1 } else { 0 };
        assert_eq!(
            output.status.code(),
            Some(code),
            "CLI-JSON / CLI-RELEASED: {tool} prints JSON even if remote is disabled: {output:?}"
        );
        let expected = json_output(&output);
        let actual = host.read("MCP-VERIFY-TOOLS", tool, args).await;
        assert_eq!(
            actual, expected,
            "CLI-JSON / MCP-VERIFY-TOOLS / LIB-ONE-RESULT: {tool} matches the released CLI JSON"
        );
    }
    host.close().await;

    project.declare(&DECLARATION.replace("files & contract", "files"));
    let detached = project.json(
        "VE-TOOLS-FROM-ENGINE",
        &["verify", "--all", "--force", "--wait", "--json"],
    );
    assert_eq!(
        detached["status"], "GREEN",
        "VE-TOOLS-FROM-ENGINE: the eval still runs without the toolset"
    );
    let calls = provider.requests();
    assert_eq!(
        calls.len(),
        4,
        "VE-TOOLS-FROM-ENGINE: contrast with a new Agent turn from a changed declaration"
    );
    assert!(
        calls[3]["tools"]
            .as_array()
            .is_none_or(|tools| tools.iter().all(|tool| tool["name"] != "contract_read_app")),
        "VE-TOOLS-FROM-ENGINE: a toolset declared elsewhere is not injected into an eval that does not compose it"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_budget_stops_a_second_tool_invocation() {
    let project = Project::new();
    agent_project(&project, "offline", 1);
    let provider =
        Provider::start(vec![call("one"), call("two"), message(r#"{"issues":[]}"#)]).await;
    register(&project, "offline", &provider);
    let output = project.run(&["verify", "--all", "--wait", "--json"]);
    assert_eq!(
        output.status.code(),
        Some(2),
        "VE-UNCHANGED: extra tool use cannot satisfy the eval: {output:?}"
    );
    let review = &json_output(&output)["requests"][0];
    assert_eq!(
        review["errorCode"], "PROVIDER_BUDGET_EXCEEDED",
        "VE-UNCHANGED: tool budget has its own verdict failure"
    );
    assert_eq!(
        provider.requests().len(),
        2,
        "VE-UNCHANGED: no third Agent turn runs beyond the exhausted budget"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn backend_set_is_closed_at_declaration_profile_and_admission() {
    let project = Project::new();
    let provider = Provider::start(vec![message(r#"{"issues":[]}"#)]).await;
    // Use a real non-eval name rather than an undefined profile alias.
    let forbidden = "antigravity";
    agent_project(&project, forbidden, 1);
    let profiles = project.repo.join(".artifactize/profiles.artfprofiles");
    let assert_rejected = |seam| {
        let output = project.run(&["config", "check", "--json"]);
        let error = json_output(&output)["error"].as_str().unwrap().to_owned();
        assert!(
            !output.status.success()
                && error.contains(&format!("Backend {forbidden} is not an evaluation backend")),
            "VE-BACKENDS-CLOSED: {seam} must reject the backend itself: {error}"
        );
    };
    assert_rejected("named profile");
    fs::remove_file(&profiles).unwrap();
    project.declare(&DECLARATION.replace(
        "eval review : reviewer",
        &format!(r#"eval review : agent(backend = "{forbidden}", model = "contract-model")"#),
    ));
    let inline = project.run(&["config", "check", "--json"]);
    assert!(
        !inline.status.success()
            && json_output(&inline)["error"]
                .as_str()
                .is_some_and(|error| error.contains("An Agent eval names a profile")),
        "VE-BACKENDS-CLOSED: an eval cannot bypass profile validation with an inline backend, even without an undefined-name lookup: {inline:?}"
    );
    assert_eq!(
        project.json("VE-BACKENDS-CLOSED", &["run", "list", "--all", "--json"]),
        json!([]),
        "VE-BACKENDS-CLOSED: invalid declarations have produced no Run"
    );

    // A syntactically valid reference can name a registration on another machine.
    // Here it is ineligible to start until the machine actually configures it as HTTP.
    let custom = "contract-http";
    project.declare(DECLARATION);
    fs::write(
        &profiles,
        format!(
            r#"profile reviewer : agent = {{ backend = "{custom}", model = "contract-model" }}"#
        ),
    )
    .unwrap();
    project.json("VE-BACKENDS-CLOSED", &["config", "check", "--json"]);
    let refused = project.run(&["verify", "--all", "--wait", "--json"]);
    let request = &json_output(&refused)["requests"][0];
    assert_eq!(
        refused.status.code(),
        Some(2),
        "VE-BACKENDS-CLOSED: run could not execute: {refused:?}"
    );
    assert_eq!(
        request["status"], "ERROR",
        "VE-BACKENDS-CLOSED: admission rejected the eval"
    );
    assert!(
        request["error"]
            .as_str()
            .is_some_and(|e| e.contains(&format!(
                "Backend {custom} is not an evaluation backend on this machine"
            )))
            && request["startedAt"].is_null()
            && request["executionId"].is_null(),
        "VE-BACKENDS-CLOSED: admission fails before creating an execution or starting the request: {request}"
    );
    assert!(
        provider.requests().is_empty(),
        "VE-BACKENDS-CLOSED: no Agent turn has occurred"
    );

    register(&project, custom, &provider);
    let allowed = project.json(
        "VE-BACKENDS-CLOSED",
        &["verify", "--all", "--wait", "--json"],
    );
    assert_eq!(
        allowed["status"], "GREEN",
        "VE-BACKENDS-CLOSED: an actual custom HTTP registration is eligible"
    );
    assert_eq!(
        provider.requests().len(),
        1,
        "VE-BACKENDS-CLOSED: the same declaration now reaches the registered HTTP provider"
    );
}
