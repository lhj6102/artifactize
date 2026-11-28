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

fn register(project: &Project, provider: &Provider) {
    project.json(
        "VE-HARNESS-OWNS",
        &[
            "provider",
            "add",
            "offline",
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
    ])
    .await;
    register(&project, &provider);
    let host = Host::start(project.command(), false, None).await;
    let audit = project.json(
        "VE-HARNESS-OWNS / VE-TOOLS-FROM-ENGINE",
        &["verify", "--all", "--wait", "--json"],
    );
    assert_eq!(
        audit["status"], "GREEN",
        "VE-HARNESS-OWNS: recover from an invalid verdict after the real Agent tool turn"
    );
    let request = &audit["requests"][0];
    assert_eq!(
        request["result"],
        json!({"verdict":"GREEN","kind":"agent","issues":[]}),
        "VE-HARNESS-OWNS: validated Agent verdict has the released meaning and format"
    );
    let requests = provider.requests();
    assert_eq!(
        requests.len(),
        3,
        "VE-HARNESS-OWNS: two Agent turns plus one format repair"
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
        "VE-HARNESS-OWNS: format repair cannot use tools"
    );
    assert!(
        !requests.iter().any(|request| request
            .to_string()
            .contains(&artifactize_core::platform::path_text(&project.state))),
        "VE-STATE-PRIVATE: the outside Agent provider is given only eval inputs/tools, not an address to access Verify storage"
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
    let serialized = session.to_string().to_lowercase();
    for foreign in [
        "session/update",
        "agent_message_chunk",
        "chat_session",
        "chatSessionId",
    ] {
        assert!(
            !serialized.contains(&foreign.to_lowercase()),
            "VE-OWN-RECORDS: no Chat or raw ACP event in public review session"
        );
    }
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
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_budget_stops_a_second_tool_invocation() {
    let project = Project::new();
    agent_project(&project, "offline", 1);
    let provider =
        Provider::start(vec![call("one"), call("two"), message(r#"{"issues":[]}"#)]).await;
    register(&project, &provider);
    let output = project.run(&["verify", "--all", "--wait", "--json"]);
    assert_eq!(
        output.status.code(),
        Some(2),
        "VE-HARNESS-OWNS: extra tool use cannot satisfy the eval: {output:?}"
    );
    let review = &json_output(&output)["requests"][0];
    assert_eq!(
        review["errorCode"], "PROVIDER_BUDGET_EXCEEDED",
        "VE-HARNESS-OWNS: tool budget has its own verdict failure"
    );
    assert_eq!(
        provider.requests().len(),
        2,
        "VE-HARNESS-OWNS: no third Agent turn runs beyond the exhausted budget"
    );
}

#[test]
fn reserved_backend_is_refused_in_declaration_profile_and_run_admission() {
    let project = Project::new();
    agent_project(&project, "antigravity", 1);
    let profile = project.run(&["config", "check", "--json"]);
    assert!(
        !profile.status.success(),
        "VE-BACKENDS-CLOSED: a profile cannot use an ACP backend"
    );
    assert!(
        json_output(&profile)["error"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("antigravity"),
        "VE-BACKENDS-CLOSED: the profile names the refused backend, not a fixture syntax error: {profile:?}"
    );
    fs::remove_file(project.repo.join(".artifactize/profiles.artfprofiles")).unwrap();
    project.declare(&DECLARATION.replace("eval review : reviewer", "eval review : antigravity"));
    let declared = project.run(&["config", "check", "--json"]);
    assert!(
        !declared.status.success(),
        "VE-BACKENDS-CLOSED: direct declaration cannot use an ACP backend as a profile"
    );
    assert!(
        json_output(&declared)["error"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("antigravity"),
        "VE-BACKENDS-CLOSED: direct declaration rejects the named backend: {declared:?}"
    );
    project.declare(DECLARATION);
    fs::write(project.repo.join(".artifactize/profiles.artfprofiles"), r#"profile reviewer : agent = { backend = "unregistered-contract-backend", model = "contract-model" }"#).unwrap();
    let admitted = project.run(&["verify", "--all", "--wait", "--json"]);
    assert_eq!(
        admitted.status.code(),
        Some(2),
        "VE-BACKENDS-CLOSED: a syntactically valid but unregistered backend cannot execute: {admitted:?}"
    );
    let audit = json_output(&admitted);
    assert_eq!(
        audit["requests"][0]["status"], "ERROR",
        "VE-BACKENDS-CLOSED: no successful eval for an unregistered name"
    );
    assert!(
        audit["requests"][0]
            .to_string()
            .contains("No provider named unregistered-contract-backend"),
        "VE-BACKENDS-CLOSED: Run admission refused the unregistered backend"
    );
}
