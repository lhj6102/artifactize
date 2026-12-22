//! Settings at the command boundary, against the CLI tests' loopback fake for the model
//! listings and the team store: the agent catalog, where each API key comes from (never
//! values), saved keys and custom providers, the Codex reviewer reading `codex login`'s sign-in in
//! place, `models`, and the team store commands. A child probe owns its environment,
//! separate from the shared fixture lifecycle tests running in this binary. The agents' CLI
//! sign-ins run on Chat's host; the ACP contract tests sign them in and out.
use artifactize_desktop::{Launch, Mode};
use serde_json::{Value, json};
use tauri::{
    WebviewWindow,
    ipc::{CallbackFn, InvokeBody},
    test::{INVOKE_KEY, MockRuntime, mock_builder, mock_context, noop_assets},
    webview::InvokeRequest,
};

/// The CLI tests' fake provider and operating-system helpers.
mod support;
#[path = "settings/team_store.rs"]
mod team_store;

use support::{FakeProvider, Reply, codex, openai};

const OPENAI_KEY: &str = "sk-desktop-settings-secret";
const SAVED_KEY: &str = "sk-desktop-saved-gemini-key";
const ENDPOINT_KEY: &str = "sk-desktop-endpoint-key-0123";
const PROBE_COMPLETED: &str = "settings command probe completed";

fn invoke(window: &WebviewWindow<MockRuntime>, command: &str, args: Value) -> Result<Value, Value> {
    tauri::test::get_ipc_response(
        window,
        InvokeRequest {
            cmd: command.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: "tauri://localhost".parse().unwrap(),
            body: InvokeBody::Json(args),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.into(),
        },
    )
    .map(|body| body.deserialize::<Value>().unwrap())
}

/// The probe's app and window. Dropped before the probe's folders, also when an assertion
/// panics, so nothing of the app still writes when the temporary state goes.
struct Owned {
    window: WebviewWindow<MockRuntime>,
    app: tauri::App<MockRuntime>,
}

impl Owned {
    fn new(root: &std::path::Path) -> Self {
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let launch = Launch {
            mode: Mode::Monitor,
            state: root.join("state"),
            repo: Some(repo),
            reviewer: "alice".parse().unwrap(),
            request: None,
            chat_state: None,
        };
        let app = artifactize_desktop::app(mock_builder(), launch)
            // Settings commands do not observe live hints. Keep this fixture free of an
            // app-lifetime subscription on Tauri's process-global test runtime.
            .setup(|_| Ok(()))
            .build(mock_context(noop_assets()))
            .unwrap();
        let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        Self { window, app }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        use tauri::Manager;
        let stopped = self.app.state::<artifactize_desktop::App>().close();
        let _ = self.window.destroy();
        tauri::async_runtime::block_on(stopped);
    }
}

#[test]
fn settings_use_the_keys_codex_sign_in_listings_and_remote_store() {
    let flags = support::os::tempdir();
    let echoing = flags.path().join("echo");
    let store = team_store::Store::new(echoing.clone());
    let provider = FakeProvider::start(move |request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/v1/models") => openai::models(&["gpt-fake"]),
            ("GET", path) if path.starts_with("/backend-api/codex/models") => Reply::Json(
                200,
                json!({"models":[{"slug":"gpt-6-luna","display_name":"GPT-6 Luna","visibility":"list"}]}),
            ),
            _ => store.answer(request),
        }
    });
    // The Codex CLI's own store; the probe signs it in as `codex login` does.
    let codex_home = flags.path().join("codex-home");
    let mut command = support::os::test_command(
        "settings_command_probe",
        &[
            ("OPENAI_API_KEY", OPENAI_KEY.into()),
            ("ARTIFACTIZE_OPENAI_BASE_URL", provider.openai_base().into()),
            ("ARTIFACTIZE_CODEX_BASE_URL", provider.codex_base().into()),
            ("ARTIFACTIZE_CODEX_AUTH_URL", provider.url.clone().into()),
            (team_store::ECHO_FLAG, echoing.into()),
            ("ARTIFACTIZE_REMOTE", provider.url.clone().into()),
            ("CODEX_HOME", codex_home.into()),
        ],
    );
    command
        .arg("--ignored")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("GEMINI_API_KEY");
    for variable in [
        "ARTIFACTIZE_CODEX_AUTH_FILE",
        "ARTIFACTIZE_REMOTE_TOKEN",
        "ARTIFACTIZE_REMOTE_SHARE",
    ] {
        command.env_remove(variable);
    }
    let child = support::os::start(&mut command);
    // This probe walks the full settings flow with multiple TLS clients and sign-ins.
    // The watchdog only bounds a hung fixture, not the flow's expected duration.
    let output = support::os::finish_within(
        child,
        "settings command probe",
        std::time::Duration::from_secs(60),
    );
    assert!(
        output.status.success(),
        "settings probe failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .any(|line| line == PROBE_COMPLETED),
        "the ignored settings probe must actually run to its final assertion"
    );
    // The Codex models were asked for with `codex login`'s own token, which was still valid:
    // nothing was refreshed or revoked.
    let requests = provider.requests();
    let token = format!("Bearer {}", codex::jwt("account-1", codex::VALID_EXPIRY));
    assert!(
        requests.iter().any(|request| {
            request.path.starts_with("/backend-api/codex/models")
                && request.headers.get("authorization") == Some(&token)
        }),
        "{requests:?}"
    );
    assert!(
        !requests
            .iter()
            .any(|request| request.path.starts_with("/oauth/")),
        "{requests:?}"
    );
    assert!(
        requests
            .iter()
            .any(|request| { request.method == "DELETE" && request.path == "/v1/auth/session" })
    );
}

