//! The `codex` backend end to end against a fake Codex endpoint and sign-in server.

#[path = "support/order.rs"]
mod order;
#[path = "support/run.rs"]
mod owned_run;

#[path = "../../artifactize-core/tests/support/mod.rs"]
mod support;
use support::runs::RecordOutput;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use serde_json::{Value, json};
use support::{FakeProvider, Reply, Request, codex, openai};

// Provider diagnostics are clipped to this public display bound only after secret checks.
const DIAGNOSTIC_CHARS: usize = 4096;

struct Project {
    root: owned_run::Root,
    repo: PathBuf,
    state: PathBuf,
}

impl Project {
    /// One `spec` Artifact with a built-in `read` tool, a content fingerprint (so its
    /// review has a reuse key) and a `codex` Agent eval.
    fn new() -> Self {
        let root = owned_run::Root::from(support::os::tempdir());
        let repo = root.path().join("repo");
        fs::create_dir_all(repo.join("spec")).unwrap();
        fs::write(
            support::declaration::source_path(repo.join("spec/spec.md")),
            "R1: the spec covers R1.\n",
        )
        .unwrap();
        let profile = json!({
            "kind":"agent",
            "backend":"codex",
            "model":"gpt-6-luna",
            "reasoning":"max",
            "max_tool_calls":2,
        });
        support::declaration::write(
            &(repo),
            repo.join("spec/index.artf"),
            json!({"name":"spec","views":{"agent_tools":{"read":{"builtin":"read"}}},
                "fingerprint":{},
                "evals":[{"id":"review","title":"Review","profile":profile,
                    "payload":{"instruction":"Review {spec}."}}]})
            .to_string(),
        )
        .unwrap();
        let state = root.path().join("state");
        root.track(&state, &repo);
        Self { state, repo, root }
    }

    fn profile(&self, profile: Value) {
        let path = self.repo.join("spec/index.artf");
        let mut declaration: Value =
            support::declaration::read(support::declaration::read_file(&path).unwrap()).unwrap();
        declaration["evals"][0]["profile"] = profile;
        support::declaration::write(&(self.repo), path, declaration.to_string()).unwrap();
    }

    /// The Codex CLI's store in this project's own Codex home.
    fn credentials(&self) -> PathBuf {
        self.root.path().join("codex-home").join("auth.json")
    }

    /// The Codex CLI's sign-in, as `codex login` saves it.
    fn sign_in(&self, access: &str) {
        let home = self.credentials().parent().unwrap().to_path_buf();
        support::os::create_private_dir_all(&home);
        let store = json!({
            "OPENAI_API_KEY":null,
            "tokens":{
                "id_token":"id",
                "access_token":access,
                "refresh_token":"stored-refresh",
                "account_id":"account-1",
            },
            "last_refresh":"2026-10-01T00:00:00Z",
        });
        let _ = support::declaration::remove_file(self.credentials());
        support::os::write_private_file(&self.credentials(), store.to_string());
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(support::os::cli());
        command
            .arg("--repo")
            .arg(&self.repo)
            .arg("--state-dir")
            .arg(&self.state)
            .args(args)
            .arg("--json")
            .env("ARTIFACTIZE_REMOTE", "off")
            .env("CODEX_HOME", self.credentials().parent().unwrap())
            .env_remove("ARTIFACTIZE_CODEX_BASE_URL")
            .env_remove("ARTIFACTIZE_CODEX_AUTH_URL");
        command
    }

    fn against(&self, provider: &FakeProvider, args: &[&str]) -> Command {
        let mut command = self.command(args);
        command
            .env("ARTIFACTIZE_CODEX_BASE_URL", provider.codex_base())
            .env("ARTIFACTIZE_CODEX_AUTH_URL", &provider.url);
        command
    }
}

