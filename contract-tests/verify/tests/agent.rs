use crate::support::{
    Host, Project, WATCHDOG, artifact, checked_output, json_output, platform,
    provider::{Provider, call, message},
    runtime, verify_session_events,
};
use artifactize_core::{
    config, inspect,
    project::{VerifyOptions, selection::Selection},
    runs,
    types::{FailureCode, RequestStatus},
};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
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
// A valid provider reply whose *text* resembles both foreign envelopes. It
// must be stored as Verify message text, not promoted to either record type.
const INVALID_VERDICT: &str = concat!(
    r#"{"kind":"message","role":"assistant","content":"foreign Chat turn"}"#,
    "\n",
    r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"foreign-acp","update":{"sessionUpdate":"agent_message_chunk"}}}"#,
);
const FOLLOW_UP: &str = "This answer belongs to the saved Verify review.";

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
async fn mcp_profile_variables_choose_only_the_runs_profiles_and_preserve_reuse() {
    let project = Project::new();
    agent_project(&project, "offline", 1);
    fs::write(
        project.repo.join(".artifactize/profiles.artfprofiles"),
        r#"profile reviewer : agent = match REVIEW_TIER {
          default => { backend = "offline", model = "default-model" },
          cheap => { backend = "offline", model = "cheap-model" },
          heavy => { backend = "offline", model = "heavy-model" },
        }"#,
    )
    .unwrap();
    project.declare(&format!(
        "{DECLARATION}{}",
        artifact("runtime", &runtime("env", "profile-env"))
    ));
    let provider = Provider::start(vec![message(r#"{"issues":[]}"#)]).await;
    register(&project, "offline", &provider);
    let mut command = project.command();
    command.env("REVIEW_TIER", "heavy");
    let host = Host::start(command, false, None).await;
    let scope = json!({"kind":"all"});
    for variables in [
        json!({"OTHER":"cheap"}),
        json!({"REVIEW_TIER":"not-a-branch"}),
    ] {
        let rejected = host
            .result(
                "verify",
                json!({"scope":scope,"profile_variables":variables}),
            )
            .await;
        assert_eq!(
            rejected.is_error,
            Some(true),
            "VE-RUN-PROFILES: reject undeclared inputs"
        );
    }
    assert_eq!(
        host.read("VE-RUN-PROFILES", "run_list", json!({})).await,
        json!([])
    );

    let cheap = json!({"scope":scope,"request_key":"cheap-attempt","profile_variables":{"REVIEW_TIER":"cheap"}});
    let accepted = host
        .tool("MCP-RETRY / VE-RUN-PROFILES", "verify", cheap.clone())
        .await;
    let run = accepted["run"].as_str().unwrap();
    assert_eq!(host.tool("MCP-RETRY", "verify", cheap).await["run"], run);
    let conflict = host.result("verify", json!({"scope":scope,"request_key":"cheap-attempt","profile_variables":{"REVIEW_TIER":"heavy"}})).await;
    assert_eq!(
        conflict.is_error,
        Some(true),
        "MCP-RETRY: different overrides differ for a retry"
    );
    let summary = host
        .read(
            "MCP-WAIT-FOR-ACTION",
            "run_show",
            json!({"run":run,"wait_for_action":true}),
        )
        .await;
    assert_eq!(
        summary["state"], "green",
        "the runtime eval still saw the original environment"
    );
    assert_eq!(summary["profile_variables"], json!({"REVIEW_TIER":"cheap"}));
    assert_eq!(
        provider.requests()[0]["model"],
        "cheap-model",
        "VE-RUN-PROFILES: the worker used the Run snapshot"
    );
    let shown = project.json("VE-RUN-PROFILES", &["run", "show", run, "--json"]);
    assert_eq!(
        shown["definitions"]["environment"],
        json!({"REVIEW_TIER":"cheap"})
    );

    for (arguments, value, model) in [
        (json!({"scope":scope}), json!("heavy"), "heavy-model"),
        (
            json!({"scope":scope,"profile_variables":{"REVIEW_TIER":null}}),
            Value::Null,
            "default-model",
        ),
    ] {
        let accepted = host.tool("VE-RUN-PROFILES", "verify", arguments).await;
        let run = &accepted["run"];
        let summary = host
            .read(
                "VE-RUN-PROFILES",
                "run_show",
                json!({"run":run,"wait_for_action":true}),
            )
            .await;
        assert_eq!(summary["state"], "green");
        let full = host
            .read("VE-RUN-PROFILES", "run_show", json!({"run":run}))
            .await;
        assert_eq!(
            full["definitions"]["environment"],
            json!({"REVIEW_TIER":value})
        );
        let request = full["requests"]
            .as_array()
            .unwrap()
            .iter()
            .find(|request| request["evalId"] == "app/review")
            .unwrap();
        assert_eq!(request["requestedProfile"]["model"], model);
        assert_eq!(request["profile"]["model"], "cheap-model");
        assert_eq!(request["source"]["kind"], "cache");
    }
    assert_eq!(
        provider.requests().len(),
        1,
        "VE-RUN-PROFILES: changing tiers alone retains reuse"
    );
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scoped_agent_tools_verdict_repair_sessions_and_cli_mcp_parity() {
    let project = Project::new();
    agent_project(&project, "offline", 3);
    let provider = Provider::start(vec![
        call("one"),
        message(INVALID_VERDICT),
        message(r#"{"issues":[]}"#),
        message(FOLLOW_UP),
        message(r#"{"issues":[]}"#),
    ])
    .await;
    register(&project, "offline", &provider);
    // The direct library calls use the process environment, so the CLI and MCP probes
    // must use the same remote override instead of Project's default `off`.
    let remote_setting = artifactize_core::platform::environment::var("ARTIFACTIZE_REMOTE");
    let command = || {
        let mut command = project.command();
        command.env(
            "ARTIFACTIZE_REMOTE",
            remote_setting.as_deref().unwrap_or_default(),
        );
        command
    };
    let host = Host::start(command(), false, None).await;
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
    let session = read_verify_session(&project, &host, id).await;
    assert_agent_session(&session, run, id);
    let sent = project.json(
        "VE-UNCHANGED",
        &["session", "send", id, "What did you review?", "--json"],
    );
    assert_eq!(sent["answer"], FOLLOW_UP);
    let followed = read_verify_session(&project, &host, id).await;
    let followed_events = followed["events"].as_array().unwrap();
    assert!(
        followed_events
            .iter()
            .any(|event| event["kind"] == "send" && event["text"] == "What did you review?"),
        "VE-OWN-RECORDS: follow-up is a Verify send event"
    );
    assert_eq!(followed_events.last().unwrap()["kind"], "answer");
    assert_eq!(followed_events.last().unwrap()["text"], FOLLOW_UP);
    let summary = project.json("CLI-JSON", &["session", "show", id, "--summary", "--json"]);
    assert_eq!(
        summary["followUps"], 1,
        "VE-UNCHANGED: summary counts the saved follow-up"
    );
    assert_eq!(
        host.read(
            "MCP-VERIFY-TOOLS",
            "session_show",
            json!({"reference":id,"summary":true})
        )
        .await,
        summary,
        "CLI-JSON: session summary matches CLI JSON"
    );
    let selector = id.parse().unwrap();
    assert_eq!(
        serde_json::to_value(
            inspect::session_show(&project.state, &selector, true)
                .await
                .unwrap()
        )
        .unwrap(),
        summary,
        "LIB-ONE-RESULT: library returns the same summary"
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
            "config_tips",
            json!({"artifact":"app"}),
            vec!["config", "tips", "app"],
        ),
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
        let output = checked_output(command().args(&cli));
        let code = if tool == "remote_status" { 1 } else { 0 };
        assert_eq!(
            output.status.code(),
            Some(code),
            "CLI-JSON / CLI-RELEASED: {tool} prints JSON even if signed out or disabled: {output:?}"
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
            "config_tips" => assert_eq!(
                actual[0]["artifact"], "app",
                "CLI-RELEASED: tips identify the named Artifact"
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
            "remote_status" => {
                if remote_setting.as_deref() == Some(std::ffi::OsStr::new("off")) {
                    assert_eq!(actual, json!({"configured":false}));
                } else {
                    assert_eq!(actual["configured"], true);
                    assert_eq!(actual["tokenSource"], "none");
                    assert_eq!(actual["reachable"], false);
                    assert_eq!(actual["identity"], Value::Null);
                }
            }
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
        5,
        "VE-TOOLS-FROM-ENGINE: contrast with a new Agent turn from a changed declaration"
    );
    assert!(
        calls[4]["tools"]
            .as_array()
            .is_none_or(|tools| tools.iter().all(|tool| tool["name"] != "contract_read_app")),
        "VE-TOOLS-FROM-ENGINE: a toolset declared elsewhere is not injected into an eval that does not compose it"
    );
}

async fn read_verify_session(project: &Project, host: &Host, request: &str) -> Value {
    let cli = project.json("VE-OWN-RECORDS", &["session", "show", request, "--json"]);
    let mcp = host
        .read(
            "VE-OWN-RECORDS / MCP-VERIFY-TOOLS",
            "session_show",
            json!({"reference": request}),
        )
        .await;
    let selector = request
        .parse()
        .expect("VE-OWN-RECORDS: reference names the review request");
    let shown = inspect::session_show(&project.state, &selector, false)
        .await
        .expect("VE-OWN-RECORDS: library can read the saved review events");
    let library = serde_json::to_value(shown).expect("VE-OWN-RECORDS: library events are JSON");
    verify_session_events(&cli, "CLI");
    verify_session_events(&mcp, "MCP");
    verify_session_events(&library, "library");
    assert_eq!(
        mcp, cli,
        "CLI-JSON / MCP-VERIFY-TOOLS: session_show matches CLI JSON"
    );
    assert_eq!(
        library, cli,
        "LIB-ONE-RESULT: library returns the same complete session_show result"
    );

    // The CLI publishes this file as part of the result. Compare its actual JSONL
    // so a decoder that silently drops foreign records on all three surfaces fails.
    let path = cli["file"]
        .as_str()
        .expect("VE-OWN-RECORDS: CLI exposes the saved transcript path");
    let path = artifactize_core::platform::absolute_folder(path)
        .expect("decode the published session path on this platform");
    let saved: Vec<Value> = fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        json!(saved),
        cli["events"],
        "VE-OWN-RECORDS: inspection exposes the actual saved records without filtering"
    );
    cli
}

fn assert_agent_session(session: &Value, run: &str, request: &str) {
    let events = session["events"].as_array().unwrap();
    let header = &events[0];
    assert_eq!(
        header["kind"], "review",
        "VE-OWN-RECORDS: record starts with a Verify review event"
    );
    assert_eq!(
        header["runId"], run,
        "VE-OWN-RECORDS: the header belongs to the Verify Run"
    );
    assert_eq!(
        header["requestId"], request,
        "VE-OWN-RECORDS: the header belongs to the review request"
    );
    assert!(
        header["tools"]
            .as_array()
            .is_some_and(|tools| tools.iter().any(|tool| tool["name"] == "contract_read_app")),
        "VE-OWN-RECORDS: the review header records the offered Verify tool"
    );
    assert!(
        events.iter().any(|event| {
            event["kind"] == "message"
                && event["message"]["role"] == "assistant"
                && event["message"]["content"]
                    .as_array()
                    .is_some_and(|parts| parts.iter().any(|part| part["text"] == INVALID_VERDICT))
        }),
        "VE-OWN-RECORDS: the provider reply is retained inside a Verify message record"
    );
    let end = events.last().unwrap();
    assert_eq!(
        end["kind"], "end",
        "VE-OWN-RECORDS: ends in a Verify verdict event"
    );
    assert_eq!(
        end["result"]["verdict"], "GREEN",
        "VE-OWN-RECORDS: structured Agent outcome is the same Verify result as the Run"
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
        "config_tips" => {
            value!(config::tips::read(repo, Some(&"app".parse().unwrap())).unwrap())
        }
        "run_list" => value!(
            runs::links::list(state, Some(repo), project.executable(), 50, 0)
                .await
                .unwrap()
        ),
        "run_show" => value!(
            runs::links::audit(
                &project.context(),
                &runs::view(&project.context(), &run.parse().unwrap())
                    .await
                    .unwrap(),
                at
            )
            .await
        ),
        "request_list" => value!(
            inspect::request_list(state, Some(&run.parse().unwrap()), Some(repo), at)
                .await
                .unwrap()
        ),
        "request_show" => inspect::request_show(state, &request.parse().unwrap(), at)
            .await
            .unwrap(),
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
const NON_EVAL_BACKEND: &str = "cursor";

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

    // A catalog agent without a reviewer harness is Chat only, even when named as an
    // ordinary agent backend rather than via ACP evaluator syntax.
    fs::remove_file(project.repo.join(".artifactize/profiles.artfprofiles")).unwrap();
    project.declare(&artifact(
        "app",
        &format!(
            r#"eval review : agent(backend = "{ACP_AGENT}", model = "contract-model") = {{
                title = "Check fixture input"
                instruction = "Review the fixture."
            }}"#
        ),
    ));
    check_acp_rejected("an inline Chat-only agent backend", "is Chat only");

    agent_project(&project, ACP_AGENT, 1);
    check_acp_rejected("a Chat-only agent backend in a profile", "is Chat only");
    let refused = run(&["verify", "--all", "--wait", "--json"]);
    assert_eq!(
        refused.status.code(),
        Some(2),
        "VE-BACKENDS-CLOSED: the Chat-only agent is not an eval backend: {refused:?}"
    );
    let provider = Provider::start(Vec::new()).await;
    let add = run(&[
        "provider",
        "add",
        ACP_AGENT,
        "--api",
        "openai-responses",
        "--url",
        &provider.url,
        "--json",
    ]);
    assert!(
        !add.status.success(),
        "VE-BACKENDS-CLOSED: a custom provider cannot take a catalog agent's name: {add:?}"
    );
    assert!(provider.requests().is_empty());
    assert!(
        !marker.exists(),
        "VE-BACKENDS-CLOSED: no seam started the available ACP executable"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_admission_rejects_a_non_eval_backend_as_typed_input() {
    const UNKNOWN: &str = "unregistered-contract-provider";
    let project = Project::new();
    // Unlike a reserved backend, a valid custom name can be declared portably.
    // Whether it can execute is decided by the Run in its own state directory.
    agent_project(&project, UNKNOWN, 1);
    assert_eq!(
        project.json("VE-BACKENDS-CLOSED", &["config", "check", "--json"])["ok"],
        true,
        "VE-BACKENDS-CLOSED: the custom name parses before admission checks its registration"
    );
    let context = project.context();
    let submit = || async {
        let run = runs::start(&context, &Selection::All, &VerifyOptions::default(), None)
            .await
            .expect("VE-BACKENDS-CLOSED: submit the valid project as a Run")
            .run;
        runs::wait(&context, &run, Some(WATCHDOG), CancellationToken::new())
            .await
            .expect("VE-BACKENDS-CLOSED: observe the Run's admission outcome")
    };
    let refused = submit().await;
    assert_eq!(
        refused.state,
        runs::State::Error,
        "VE-BACKENDS-CLOSED: an unregistered backend cannot execute the eval"
    );
    let audit = runs::view(&context, &refused.run).await.unwrap();
    let [request] = audit.requests.as_slice() else {
        panic!("VE-BACKENDS-CLOSED: admission produced one request for the selected eval");
    };
    assert_eq!(
        request.status(),
        RequestStatus::Error,
        "VE-BACKENDS-CLOSED: the selected eval was refused"
    );
    assert_eq!(
        request.error_code(),
        Some(FailureCode::Authentication),
        "VE-BACKENDS-CLOSED: the refusal carries the typed admission error"
    );
    assert!(
        request.error().is_some_and(|error| error.contains(UNKNOWN))
            && request.started_at.is_none()
            && request.execution_id.is_none(),
        "VE-BACKENDS-CLOSED: diagnose the unknown backend before starting or recording any execution: {request:?}"
    );

    let provider = Provider::start(vec![message(r#"{"issues":[]}"#)]).await;
    register(&project, UNKNOWN, &provider);
    assert_eq!(
        submit().await.state,
        runs::State::Green,
        "VE-BACKENDS-CLOSED: the same declaration can execute once the backend is registered"
    );
    assert_eq!(
        provider.requests().len(),
        1,
        "VE-BACKENDS-CLOSED: the newly registered backend was actually invoked"
    );
}

#[tokio::test]
async fn cli_native_eval_invokes_its_declared_tool() {
    let project = Project::new();
    agent_project(&project, "claude-agent", 1);
    let programs = project.repo.parent().unwrap().join("bin");
    fs::create_dir(&programs).unwrap();
    platform::program_alias(
        Path::new(env!("CARGO_BIN_EXE_verify-contract-fixture")),
        &programs,
        "claude",
    );

    // The offline executable returns a verdict only after receiving and calling the
    // declared tool and seeing the contents of the project's scoped file.
    let output = checked_output(
        project
            .command()
            .env("PATH", programs)
            .args(["verify", "--all", "--wait", "--json"]),
    );
    assert!(
        output.status.success(),
        "VE-TOOLS-FROM-ENGINE: the native eval completed using the declared tool: {output:?}"
    );
    let run = json_output(&output);
    assert_eq!(run["status"], "GREEN");
    let host = Host::start(project.command(), false, None).await;
    let request = run["requests"][0]["id"].as_str().unwrap();
    let session = read_verify_session(&project, &host, request).await;
    assert_eq!(
        session["events"][0]["runId"], run["id"],
        "VE-OWN-RECORDS: native review records belong to the Verify Run"
    );
    assert_eq!(
        session["events"].as_array().unwrap().last().unwrap()["result"]["verdict"],
        "GREEN"
    );
    host.close().await;
}

/// A project whose reviews run through the offline Antigravity CLI.
struct Antigravity {
    project: Project,
    programs: PathBuf,
    store: PathBuf,
}

/// Where the CLI keeps its transcripts, in the home directory.
const TRANSCRIPTS: &str = ".gemini/antigravity-cli/brain";
const OTHER_CONVERSATION: &str = "4cb9f585-6087-403c-ac4e-bb49b64d9d0c";

/// More than the CLI passes on in one tool result, and in one message.
const LONG_LINES: usize = 2000;

impl Antigravity {
    fn new() -> Self {
        let project = Project::new();
        // Four runs of the declared tool read the long file; reading parts is not a run.
        agent_project(&project, "antigravity", 4);
        let outside = project.repo.parent().unwrap();
        let (programs, store) = (outside.join("bin"), outside.join("agy-store"));
        fs::create_dir(&programs).unwrap();
        // Another conversation's transcript, which is none of a review's business.
        fs::create_dir_all(
            store
                .join("home")
                .join(TRANSCRIPTS)
                .join(OTHER_CONVERSATION),
        )
        .unwrap();
        platform::program_alias(
            Path::new(env!("CARGO_BIN_EXE_verify-contract-fixture")),
            &programs,
            "agy",
        );
        Self {
            project,
            programs,
            store,
        }
    }

    fn command(&self, scenario: &str) -> Command {
        let mut command = self.project.command();
        command
            .env("PATH", &self.programs)
            .env("HOME", self.store.join("home"))
            .env("USERPROFILE", self.store.join("home"))
            .env("GEMINI_API_KEY", "never-used")
            .env("CONTRACT_AGY_STORE", &self.store)
            .env("CONTRACT_AGY_SCENARIO", scenario);
        command
    }

    /// The one request of a review that goes as `scenario` says.
    fn review(&self, scenario: &str) -> Value {
        let output = checked_output(
            self.command(scenario)
                .args(["verify", "--all", "--force", "--wait", "--json"]),
        );
        let run = json_output(&output);
        run["requests"][0].clone()
    }

    fn assert_deleted(&self, scenario: &str) {
        assert_eq!(
            fs::read_dir(self.store.join("conversations"))
                .unwrap()
                .count(),
            0,
            "VE-ANTIGRAVITY-WHOLE: a review that ends as {scenario:?} leaves no conversation"
        );
        let transcripts: Vec<_> = fs::read_dir(self.store.join("home").join(TRANSCRIPTS))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(
            transcripts,
            [OTHER_CONVERSATION],
            "VE-ANTIGRAVITY-WHOLE: {scenario:?} removes its own transcript and no other"
        );
    }
}

#[tokio::test]
async fn antigravity_reads_a_long_result_whole_and_its_follow_up_the_whole_review() {
    let review = Antigravity::new();
    let content: String = (0..LONG_LINES)
        .map(|line| format!("line {line}: 근거 {}\n", "evidence ".repeat(8)))
        .collect();
    fs::write(review.project.repo.join("target/content.txt"), &content).unwrap();

    let request = review.review("complete");
    assert_eq!(
        request["status"], "GREEN",
        "VE-ANTIGRAVITY-WHOLE: {request}"
    );
    assert_eq!(
        fs::read_to_string(review.store.join("seen")).unwrap(),
        content,
        "VE-ANTIGRAVITY-WHOLE: the model gets every byte of a long tool result, in order"
    );
    assert_eq!(
        request["usage"][0]["usage"]["inputTokens"], 1100,
        "VE-OWN-RECORDS: input tokens include those read from the provider's cache"
    );
    review.assert_deleted("complete");

    let id = request["id"].as_str().unwrap();
    let output = checked_output(review.command("complete").args([
        "session",
        "send",
        id,
        "What did you read?",
        "--json",
    ]));
    assert_eq!(
        json_output(&output)["answer"],
        "I read it all.",
        "{output:?}"
    );
    let evidence = fs::read_to_string(review.store.join("evidence")).unwrap();
    for line in [0, LONG_LINES / 2, LONG_LINES - 1] {
        assert!(
            evidence.contains(&format!("line {line}: 근거")),
            "VE-ANTIGRAVITY-WHOLE: a follow-up reaches line {line} of the saved review"
        );
    }
    review.assert_deleted("follow-up");
}

#[tokio::test]
async fn an_antigravity_verdict_counts_only_once_every_part_was_delivered() {
    let review = Antigravity::new();
    let content: String = (0..500)
        .map(|line| format!("line {line}: {}\n", "evidence ".repeat(8)))
        .collect();
    fs::write(review.project.repo.join("target/content.txt"), &content).unwrap();

    let request = review.review("hasty");
    assert_eq!(
        (
            &request["status"],
            &request["result"]["issues"][0]["reason"]
        ),
        (&json!("RED"), &json!("Found in the last part.")),
        "VE-ANTIGRAVITY-WHOLE: the verdict on the whole result is recorded: {request}"
    );
    assert_eq!(
        fs::read_to_string(review.store.join("seen")).unwrap(),
        content,
        "VE-ANTIGRAVITY-WHOLE: the model gets what it left unread"
    );
    let host = Host::start(review.project.command(), false, None).await;
    let id = request["id"].as_str().unwrap();
    let session = read_verify_session(&review.project, &host, id).await;
    assert!(
        session.to_string().contains("line 499: "),
        "VE-OWN-RECORDS: the saved conversation shows what was delivered"
    );
    host.close().await;
    review.assert_deleted("hasty");
}

#[test]
fn an_antigravity_transcript_behind_a_link_is_left_alone_and_the_verdict_stands() {
    let review = Antigravity::new();
    let transcripts = review.store.join("home").join(TRANSCRIPTS);
    let elsewhere = review.store.join("elsewhere");
    fs::rename(&transcripts, &elsewhere).unwrap();
    platform::folder_link(&elsewhere, &transcripts);
    assert_eq!(review.review("complete")["status"], "GREEN");
    assert_eq!(
        fs::read_dir(&elsewhere).unwrap().count(),
        2,
        "VE-ANTIGRAVITY-WHOLE: only the CLI's own directory layout is touched"
    );
}

#[test]
fn antigravity_reviews_on_missing_evidence_fail_and_leave_no_conversation() {
    let review = Antigravity::new();
    for (scenario, code, reason) in [
        ("unconnected", "PROVIDER_ERROR", "did not connect"),
        ("unstructured", "INVALID_RESULT", "structured verdict"),
        ("cut", "PROVIDER_ERROR", "cut the result"),
        ("compacted", "PROVIDER_ERROR", "summarized the conversation"),
        ("quota", "QUOTA", "Resets in 3h."),
    ] {
        let request = review.review(scenario);
        assert_eq!(
            (&request["status"], &request["errorCode"]),
            (&json!("ERROR"), &json!(code)),
            "VE-ANTIGRAVITY-WHOLE: {scenario}: {request}"
        );
        assert!(
            request["error"]
                .as_str()
                .is_some_and(|error| error.contains(reason)),
            "VE-ANTIGRAVITY-WHOLE: {scenario} says why: {request}"
        );
        review.assert_deleted(scenario);
    }
}

#[tokio::test]
async fn cancelling_an_antigravity_review_stops_it_and_deletes_its_conversation() {
    // During the review, and before the CLI has named the conversation it saved.
    for scenario in ["hang", "slow-start"] {
        cancel_antigravity(scenario).await;
    }
}

async fn cancel_antigravity(scenario: &str) {
    let review = Antigravity::new();
    let output = checked_output(review.command(scenario).args(["verify", "--all", "--json"]));
    let run = json_output(&output)["run"].as_str().unwrap().to_owned();
    let ready = review.store.join("ready");
    tokio::time::timeout(WATCHDOG, async {
        while !ready.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the CLI runs the review");
    review
        .project
        .json("VE-ANTIGRAVITY-WHOLE", &["run", "cancel", &run]);
    fs::write(review.store.join("cancelled"), "").unwrap();
    let settled = runs::wait(
        &review.project.context(),
        &run.parse().unwrap(),
        Some(WATCHDOG),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(settled.state, runs::State::Cancelled);
    review.assert_deleted(scenario);
}
