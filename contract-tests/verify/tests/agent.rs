use crate::support::{
    Host, Project, WATCHDOG, artifact, checked_output, fixture_db, json_output, platform,
    provider::{Provider, call, message},
};
use artifactize_core::{
    config, inspect,
    project::{VerifyOptions, selection::Selection},
    runs,
};
use serde_json::{Value, json};
use std::{env, fs, path::Path, process::Command};
use time::OffsetDateTime;
use tokio_util::sync::CancellationToken;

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

pub(crate) fn register(project: &Project, name: &str, provider: &Provider) {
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
    let stored = inspect::session::locate(&project.state, &id.parse().unwrap())
        .await
        .unwrap();
    // The durable JSONL is itself the format under test, not a projection that
    // might discard or translate an event before presenting it.
    let events: Vec<Value> = fs::read_to_string(&stored.path).unwrap().lines().map(|line| {
        use artifactize_core::agent::session::{Event, Kind};
        let raw: Value = serde_json::from_str(line).unwrap();
        let native = Event::parse(line.as_bytes()).expect("VE-OWN-RECORDS: every saved line is a Verify review event");
        assert_eq!(serde_json::to_value(&native).unwrap(), raw,
            "VE-OWN-RECORDS: stored records do not contain unknown event fields that a reader would silently discard");
        if let Kind::Review(header) = native.kind {
            assert!(header.extra.is_empty(), "VE-OWN-RECORDS: the fresh authored fixture has no opaque header event fields");
        }
        raw
    }).collect();
    assert_eq!(
        session["events"],
        json!(events),
        "VE-OWN-RECORDS: session show does not hide any stored review events"
    );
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
    for event in &events {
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
    crate::support::assert_verify_records(&json!(events));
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
        ("run_list", json!({}), vec!["run", "list"]),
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
        let direct = library_inspection(&project, tool, run, id, key).await;
        assert_eq!(
            actual, direct,
            "LIB-ONE-RESULT: the direct library returns the same complete {tool} result"
        );
        // Agreement alone would accept the same omission on all surfaces.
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

async fn library_inspection(
    project: &Project,
    tool: &str,
    run: &str,
    request: &str,
    key: &str,
) -> Value {
    macro_rules! value {
        ($data:expr) => {
            serde_json::to_value($data).unwrap()
        };
    }
    let state = &project.state;
    let repo = &project.repo;
    let at = OffsetDateTime::UNIX_EPOCH; // All review and Run records in this case have settled.
    match tool {
        "status" => value!(
            artifactize_core::project::status(
                repo,
                Some(state),
                &Selection::All,
                &VerifyOptions::default(),
                CancellationToken::new()
            )
            .await
            .unwrap()
        ),
        "config_check" => value!(inspect::config_check(repo).unwrap()),
        "config_expand" => {
            value!(config::expand::expand(repo, Some(&"app".parse().unwrap())).unwrap())
        }
        "config_symbols" => value!(config::expand::symbols(repo).unwrap()),
        "run_list" => value!(
            artifactize_core::store::read_runs(state, Some(repo), 50, 0)
                .await
                .unwrap()
        ),
        "run_show" => value!(artifactize_core::query::run_output(
            &runs::view(&project.context(), &run.parse().unwrap())
                .await
                .unwrap(),
            at
        )),
        "request_list" => value!(
            inspect::request_list(state, Some(&run.parse().unwrap()), Some(repo), at)
                .await
                .unwrap()
        ),
        "request_show" => inspect::request_show(state, &request.parse().unwrap(), at)
            .await
            .unwrap(),
        "session_show" => value!(
            inspect::session_show(state, &request.parse().unwrap(), false)
                .await
                .unwrap()
        ),
        "tools_check" => value!(
            artifactize_core::diagnostics::check_tools(
                repo,
                Some(state),
                &artifactize_core::diagnostics::ToolCheckOptions::from_flags(
                    None, None, None, None, false, None
                )
                .unwrap(),
                CancellationToken::new()
            )
            .await
            .unwrap()
        ),
        "doctor" => value!(
            artifactize_core::diagnostics::doctor(Some(state), Some(repo))
                .await
                .unwrap()
        ),
        "models" => value!(
            artifactize_core::llm::models::list(
                "offline".parse().unwrap(),
                Some(state),
                Some(repo)
            )
            .await
            .unwrap()
        ),
        "remote_status" => inspect::remote_status(Some(state), Some(repo))
            .await
            .unwrap(),
        "cache_show" => value!(
            artifactize_core::cache::show(state, key, false)
                .await
                .unwrap()
                .into_iter()
                .next_back()
        ),
        "plugin_list" => value!(config::plugins::list(repo).unwrap()),
        _ => unreachable!("each inspection names an independent library operation"),
    }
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
    assert_eq!(
        requests.len(),
        2,
        "VE-TOOLS-FROM-ENGINE: one provider turn for each eval"
    );
    let declared_tools_for = |model: &str| {
        let request = requests
            .iter()
            .find(|request| request["model"] == model)
            .unwrap_or_else(|| panic!("VE-TOOLS-FROM-ENGINE: provider saw no turn for {model}"));
        request["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|tool| {
                tool["name"]
                    .as_str()
                    .is_some_and(|name| name.starts_with("contract_read_"))
            })
            .collect::<Vec<_>>()
    };
    let scoped = declared_tools_for("contract-model");
    assert_eq!(scoped.len(), 1, "VE-TOOLS-FROM-ENGINE: one declared tool");
    assert_eq!(scoped[0]["name"], "contract_read_app");
    assert_eq!(
        scoped[0]["description"],
        "Read this contract's authored content"
    );
    assert_eq!(
        scoped[0]["parameters"]["properties"]["path"]["type"],
        "string"
    );
    assert!(
        declared_tools_for("plain-model").is_empty(),
        "VE-TOOLS-FROM-ENGINE: the other eval is not offered the scoped tool"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_budget_stops_a_second_tool_invocation() {
    let project = Project::new();
    agent_project(&project, "offline", 1);
    let executable = artifactize_core::platform::path_text(std::path::Path::new(env!(
        "CARGO_BIN_EXE_verify-contract-fixture"
    )));
    let marker = project.repo.parent().unwrap().join("tool-ran");
    let command = format!(
        r#"
      agent mark = command(protocol = "json", command = {}, args = ["mark", {}],
            description = "Record that the second tool ran", input_schema = {{ type = "object" }})
    "#,
        Value::String(executable),
        Value::String(artifactize_core::platform::path_text(&marker)),
    );
    project.declare(
        &DECLARATION.replace("tool contract = {", &format!("tool contract = {{{command}")),
    );
    let mut mark = call("two");
    mark["name"] = json!("contract_mark_app");
    mark["arguments"] = json!("{}");
    let provider = Provider::start(vec![
        call("one"),
        mark.clone(),
        call("one"),
        mark,
        message(r#"{"issues":[]}"#),
    ])
    .await;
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
        !marker.exists(),
        "VE-UNCHANGED: the rejected tool did not execute locally"
    );
    let profiles = project.repo.join(".artifactize/profiles.artfprofiles");
    let original = fs::read_to_string(&profiles).unwrap();
    fs::write(
        profiles,
        original.replace("max_tool_calls = 1", "max_tool_calls = 2"),
    )
    .unwrap();
    assert_eq!(
        project.json(
            "VE-UNCHANGED",
            &["verify", "--all", "--force", "--wait", "--json"]
        )["status"],
        "GREEN"
    );
    assert_eq!(
        fs::read_to_string(marker).unwrap(),
        "ran",
        "VE-UNCHANGED: an admitted second call writes the exact same absolute marker"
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
                .is_some_and(|error| error.contains(NON_EVAL_BACKEND) && error.contains("backend")),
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
async fn acp_agent_is_rejected_in_declarations_profiles_and_run_admission() {
    const ACP_AGENT: &str = "opencode";
    let project = Project::new();
    let programs = project.repo.parent().unwrap().join("bin");
    fs::create_dir(&programs).unwrap();
    platform::program_alias(
        Path::new(env!("CARGO_BIN_EXE_verify-contract-fixture")),
        &programs,
        ACP_AGENT,
    );
    let executable = programs.join(format!("{ACP_AGENT}{}", env::consts::EXE_SUFFIX));
    let marker = programs.join("acp-agent-entered");
    let control = checked_output(Command::new(executable).arg("acp"));
    assert!(control.status.success(), "ACP fixture starts: {control:?}");
    assert_eq!(fs::read_to_string(&marker).unwrap(), "entered");
    fs::remove_file(&marker).unwrap();

    let path = env::var_os("PATH").unwrap_or_default();
    let path = env::join_paths(std::iter::once(programs).chain(env::split_paths(&path))).unwrap();
    let run = |args: &[&str]| checked_output(project.command().env("PATH", &path).args(args));
    let check_acp_rejected = |seam: &str, diagnostic: &str| {
        let output = run(&["config", "check", "--json"]);
        assert!(
            !output.status.success()
                && json_output(&output)["error"]
                    .as_str()
                    .is_some_and(|error| error.contains(diagnostic)),
            "VE-BACKENDS-CLOSED: {seam} rejects an ACP agent selection: {output:?}"
        );
        assert!(
            !marker.exists(),
            "VE-BACKENDS-CLOSED: {seam} did not start the ACP executable"
        );
    };
    project.declare(&DECLARATION.replace(
        "eval review : reviewer",
        &format!(r#"eval review : acp(agent = "{ACP_AGENT}")"#),
    ));
    check_acp_rejected("an authored declaration", "Expected an evaluator");

    project.declare(&artifact("app", "basis = true"));
    fs::write(
        project.repo.join(".artifactize/profiles.artfprofiles"),
        format!(r#"profile reviewer : acp = {{ agent = "{ACP_AGENT}" }}"#),
    )
    .unwrap();
    check_acp_rejected("an unreferenced profile", "A profile is `: agent`");

    let provider = Provider::start(vec![message(r#"{"issues":[]}"#)]).await;
    // A bare name may refer to a custom HTTP registration on another machine. An
    // executable on PATH is not that registration, even if its name matches exactly.
    agent_project(&project, ACP_AGENT, 1);
    assert!(run(&["config", "check", "--json"]).status.success());
    let refused = run(&["verify", "--all", "--wait", "--json"]);
    assert_eq!(
        refused.status.code(),
        Some(2),
        "VE-BACKENDS-CLOSED: the ACP executable is not an eval backend: {refused:?}"
    );
    let request = &json_output(&refused)["requests"][0];
    assert_eq!(
        request["status"], "ERROR",
        "VE-BACKENDS-CLOSED: admission rejected the eval"
    );
    assert!(
        request["errorCode"] == "AUTHENTICATION"
            && request["startedAt"].is_null()
            && request["executionId"].is_null(),
        "VE-BACKENDS-CLOSED: admission fails before creating an execution or starting the request: {request}"
    );
    assert!(
        !marker.exists(),
        "VE-BACKENDS-CLOSED: Run admission never started the available ACP executable"
    );

    assert!(provider.requests().is_empty());
    register(&project, ACP_AGENT, &provider);
    let allowed = run(&["verify", "--all", "--wait", "--json"]);
    assert!(allowed.status.success(), "VE-BACKENDS-CLOSED: {allowed:?}");
    assert_eq!(json_output(&allowed)["status"], "GREEN");
    assert_eq!(
        provider.requests().len(),
        1,
        "VE-BACKENDS-CLOSED: the same name with an HTTP registration reaches the HTTP provider"
    );
    assert!(
        !marker.exists(),
        "VE-BACKENDS-CLOSED: a successful HTTP eval did not start the ACP executable"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_submitted_run_rejects_an_unsupported_backend_in_the_admitted_request() {
    let project = Project::new();
    let provider = Provider::start(vec![message(r#"{"issues":[]}"#)]).await;
    agent_project(&project, "offline", 1);
    register(&project, "offline", &provider);
    // Model an imported pending receipt that today's declaration parser would not
    // write. The test-owned database injects it atomically at insertion, before
    // admission. Use the ordinary public Run API for both cases and all evidence.
    let receipts = artifactize_core::store::Receipts::open(&project.state, &project.repo)
        .await
        .unwrap();
    receipts.close().await.unwrap();
    let db = fixture_db(&project.state);
    db.execute_batch(
        "CREATE TABLE fixture_backend (name TEXT NOT NULL);
        INSERT INTO fixture_backend VALUES ('offline');
        CREATE TRIGGER fixture_admitted_input AFTER INSERT ON requests WHEN NEW.eval_id='app/review'
        BEGIN
            UPDATE requests SET data=json_set(data,
                '$.profile.backend',(SELECT name FROM fixture_backend),
                '$.requestedProfile.backend',(SELECT name FROM fixture_backend),
                '$.options.backend',(SELECT name FROM fixture_backend)) WHERE id=NEW.id;
        END;",
    )
    .unwrap();
    let context = project.context();
    let options = VerifyOptions {
        force: true,
        ..Default::default()
    };
    let start = async |backend: &str| {
        db.execute("UPDATE fixture_backend SET name=?1", [backend])
            .unwrap();
        let accepted = runs::start(&context, &Selection::All, &options, None)
            .await
            .unwrap();
        runs::wait(
            &context,
            &accepted.run,
            Some(WATCHDOG),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        runs::view(&context, &accepted.run).await.unwrap()
    };
    let refused = start(NON_EVAL_BACKEND).await;
    let request = &refused.requests[0];
    assert_eq!(
        request.error_code(),
        Some(artifactize_core::types::FailureCode::PreparationFailed),
        "VE-BACKENDS-CLOSED: actual admission of an unsupported backend fails during preparation"
    );
    assert!(
        request.execution_id.is_none() && request.started_at.is_none(),
        "VE-BACKENDS-CLOSED: refusal must precede execution, not only fail in the backend client"
    );
    assert!(
        provider.requests().is_empty(),
        "VE-BACKENDS-CLOSED: illegal backend takes no Agent turn"
    );
    let admitted = start("offline").await;
    assert_eq!(
        admitted.run.status(),
        artifactize_core::types::RunStatus::Green,
        "VE-BACKENDS-CLOSED: the otherwise identical pending request admits its legal HTTP backend"
    );
    assert_eq!(provider.requests().len(), 1);
}

#[tokio::test]
async fn harness_invokes_caller_prepared_tools() {
    use artifactize_harness::{
        Content, Event, Io, Review, ToolOutput, budgets::Limits, claude, verdict::Verdict,
    };
    struct Caller(Vec<(String, Value)>);
    impl Io for Caller {
        fn event(&mut self, _: Event<'_>) {}

        async fn invoke(
            &mut self,
            name: &str,
            arguments: Value,
            _: CancellationToken,
        ) -> ToolOutput {
            self.0.push((name.to_owned(), arguments));
            ToolOutput {
                failed: false,
                content: vec![Content::Text("opaque ticket accepted".into())],
            }
        }
    }

    let sandbox = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(sandbox.path()).unwrap();
    let programs = root.join("bin");
    fs::create_dir(&programs).unwrap();
    platform::program_alias(
        Path::new(env!("CARGO_BIN_EXE_verify-contract-fixture")),
        &programs,
        "claude",
    );
    let mut caller = Caller(Vec::new());
    let result = claude::review(Review {
        model: &"fixture-model".parse().unwrap(), reasoning: None, cache_key: "opaque-ticket-fixture",
        system: "Use the supplied tool.".to_owned(), prompt: "Look up ticket 47.".to_owned(),
        tools: serde_json::from_value(json!([{
            "name":"opaque_lookup","description":"Resolve the caller's opaque ticket",
            "parameters":{"type":"object","required":["ticket"],"properties":{"ticket":{"type":"integer"}}},
        }])).unwrap(),
        red_at: None,
        limits: Limits { timeout: WATCHDOG, deadline: tokio::time::Instant::now() + WATCHDOG,
            max_tokens: None, max_tool_calls: Some(1) },
        cancellation: &CancellationToken::new(),
    }, claude::Host {
        environment: [("PATH".into(), programs.into_os_string())].into(),
        temporary_parent: &root,
        workspace: None,
        is_project: |_| Ok(false),
    }, &mut caller).await.unwrap();
    assert!(
        result.verdict == Verdict::Green,
        "VE-TOOLS-FROM-ENGINE: the supplied tool suffices to complete the eval"
    );
    assert_eq!(
        caller.0,
        [("opaque_lookup".to_owned(), json!({"ticket":47}))],
        "VE-TOOLS-FROM-ENGINE: the harness passes the requested name and arguments to the caller"
    );
}