fn parsed(output: Output, code: i32) -> Value {
    assert_eq!(
        output.status.code(),
        Some(code),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn replayed(request: &Request) -> bool {
    request.body["input"].as_array().is_some_and(|input| {
        input
            .iter()
            .any(|item| item["type"] == "function_call_output")
    })
}

/// Read `spec.md` once, then pass.
fn reviewer(request: &Request) -> Reply {
    match request.path.as_str() {
        "/backend-api/codex/responses" if replayed(request) => codex::completed(
            request,
            vec![openai::message(r#"{"issues":[]}"#)],
            openai::usage(40, 8),
        ),
        "/backend-api/codex/responses" => codex::completed(
            request,
            vec![openai::function_call(
                "call_1",
                "spec-tools_read_spec",
                &json!({"path":"spec.md"}),
            )],
            openai::usage(30, 5),
        ),
        "/oauth/token" => codex::tokens(
            &codex::jwt("account-1", codex::VALID_EXPIRY),
            "rotated-refresh",
        ),
        path => Reply::Json(
            404,
            json!({"error":{"message":format!("unexpected {path}")}}),
        ),
    }
}

fn form(request: &Request) -> Vec<(String, String)> {
    url::form_urlencoded::parse(request.body.as_str().unwrap().as_bytes())
        .into_owned()
        .collect()
}

#[test]
fn a_review_calls_tools_with_codex_headers_and_exact_max_reasoning() {
    let project = Project::new();
    let access = codex::jwt("account-1", codex::VALID_EXPIRY);
    project.sign_in(&access);
    let provider = FakeProvider::start(reviewer);
    let run = parsed(
        project
            .against(&provider, &["verify", "--wait", "--all"])
            .record_output()
            .unwrap(),
        0,
    );
    let review = &run["requests"][0];
    assert_eq!(review["status"], "GREEN", "{run}");
    // The review's tool calls live in its saved session, not in the request.
    assert!(review.get("toolCalls").is_none());
    let attempts = review["usage"].as_array().unwrap();
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[1]["usage"]["inputTokens"], 40);

    let calls = provider.requests();
    assert_eq!(calls.len(), 2, "no refresh while the token is fresh");
    for call in &calls {
        assert_eq!(
            (call.method.as_str(), call.path.as_str()),
            ("POST", "/backend-api/codex/responses")
        );
        let headers = &call.headers;
        assert_eq!(headers["authorization"], format!("Bearer {access}"));
        assert_eq!(headers["chatgpt-account-id"], "account-1");
        assert_eq!(headers["originator"], "artifactize");
        assert_eq!(headers["openai-beta"], "responses=experimental");
        assert_eq!(headers["accept"], "text/event-stream");
        assert!(headers["user-agent"].starts_with("artifactize/"));
        // The review's session keys the prompt cache; rig's per-request `session_id` is off.
        assert_eq!(headers["session-id"], review["sessionId"].as_str().unwrap());
        assert!(!headers.contains_key("session_id"));
        let body = &call.body;
        assert_eq!(body["prompt_cache_key"], review["sessionId"]);
        assert_eq!(body["model"], "gpt-6-luna");
        assert_eq!(body["reasoning"], json!({"effort":"max","summary":"auto"}));
        assert_eq!(body["store"], false);
        assert_eq!(body["stream"], true);
        assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["name"], "spec-tools_read_spec");
        let instructions = body["instructions"].as_str().unwrap();
        assert!(instructions.starts_with("You are an artifactize evaluator."));
        assert_eq!(body["text"]["format"]["type"], "json_schema");
        assert_eq!(body["text"]["format"]["strict"], true);
        let schema = &body["text"]["format"]["schema"];
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["required"], json!(["issues"]));
        assert!(schema.get("anyOf").is_none());
        assert!(instructions.contains(
            "If a person later asks a follow-up question about this review, answer that question in plain text instead"
        ));
        assert!(!instructions.contains("You are ChatGPT"));
        for absent in ["temperature", "max_output_tokens", "metadata"] {
            assert!(body.get(absent).is_none(), "{absent}: {body}");
        }
    }
    let output = calls[1].body["input"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "function_call_output")
        .unwrap();
    assert_eq!(output["call_id"], "call_1");
    assert!(output.to_string().contains("the spec covers R1"));
}

#[test]
fn an_expired_sign_in_is_refreshed_and_rotated_before_the_review() {
    let project = Project::new();
    project.sign_in(&codex::jwt("account-1", codex::EXPIRED));
    let provider = FakeProvider::start(reviewer);
    let run = parsed(
        project
            .against(&provider, &["verify", "--wait", "--all"])
            .record_output()
            .unwrap(),
        0,
    );
    assert_eq!(run["requests"][0]["status"], "GREEN", "{run}");
    let calls = provider.requests();
    let paths: Vec<_> = calls.iter().map(|call| call.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/oauth/token",
            "/backend-api/codex/responses",
            "/backend-api/codex/responses"
        ]
    );
    assert_eq!(
        form(&calls[0]),
        [
            ("grant_type".to_owned(), "refresh_token".to_owned()),
            ("refresh_token".to_owned(), "stored-refresh".to_owned()),
            (
                "client_id".to_owned(),
                "app_EMoamEEZ73f0CkXaXp7hrann".to_owned()
            ),
        ]
    );
    // The refresh is written back to the Codex CLI's store, which keeps its other fields.
    let saved: Value =
        serde_json::from_slice(&support::declaration::read_file(project.credentials()).unwrap())
            .unwrap();
    let issued = codex::jwt("account-1", codex::VALID_EXPIRY);
    assert_eq!(saved["tokens"]["refresh_token"], "rotated-refresh");
    assert_eq!(saved["tokens"]["access_token"], issued);
    assert_eq!(saved["tokens"]["account_id"], "account-1");
    assert!(saved["OPENAI_API_KEY"].is_null());
    for call in &calls[1..] {
        assert_eq!(call.headers["authorization"], format!("Bearer {issued}"));
    }
    assert!(support::os::private_file(&project.credentials()));
}