#[test]
#[ignore = "launched with its declared environment by the settings command test"]
fn settings_command_probe() {
    let provider_url = support::os::environment_variable("ARTIFACTIZE_CODEX_AUTH_URL")
        .unwrap()
        .into_string()
        .unwrap();
    let openai_base = support::os::environment_variable("ARTIFACTIZE_OPENAI_BASE_URL")
        .unwrap()
        .into_string()
        .unwrap();
    let root = support::os::tempdir();
    let owned = Owned::new(root.path());
    let call = |command: &str, args: Value| invoke(&owned.window, command, args);
    let secret_free = |value: &Value| {
        let text = value.to_string();
        for secret in [OPENAI_KEY, SAVED_KEY, ENDPOINT_KEY] {
            // Not even a prefix of it.
            assert!(!text.contains(&secret[..12]), "{text}");
        }
    };

    // The built-in agents, in Settings' order, each with its setup actions and what it runs.
    let agents = call("agents_catalog", json!({})).unwrap();
    let ids: Vec<_> = agents
        .as_array()
        .unwrap()
        .iter()
        .map(|agent| agent["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "claude",
            "codex",
            "antigravity",
            "opencode",
            "copilot",
            "cursor",
            "goose",
            "pi"
        ]
    );
    assert_eq!(
        agents[0],
        json!({
            "id": "claude", "name": "Claude", "program": "claude", "keptBy": "Claude Code",
            "installUrl": "https://docs.anthropic.com/en/docs/claude-code/setup",
            "supportsUpdate": true,
            "signIn": {"kind": "commands"},
            "chat": {"kind": "bundled"},
            "review": {"kind": "harness", "experimental": false},
        })
    );
    assert_eq!(agents[1]["chat"], json!({"kind": "bundled"}));
    assert_eq!(
        agents[2]["chat"],
        json!({"kind": "native", "command": "agy acp"})
    );
    assert_eq!(
        agents[2]["review"],
        json!({"kind": "harness", "experimental": true})
    );
    assert_eq!(agents[7]["review"]["kind"], "chatOnly");
    assert_eq!(agents[7]["chat"], json!({"kind": "bundled"}));
    assert_eq!(agents[7]["supportsUpdate"], json!(true));
    // An API key in the environment is set up: nothing asks the agents' CLIs.
    assert_eq!(call("agents_set_up", json!({})).unwrap(), json!(true));

    // API keys: where each comes from, never its value.
    // Every built-in API provider, in the library's order, with the name `backend` takes.
    let builtin = json!(["openai", "anthropic", "gemini"]);
    let keys = |gemini: &str| {
        json!([
            {"provider": "openai", "variable": "OPENAI_API_KEY", "source": "environment", "saved": false},
            {"provider": "anthropic", "variable": "ANTHROPIC_API_KEY", "source": "absent", "saved": false},
            {"provider": "gemini", "variable": "GEMINI_API_KEY", "source": gemini, "saved": gemini == "saved"},
        ])
    };
    let providers = call("providers_list", json!({})).unwrap();
    assert_eq!(
        providers,
        json!({"builtin": builtin, "aliasTargets": ["openai", "anthropic", "gemini"], "keys": keys("absent"), "custom": []})
    );
    call(
        "provider_key_save",
        json!({"provider": "gemini", "key": SAVED_KEY}),
    )
    .unwrap();
    let providers = call("providers_list", json!({})).unwrap();
    secret_free(&providers);
    assert_eq!(providers["keys"], keys("saved"));
    // Codex is an agent: it signs in through its own CLI and takes no key.
    assert!(
        call(
            "provider_key_save",
            json!({"provider": "codex", "key": SAVED_KEY}),
        )
        .is_err()
    );

    // Custom providers: an endpoint with a key (never shown) and an alias, each usable by name.
    call(
        "provider_custom_save",
        json!({
            "name": "local",
            "target": {"kind": "endpoint", "api": "openaiChat", "url": openai_base},
            "key": {"kind": "set", "key": ENDPOINT_KEY},
        }),
    )
    .unwrap();
    call(
        "provider_custom_save",
        json!({"name": "work", "target": {"kind": "alias", "provider": "openai"}, "key": {"kind": "none"}}),
    )
    .unwrap();
    // A built-in API provider's or agent's name is taken.
    for taken in ["openai", "claude", "claude-agent"] {
        let refused = call(
            "provider_custom_save",
            json!({"name": taken, "target": {"kind": "alias", "provider": "openai"}, "key": {"kind": "none"}}),
        );
        assert_eq!(refused.unwrap_err()["kind"], "account", "{taken}");
    }
    let providers = call("providers_list", json!({})).unwrap();
    secret_free(&providers);
    assert_eq!(
        providers["custom"],
        json!([
            {"name": "local", "target": {"kind": "endpoint", "api": "openaiChat", "url": openai_base, "key": true}},
            {"name": "work", "target": {"kind": "alias", "provider": "openai"}},
        ])
    );
    for name in ["local", "work"] {
        let models = call("models_list", json!({"provider": name})).unwrap();
        assert_eq!(
            models["models"],
            json!([{"slug": "gpt-fake", "displayName": "gpt-fake", "efforts": [], "defaultEffort": null}])
        );
    }
    call("provider_custom_remove", json!({"name": "local"})).unwrap();
    call("provider_key_remove", json!({"provider": "gemini"})).unwrap();
    let providers = call("providers_list", json!({})).unwrap();
    assert_eq!(providers["keys"], keys("absent"));
    assert_eq!(
        providers["custom"],
        json!([{"name": "work", "target": {"kind": "alias", "provider": "openai"}}])
    );
    let gone = call("models_list", json!({"provider": "local"})).unwrap();
    assert_eq!(gone["kind"], "notSetUp");
    assert!(
        gone["reason"]
            .as_str()
            .unwrap()
            .contains("No provider named local"),
        "{gone}"
    );

    // Models, with the CLI's error for a missing key.
    let models = call("models_list", json!({"provider": "openai"})).unwrap();
    assert_eq!(
        models["models"],
        json!([{"slug": "gpt-fake", "displayName": "gpt-fake", "efforts": [], "defaultEffort": null}])
    );
    let missing = call("models_list", json!({"provider": "anthropic"})).unwrap();
    assert_eq!(
        missing,
        json!({"kind": "notSetUp", "reason": "ANTHROPIC_API_KEY or a saved anthropic key is required to list models."})
    );
    // An agent is never an alias target: it runs through its own CLI.
    for agent in ["codex", "claude-agent"] {
        assert!(
            call("provider_custom_save", json!({
                "name":"native", "target":{"kind":"alias","provider":agent}, "key":{"kind":"none"},
            }))
            .is_err(),
            "{agent}"
        );
    }
    call("provider_custom_save", json!({
        "name":"broken", "target":{"kind":"endpoint","api":"openaiChat","url":format!("{provider_url}/unknown")}, "key":{"kind":"none"},
    })).unwrap();
    let failed = call("models_list", json!({"provider":"broken"})).unwrap();
    assert_eq!(failed["kind"], "failed");
    assert!(failed["error"].is_string());

    // Codex reviews with `codex login`'s own sign-in: not signed in, its models say so; signed
    // in, they are listed with its token, read in place.
    let signed_out = call("models_list", json!({"provider": "codex"})).unwrap();
    assert_eq!(signed_out["kind"], "notSetUp", "{signed_out}");
    assert!(
        signed_out["reason"]
            .as_str()
            .unwrap()
            .contains("codex login"),
        "{signed_out}"
    );
    let codex_home = support::os::environment_variable("CODEX_HOME").unwrap();
    codex::sign_in(std::path::Path::new(&codex_home));
    let models = call("models_list", json!({"provider": "codex"})).unwrap();
    assert_eq!(
        models["models"],
        json!([{"slug": "gpt-6-luna", "displayName": "GPT-6 Luna", "efforts": [], "defaultEffort": null}])
    );
    secret_free(&models);

    team_store::exercise(call);
    // The owned window and app drop before the fixture root and fake provider, also on panic.
    drop(owned);
    println!("{PROBE_COMPLETED}");
}

