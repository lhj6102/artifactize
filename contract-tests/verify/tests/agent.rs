use crate::support::{
    Host, Project, artifact, json_output,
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
    assert_eq!(
        events[0]["kind"], "review",
        "VE-OWN-RECORDS: record starts with a Verify review event"
    );
    assert_eq!(
        events[0]["runId"], run,
        "VE-OWN-RECORDS: the header belongs to the Verify Run"
    );
    assert_eq!(
        events.last().unwrap()["kind"],
        "end",
        "VE-OWN-RECORDS: ends in a Verify verdict event"
    );
    assert_eq!(
        events.last().unwrap()["result"]["verdict"],
        "GREEN",
        "VE-OWN-RECORDS: structured Agent outcome is the same Verify result as the Run"
    );
    for event in events {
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
    crate::support::assert_verify_records(&session["events"]);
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
            "CLI-JSON / MCP-VERIFY-TOOLS / LIB-ONE-RESULT: {tool} matches CLI JSON"
        );
        // Agreement alone would accept the same omission on both surfaces.
        let has_id = |field, value: &str| {
            actual
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row[field] == value)
        };
        match tool {
            "config_symbols" => {
                assert!(
                    has_id("name", "app") && has_id("name", "reviewer"),
                    "MCP-VERIFY-TOOLS / CLI-RELEASED: symbols include the authored Artifact and profile"
                );
            }
            "config_expand" => assert_eq!(
                actual[0]["artifact"], "app",
                "CLI-RELEASED: expansion identifies the named Artifact"
            ),
            "config_check" => assert_eq!(
                actual["ok"], true,
                "CLI-RELEASED: valid declarations pass the check"
            ),
            "status" => assert_eq!(
                actual["evals"][0]["id"], "app/review",
                "CLI-RELEASED: status lists the declared eval"
            ),
            "run_list" => assert!(
                has_id("id", run),
                "MCP-VERIFY-TOOLS: list includes accepted Run"
            ),
            "run_show" => assert_eq!(actual["id"], run, "MCP-VERIFY-TOOLS: show resolves the Run"),
            "request_list" => assert!(
                has_id("id", id),
                "MCP-VERIFY-TOOLS: list includes the Agent request"
            ),
            "request_show" => {
                assert_eq!(
                    actual["id"], id,
                    "MCP-VERIFY-TOOLS: show resolves the request"
                );
                assert_eq!(
                    actual["result"],
                    json!({"verdict":"GREEN","kind":"agent","issues":[]}),
                    "VE-UNCHANGED: show carries the saved review outcome"
                );
            }
            "session_show" => assert_eq!(
                actual["events"][0]["runId"], run,
                "VE-OWN-RECORDS: history resolves to the reviewed Run"
            ),
            "remote_status" => assert_eq!(
                actual["configured"], false,
                "CLI-RELEASED: isolated project has no enabled remote"
            ),
            _ => {}
        }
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
async fn engine_offers_tools_per_eval_in_one_run() {
    let project = Project::new();
    agent_project(&project, "offline", 1);
    let profiles = project.repo.join(".artifactize/profiles.artfprofiles");
    let profile = fs::read_to_string(&profiles).unwrap();
    fs::write(profiles, format!("{profile}\nprofile unscoped : agent = {{ backend = \"offline\", model = \"plain-model\" }}")).unwrap();
    project.declare(&format!(
        "{DECLARATION}{}",
        artifact(
            "plain",
            r#"
        eval review : unscoped = { title = "Review without a toolset"
            instruction = "Return a verdict for this independent Artifact." }
    "#
        )
    ));
    let provider = Provider::start(vec![
        message(r#"{"issues":[]}"#),
        message(r#"{"issues":[]}"#),
    ])
    .await;
    register(&project, "offline", &provider);
    let run = project.json(
        "VE-TOOLS-FROM-ENGINE",
        &["verify", "--all", "--wait", "--json"],
    );
    assert_eq!(
        run["status"], "GREEN",
        "VE-TOOLS-FROM-ENGINE: both independent evals ran"
    );
    let requests = provider.requests();
    let offered = |model| {
        requests
            .iter()
            .find(|request| request["model"] == model)
            .unwrap()
    };
    assert!(
        offered("contract-model")["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "contract_read_app"),
        "VE-TOOLS-FROM-ENGINE: the composed tool is visible to its eval"
    );
    assert!(
        offered("plain-model")["tools"]
            .as_array()
            .is_none_or(|tools| tools.iter().all(|tool| tool["name"] != "contract_read_app")),
        "VE-TOOLS-FROM-ENGINE: a peer in the same Run does not inherit the other eval's tools"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_budget_stops_a_second_tool_invocation() {
    let project = Project::new();
    agent_project(&project, "offline", 1);
    let executable = artifactize_core::platform::path_text(std::path::Path::new(env!(
        "CARGO_BIN_EXE_verify-contract-fixture"
    )));
    let command = format!(
        r#"
      agent mark = command(protocol = "json", command = {}, args = ["mark"],
            description = "Record that the second tool ran", input_schema = {{ type = "object" }})
    "#,
        serde_json::Value::String(executable)
    );
    project.declare(
        &DECLARATION.replace("tool contract = {", &format!("tool contract = {{{command}")),
    );
    let mut mark = call("two");
    mark["name"] = json!("contract_mark_app");
    mark["arguments"] = json!("{}");
    let provider = Provider::start(vec![call("one"), mark, message(r#"{"issues":[]}"#)]).await;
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
    assert!(
        !project.repo.join("target/tool-ran").exists(),
        "VE-UNCHANGED: the rejected tool did not execute locally"
    );
}

// A real non-eval backend name that is otherwise a syntactically valid identifier.
const NON_EVAL_BACKEND: &str = "antigravity";

fn assert_config_rejects_backend(project: &Project, seam: &str) {
    let output = project.run(&["config", "check", "--json"]);
    assert!(
        !output.status.success()
            && json_output(&output)["error"]
                .as_str()
                .is_some_and(|error| error.contains(&format!(
                    "Backend {NON_EVAL_BACKEND} is not an evaluation backend"
                ))),
        "VE-BACKENDS-CLOSED: {seam} must reject the backend itself: {output:?}"
    );
}

#[test]
fn declaration_rejects_a_non_eval_backend_without_a_profile_file() {
    let project = Project::new();
    project.declare(&DECLARATION.replace(
        "eval review : reviewer",
        &format!(
            r#"eval review : agent(backend = "{NON_EVAL_BACKEND}", model = "contract-model")"#
        ),
    ));
    assert_config_rejects_backend(&project, "an authored declaration");
}

#[test]
fn profile_rejects_a_non_eval_backend_without_an_eval_declaration() {
    let project = Project::new();
    agent_project(&project, NON_EVAL_BACKEND, 1);
    project.declare(&artifact("app", "basis = true"));
    assert_config_rejects_backend(&project, "an unreferenced profile");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_admission_accepts_only_eval_backends_available_on_this_machine() {
    let project = Project::new();
    let provider = Provider::start(vec![message(r#"{"issues":[]}"#)]).await;
    // Bypass both authoring checks through the public admission check. This is the
    // same operation used before an execution is created, not the config parser.
    let rejected = artifactize_core::runs::check_eval_backend(
        &NON_EVAL_BACKEND.parse().unwrap(),
        Some(&project.state),
        Some(&project.repo),
    )
    .expect_err("VE-BACKENDS-CLOSED: the unsupported backend cannot take an execution");
    assert!(
        rejected
            .message
            .contains("Backend antigravity is not an evaluation backend"),
        "VE-BACKENDS-CLOSED: admission rejects the unsupported backend itself: {rejected:?}"
    );

    // A syntactically valid reference can name a registration on another machine.
    // Here it is ineligible to start until the machine actually configures it as HTTP.
    let custom = "contract-http";
    agent_project(&project, custom, 1);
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