fn failed(project: &Project, provider: &FakeProvider) -> Value {
    let run = parsed(
        project
            .against(provider, &["verify", "--wait", "--all"])
            .record_output()
            .unwrap(),
        2,
    );
    let request = run["requests"][0].clone();
    assert_eq!(request["status"], "ERROR", "{run}");
    request
}

#[test]
fn provider_errors_explain_themselves_and_permanent_ones_are_not_retried() {
    let project = Project::new();
    project.sign_in(&codex::jwt("account-1", codex::VALID_EXPIRY));

    let expired = FakeProvider::start(|_| {
        Reply::Json(
            401,
            json!({
                "error":{"message":"Your authentication token has expired.","code":"token_expired"},
            }),
        )
    });
    let request = failed(&project, &expired);
    let error = request["error"].as_str().unwrap();
    assert!(
        error.starts_with("token_expired: Your authentication token has expired. (HTTP 401)"),
        "{error}"
    );
    assert!(error.contains("`codex login`"), "{error}");
    assert_eq!(request["usage"].as_array().unwrap().len(), 1);
    assert_eq!(expired.requests().len(), 1);

    let resets = codex::EXPIRED;
    let limited = FakeProvider::start(move |_| {
        Reply::Json(
            429,
            json!({
                "error":{
                    "type":"usage_limit_reached",
                    "message":"The usage limit has been reached",
                    "plan_type":"plus",
                    "resets_at":resets,
                },
            }),
        )
    });
    let request = failed(&project, &limited);
    let error = request["error"].as_str().unwrap();
    // A fixed past reset yields zero; future-reset rounding uses injected unit clocks.
    assert!(
        error.contains("You have hit your ChatGPT usage limit (plus plan). Try again in ~0 min."),
        "{error}"
    );
    assert_eq!(limited.requests().len(), 1);

    let broken = FakeProvider::start(|_| {
        codex::stream(vec![
            json!({
                "type":"response.created",
                "sequence_number":0,
                "response":{
                    "id":"resp_1",
                    "object":"response",
                    "created_at":1,
                    "model":"gpt-6-luna",
                    "status":"in_progress",
                    "output":[],
                },
            }),
            json!({
                "type":"response.failed",
                "sequence_number":1,
                "response":{
                    "id":"resp_1",
                    "object":"response",
                    "created_at":1,
                    "model":"gpt-6-luna",
                    "status":"failed",
                    "output":[],
                    "error":{"code":"invalid_prompt","message":"The prompt was rejected."},
                },
            }),
        ])
    });
    let error = failed(&project, &broken)["error"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(error.contains("The prompt was rejected."), "{error}");

    support::declaration::remove_file(project.credentials()).unwrap();
    let unused = FakeProvider::script(Vec::new());
    let error = failed(&project, &unused)["error"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        error.starts_with("Codex is not signed in; run `codex login`"),
        "{error}"
    );
    assert!(unused.requests().is_empty());
}

#[test]
fn models_lists_the_accounts_picker_models_in_server_order() {
    let project = Project::new();
    project.sign_in(&codex::jwt("account-1", codex::VALID_EXPIRY));
    let provider = FakeProvider::start(|_| {
        Reply::Json(
            200,
            json!({
                "models":[
                    {
                        "slug":"gpt-6-luna",
                        "display_name":"GPT-6 Luna",
                        "visibility":"list",
                        "supported_in_api":true,
                        "supported_reasoning_levels":[{"effort":"low"}, {"effort":"high"}],
                        "default_reasoning_level":"low",
                    },
                    {"slug":"internal","display_name":"Internal","visibility":"hide"},
                    {"slug":"gpt-6.1-sol","display_name":"GPT-6.1 Sol","visibility":"list"},
                ],
            }),
        )
    });
    let listing = parsed(
        project
            .against(&provider, &["models", "codex"])
            .record_output()
            .unwrap(),
        0,
    );
    assert_eq!(
        listing,
        json!({"backend":"codex","models":[
            {"slug":"gpt-6-luna","display_name":"GPT-6 Luna","efforts":["low","high"],"default_effort":"low"},
            {"slug":"gpt-6.1-sol","display_name":"GPT-6.1 Sol","efforts":[],"default_effort":null},
        ]})
    );
    let call = &provider.requests()[0];
    assert_eq!(
        (call.method.as_str(), call.path.as_str()),
        ("GET", "/backend-api/codex/models?client_version=0.169.0")
    );
    assert_eq!(call.headers["chatgpt-account-id"], "account-1");
    assert_eq!(call.headers["originator"], "artifactize");
    assert!(call.headers["authorization"].starts_with("Bearer "));

    support::declaration::remove_file(project.credentials()).unwrap();
    let failure = parsed(
        project
            .against(&provider, &["models", "codex"])
            .record_output()
            .unwrap(),
        2,
    );
    assert!(failure["error"].as_str().unwrap().contains("`codex login`"));
}

fn check(report: &Value) -> &Value {
    let checks = report["checks"].as_array().unwrap();
    checks
        .iter()
        .find(|check| check["name"] == "codex")
        .unwrap()
}

#[test]
fn doctor_reports_the_sign_in_offline() {
    let project = Project::new();
    let doctor = |command: &mut Command, code| parsed(command.record_output().unwrap(), code);
    let report = doctor(&mut project.command(&["doctor"]), 0);
    assert_eq!(check(&report)["status"], "WARN");
    assert_eq!(check(&report)["details"]["source"], "none");

    // An expired access token still signs in while its refresh token can renew it.
    project.sign_in(&codex::jwt("account-1", codex::EXPIRED));
    let report = doctor(&mut project.command(&["doctor"]), 0);
    assert_eq!(check(&report)["status"], "PASS");
    assert_eq!(check(&report)["details"]["source"], "file");
    assert_eq!(check(&report)["details"]["expired"], false);
    assert!(!report.to_string().contains("stored-refresh"));

    let report = doctor(
        project
            .command(&["doctor"])
            .env(
                "ARTIFACTIZE_CODEX_BASE_URL",
                "http://127.0.0.1:9/backend-api/codex/",
            )
            .env("ARTIFACTIZE_CODEX_AUTH_URL", "http://localhost:9"),
        0,
    );
    let entry = check(&report);
    assert_eq!(entry["status"], "WARN");
    assert_eq!(
        entry["details"]["testEndpoint"],
        "http://127.0.0.1:9/backend-api/codex"
    );
    assert_eq!(entry["details"]["testAuthEndpoint"], "http://localhost:9");

    let report = doctor(
        project
            .command(&["doctor"])
            .env("ARTIFACTIZE_CODEX_AUTH_URL", "https://auth.openai.com"),
        1,
    );
    assert_eq!(check(&report)["status"], "FAIL");
}

#[test]
fn the_sign_in_test_endpoint_guards_the_review_store() {
    let project = Project::new();
    let failure = parsed(
        project
            .command(&["verify", "--wait", "--all"])
            .env("ARTIFACTIZE_CODEX_AUTH_URL", "http://127.0.0.1:9")
            .env("ARTIFACTIZE_REMOTE", "http://127.0.0.1:9/")
            .env("ARTIFACTIZE_REMOTE_TOKEN", "team-token")
            .record_output()
            .unwrap(),
        2,
    );
    assert!(
        failure["error"]
            .as_str()
            .unwrap()
            .contains("ARTIFACTIZE_CODEX_AUTH_URL")
    );
}

#[test]
fn removed_backend_messages_name_codex_without_a_version() {
    let project = Project::new();
    // Profiles are declared once for the project.
    let path = project.repo.join(".artifactize/profiles.artfprofiles");
    let profiles = std::fs::read_to_string(&path)
        .unwrap()
        .replace("backend = \"codex\"", "backend = \"chatgpt\"");
    std::fs::write(&path, profiles).unwrap();
    let failure = parsed(
        project
            .command(&["config", "check"])
            .record_output()
            .unwrap(),
        2,
    );
    let error = failure["error"].as_str().unwrap();
    assert!(
        error.trim_end().ends_with(
            r#"backend "chatgpt" was removed in 0.5.0; use "openai", "anthropic" or "gemini" with an API key, "codex" with the Codex CLI's sign-in, or "claude" with your Claude Code login"#
        ),
        "{error}"
    );
    assert!(!Path::new(&project.state).join("auth").exists());
}

#[test]
fn codex_and_openai_results_for_the_same_key_reuse_each_other() {
    let project = Project::new();
    project.sign_in(&codex::jwt("account-1", codex::VALID_EXPIRY));
    let provider = FakeProvider::start(|request| {
        let pass = vec![openai::message(r#"{"issues":[]}"#)];
        match request.path.as_str() {
            "/backend-api/codex/responses" => codex::completed(request, pass, openai::usage(30, 5)),
            "/v1/responses" => openai::completed(request, pass, openai::usage(20, 4)),
            path => Reply::Json(
                404,
                json!({"error":{"message":format!("unexpected {path}")}}),
            ),
        }
    });
    let verify = |args: &[&str]| {
        let mut command = project.against(&provider, args);
        command
            .env("ARTIFACTIZE_OPENAI_BASE_URL", provider.openai_base())
            .env("OPENAI_API_KEY", "fake-openai-key");
        parsed(command.record_output().unwrap(), 0)
    };
    let codex_options =
        json!({"backend":"codex","model":"gpt-6-luna","reasoning":"max","maxToolCalls":2});
    let openai_profile =
        json!({"kind":"agent","backend":"openai","model":"fake-openai-model","reasoning":"high"});

    // The codex review records its execution options beside the result.
    let first = verify(&["verify", "--wait", "--all"]);
    let produced = &first["requests"][0];
    assert_eq!(produced["status"], "GREEN", "{first}");
    assert_eq!(produced["options"], codex_options);
    let key = produced["key"].as_str().unwrap().to_owned();
    let record = verify(&["cache", "show", &key]);
    assert_eq!(record["options"], codex_options);

    // An openai profile has the same key and reuses the codex result.
    project.profile(openai_profile.clone());
    let second = verify(&["verify", "--wait", "--all"]);
    let reused = &second["requests"][0];
    assert_eq!(second["executionsStarted"], 0);
    assert_eq!(reused["key"], key);
    assert_eq!(reused["executionId"], produced["executionId"]);
    assert_eq!(reused["options"], codex_options);
    assert_eq!(reused["requestedProfile"]["backend"], "openai");
    assert_eq!(provider.requests().len(), 1);

    // A forced openai review adds a newer record, which codex then reuses.
    let forced = verify(&["verify", "--wait", "--all", "--force"]);
    let newer = &forced["requests"][0];
    assert_eq!(forced["executionsStarted"], 1);
    assert_eq!(
        newer["options"],
        json!({"backend":"openai","model":"fake-openai-model","reasoning":"high"})
    );
    assert_eq!(provider.requests()[1].path, "/v1/responses");
    // Latest-result selection follows given fixture times, not execution wall-clock order.
    for (run, completed) in [
        (&first, "2000-01-01T00:00:00.000000000Z"),
        (&forced, "2000-01-02T00:00:00.000000000Z"),
    ] {
        order::completed_at(&project.state, &project.repo, run, completed);
    }
    project.profile(json!({
        "kind":"agent",
        "backend":"codex",
        "model":"gpt-6-luna",
        "reasoning":"max",
        "max_tool_calls":2,
    }));
    let back = verify(&["verify", "--wait", "--all"]);
    assert_eq!(back["executionsStarted"], 0);
    assert_eq!(back["requests"][0]["executionId"], newer["executionId"]);
    assert_eq!(back["requests"][0]["options"]["backend"], "openai");
    assert_eq!(provider.requests().len(), 2);
}

#[test]
fn a_models_error_echoing_the_access_token_withholds_it() {
    let project = Project::new();
    let access = codex::jwt("account-1", codex::VALID_EXPIRY);
    project.sign_in(&access);
    let provider = FakeProvider::start(|request| {
        let header = request
            .headers
            .get("authorization")
            .cloned()
            .unwrap_or_default();
        // Split by a newline, which dropping control characters would rejoin.
        let (head, tail) = header.split_at(header.len() / 2);
        Reply::Json(
            400,
            json!({"error":{"message":format!("Bad header {head}\n{tail}"),"code":"bad_request"}}),
        )
    });
    let output = project
        .against(&provider, &["models", "codex"])
        .record_output()
        .unwrap();
    let failure = parsed(output.clone(), 2);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let signature = &access[access.len() - 14..];
    let payload = &access[access.find('.').unwrap() + 1..][..12];
    for piece in [signature, payload] {
        assert!(!text.contains(piece), "{text}");
    }
    assert_eq!(
        failure["error"],
        "Codex model listing failed (HTTP 400): [withheld: it contained part of the credential sent]"
    );
}

/// The whole provider text is checked before the 4096-character clip: a token straddling the
/// clip is withheld, not cut to a prefix.
#[test]
fn a_models_error_with_the_token_at_the_clip_withholds_it() {
    let project = Project::new();
    let access = codex::jwt("account-1", codex::VALID_EXPIRY);
    project.sign_in(&access);
    let provider = FakeProvider::start(|request| {
        let token = request.headers["authorization"]
            .strip_prefix("Bearer ")
            .unwrap()
            .to_owned();
        Reply::Json(
            400,
            json!({"error":{"message":format!("{}{token}", "x".repeat(DIAGNOSTIC_CHARS - "Bearer ".len()))}}),
        )
    });
    let output = project
        .against(&provider, &["models", "codex"])
        .record_output()
        .unwrap();
    let failure = parsed(output.clone(), 2);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!text.contains(&access[..7]), "{text}");
    assert_eq!(
        failure["error"],
        "Codex model listing failed (HTTP 400): [withheld: it contained part of the credential sent]"
    );
}

/// The backend's compacted context: opaque, encrypted, named by its id.
fn compaction(id: &str) -> Value {
    json!({"type":"compaction","id":id,"encrypted_content":format!("enc-{id}")})
}

fn input(request: &Request) -> &[Value] {
    request.body["input"].as_array().unwrap()
}

/// The call ids of the function calls a request replays.
fn replayed_calls(request: &Request) -> Vec<&str> {
    input(request)
        .iter()
        .filter(|item| item["type"] == "function_call")
        .map(|item| item["call_id"].as_str().unwrap())
        .collect()
}

fn compactions(request: &Request) -> Vec<&str> {
    input(request)
        .iter()
        .filter(|item| item["type"] == "compaction")
        .map(|item| item["id"].as_str().unwrap())
        .collect()
}

/// Three reads; the backend compacts the context on the second and the third request.
fn compacting(request: &Request) -> Reply {
    if request.path != "/backend-api/codex/responses" {
        return reviewer(request);
    }
    let read = |call: &str| {
        openai::function_call(call, "spec-tools_read_spec", &json!({"path":"spec.md"}))
    };
    let (output, usage) = match replayed_calls(request).last().copied() {
        None => (vec![read("call_1")], openai::usage(300, 5)),
        Some("call_1") => (
            vec![
                compaction("cmp_1"),
                openai::reasoning("rs_2", "Read it again.", "enc-rs_2"),
                read("call_2"),
            ],
            openai::usage(250_000, 150),
        ),
        Some("call_2") => (
            vec![compaction("cmp_2"), read("call_3")],
            openai::usage(250_500, 150),
        ),
        Some(_) => (
            vec![openai::message(r#"{"issues":[]}"#)],
            openai::usage(600, 8),
        ),
    };
    codex::completed(request, output, usage)
}

#[test]
fn a_review_sends_the_backends_compacted_context_in_place_of_what_it_compacted() {
    let project = Project::new();
    project.sign_in(&codex::jwt("account-1", codex::VALID_EXPIRY));
    project.profile(
        json!({"kind":"agent","backend":"codex","model":"gpt-6-luna",
        "reasoning":"max","max_tool_calls":3}),
    );
    let provider = FakeProvider::start(compacting);
    let run = parsed(
        project
            .against(&provider, &["verify", "--wait", "--all"])
            .record_output()
            .unwrap(),
        0,
    );
    let review = &run["requests"][0];
    assert_eq!(review["status"], "GREEN", "{run}");
    let calls = provider.requests();
    assert_eq!(calls.len(), 4);
    for call in &calls {
        // Every request lets the backend compact at 90% of the model's 272,000-token window.
        assert_eq!(
            call.body["context_management"],
            json!([{"type":"compaction","compact_threshold":244_800}])
        );
        // The review's prompt is sent whole, before any compacted context, and its answer
        // keeps the Issue schema.
        assert_eq!(input(call)[0]["role"], "user");
        assert!(input(call)[0].to_string().contains("Review spec."));
        assert_eq!(
            call.body["text"]["format"]["schema"]["required"],
            json!(["issues"])
        );
    }
    // Until the backend compacts, the whole history; then its item instead of the reads it
    // stands for, and the newer item instead of both after it compacts again.
    let sent: Vec<_> = calls
        .iter()
        .map(|call| (compactions(call), replayed_calls(call)))
        .collect();
    assert_eq!(
        sent,
        [
            (vec![], vec![]),
            (vec![], vec!["call_1"]),
            (vec!["cmp_1"], vec!["call_2"]),
            (vec!["cmp_2"], vec!["call_3"]),
        ]
    );
    assert_eq!(input(&calls[2])[1], compaction("cmp_1"));
    // What the compacting response said after its item is replayed, encrypted reasoning
    // included; the next compaction stands for it too.
    let reasoning = |call: &Request| {
        input(call)
            .iter()
            .any(|item| item["encrypted_content"] == "enc-rs_2")
    };
    assert!(reasoning(&calls[2]));
    assert!(!reasoning(&calls[3]));
    let outputs = |call: &Request| {
        input(call)
            .iter()
            .filter(|item| item["type"] == "function_call_output")
            .map(|item| item["call_id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(outputs(&calls[3]), ["call_3"]);
    // Each compacting response is marked in the review's usage, with its tokens.
    let attempts = review["usage"].as_array().unwrap();
    let marked: Vec<_> = attempts
        .iter()
        .map(|attempt| attempt["usage"]["compactions"].as_u64())
        .collect();
    assert_eq!(marked, [None, Some(1), Some(1), None]);
    assert_eq!(attempts[1]["usage"]["outputTokens"], 150);
    // The saved conversation keeps every read: only what the model is sent is compacted.
    let session = review["sessionId"].as_str().unwrap();
    let shown = parsed(
        project
            .against(&provider, &["session", "show", session])
            .record_output()
            .unwrap(),
        0,
    );
    let events = shown["events"].to_string();
    for call in ["call_1", "call_2", "call_3"] {
        assert!(events.contains(call), "{call}");
    }
    assert!(!events.contains("enc-cmp_1"));

    // A follow-up sends the whole saved conversation; the backend compacts it again.
    let answer = parsed(
        project
            .against(&provider, &["session", "send", session, "Why GREEN?"])
            .record_output()
            .unwrap(),
        0,
    );
    assert!(answer.get("answer").is_some(), "{answer}");
    let calls = provider.requests();
    let follow = &calls[4];
    assert_eq!(compactions(follow), Vec::<&str>::new());
    assert_eq!(replayed_calls(follow), ["call_1", "call_2", "call_3"]);
    assert_eq!(
        follow.body["context_management"],
        calls[0].body["context_management"]
    );
}

#[test]
fn a_compacted_context_the_backend_refuses_gives_way_to_the_whole_history() {
    let project = Project::new();
    project.sign_in(&codex::jwt("account-1", codex::VALID_EXPIRY));
    project.profile(
        json!({"kind":"agent","backend":"codex","model":"gpt-6-luna",
        "reasoning":"max","max_tool_calls":3}),
    );
    let provider = FakeProvider::start(|request: &Request| {
        if request.path == "/backend-api/codex/responses" && compactions(request).contains(&"cmp_1")
        {
            return Reply::Json(
                400,
                json!({"error":{"code":"invalid_encrypted_content","type":"invalid_request_error",
                    "message":"The encrypted content for item cmp_1 could not be verified."}}),
            );
        }
        match replayed_calls(request).last().copied() {
            Some("call_1") => codex::completed(
                request,
                vec![
                    compaction("cmp_1"),
                    openai::function_call(
                        "call_2",
                        "spec-tools_read_spec",
                        &json!({"path":"spec.md"}),
                    ),
                ],
                openai::usage(250_000, 150),
            ),
            _ => compacting(request),
        }
    });
    let run = parsed(
        project
            .against(&provider, &["verify", "--wait", "--all"])
            .record_output()
            .unwrap(),
        0,
    );
    let review = &run["requests"][0];
    assert_eq!(review["status"], "GREEN", "{run}");
    let calls = provider.requests();
    let sent: Vec<_> = calls
        .iter()
        .map(|call| (compactions(call), replayed_calls(call)))
        .collect();
    // The refused item is not sent again; the same turn goes out with every read.
    assert_eq!(
        sent,
        [
            (vec![], vec![]),
            (vec![], vec!["call_1"]),
            (vec!["cmp_1"], vec!["call_2"]),
            (vec![], vec!["call_1", "call_2"]),
            (vec!["cmp_2"], vec!["call_3"]),
        ]
    );
    let errors: Vec<_> = review["usage"]
        .as_array()
        .unwrap()
        .iter()
        .map(|attempt| attempt["errorCode"].as_str())
        .collect();
    assert_eq!(errors, [None, None, Some("PROVIDER_ERROR"), None, None]);
}