#[test]
fn remote_login_opens_the_browser_while_a_poll_is_in_flight() {
    let flags = support::os::tempdir();
    let browser = support::os::BrowserOpenProbe::new(flags.path());
    let polling = flags.path().join("polling");
    let release = flags.path().join("release");
    let store = FakeProvider::start({
        let polling = polling.clone();
        let release = release.clone();
        move |request| match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/v1/auth/device") => Reply::Json(
                200,
                json!({"deviceCode":"fixture-code","userCode":"ABCD-EFGH",
                    "verificationUri":team_store::PAGE,"interval":0,"expiresIn":300}),
            ),
            ("POST", "/v1/auth/device/token") => {
                assert_eq!(request.body, json!({"deviceCode":"fixture-code"}));
                support::os::publish_file(&polling, "");
                support::os::wait_until(CONCURRENCY_WATCHDOG, || release.is_file());
                Reply::Json(428, json!({"error":"Pending","pending":true,"interval":0}))
            }
            _ => panic!("unexpected route: {} {}", request.method, request.path),
        }
    });
    let mut command = support::os::test_command(
        "remote_login_concurrency_probe",
        &[
            ("ARTIFACTIZE_REMOTE", store.url.clone().into()),
            (POLLING, polling.into()),
            (RELEASE_POLL, release.into()),
        ],
    );
    browser.configure(&mut command);
    command
        .arg("--ignored")
        .env_remove("ARTIFACTIZE_REMOTE_TOKEN");
    let child = support::os::start(&mut command);
    let output =
        support::os::finish_within(child, "remote login command probe", CONCURRENCY_WATCHDOG);
    assert!(output.status.success(), "{output:?}");
    browser.assert_handoff(team_store::PAGE);
}

/// Bound a hung fixture; request arrival and release files, not elapsed time, order it.
const CONCURRENCY_WATCHDOG: std::time::Duration = std::time::Duration::from_secs(30);
const POLLING: &str = "DESKTOP_TEST_DEVICE_POLLING";
const RELEASE_POLL: &str = "DESKTOP_TEST_RELEASE_DEVICE_POLL";

#[test]
#[ignore = "launched with an owned fake store and browser opener"]
fn remote_login_concurrency_probe() {
    let root = support::os::tempdir();
    let owned = Owned::new(root.path());
    let window = &owned.window;
    let prompt = invoke(window, "remote_login_start", json!({"share":"summary"})).unwrap();
    let attempt = json!({"signIn":prompt["signIn"]});
    let polling = std::path::PathBuf::from(support::os::environment_variable(POLLING).unwrap());
    let release =
        std::path::PathBuf::from(support::os::environment_variable(RELEASE_POLL).unwrap());
    std::thread::scope(|scope| {
        let poll = scope.spawn(|| invoke(window, "remote_login_poll", attempt.clone()));
        support::os::wait_until(CONCURRENCY_WATCHDOG, || polling.is_file());
        let open = invoke(window, "remote_login_open", attempt.clone());
        // Always release the reply before making assertions, so a failed open cannot strand it.
        support::os::publish_file(&release, "");
        assert_eq!(open, Ok(Value::Null));
        assert_eq!(
            poll.join().unwrap().unwrap(),
            json!({"kind":"pending","interval":0})
        );
    });
}
