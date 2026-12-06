//! Settings at the command boundary, against the CLI tests' loopback fake for the model
//! listings and a remote review store: the agent catalog, where each API key comes from (never
//! values), saved keys and custom providers, the Codex reviewer reading `codex login`'s sign-in in
//! place, `models`, and `remote login|status|logout`. A child probe owns its environment,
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

use support::{FakeProvider, Reply, codex, openai};

const OPENAI_KEY: &str = "sk-desktop-settings-secret";
const SAVED_KEY: &str = "sk-desktop-saved-gemini-key";
const ENDPOINT_KEY: &str = "sk-desktop-endpoint-key-0123";
const REMOTE_TOKEN: &str = "azt_desktopsettingstoken0123456789";
/// Answered with a client error that echoes it back.
/// The file whose presence makes the fake store echo credentials, named for the probe.
const ECHO_FLAG: &str = "DESKTOP_TEST_REMOTE_ECHO";
const ECHO_TOKEN: &str = "azt_echoedbythestore0123456789abcd";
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
    // While the probe holds this file, the store echoes the Authorization header of every
    // remote call in a client error, as a misbehaving proxy may after a person signed in.
    let flags = support::os::tempdir();
    let echoing = flags.path().join("echo");
    let echo = echoing.clone();
    let provider = FakeProvider::start(move |request| {
        let bearer = |token: &str| {
            request
                .headers
                .get("authorization")
                .is_some_and(|value| value == &format!("Bearer {token}"))
        };
        match (request.method.as_str(), request.path.as_str()) {
            (_, path) if path.starts_with("/v1/") && echo.exists() => Reply::Json(
                400,
                json!({"error": format!(
                    "Bad request; Authorization: {}",
                    request.headers.get("authorization").cloned().unwrap_or_default()
                )}),
            ),
            // A store or proxy that echoes the Authorization header in a client error.
            ("GET", "/v1/whoami") if bearer(ECHO_TOKEN) => Reply::Json(
                400,
                json!({"error": format!(
                    "Bad request; Authorization: {}",
                    request.headers.get("authorization").cloned().unwrap_or_default()
                )}),
            ),
            ("GET", "/v1/whoami") if bearer(REMOTE_TOKEN) => Reply::Json(
                200,
                json!({"principal":"alice-laptop","scopes":["read","publish"]}),
            ),
            ("GET", "/v1/whoami") => Reply::Json(401, json!({"error":"Invalid or revoked token."})),
            ("GET", "/v1/models") => openai::models(&["gpt-fake"]),
            ("GET", path) if path.starts_with("/backend-api/codex/models") => Reply::Json(
                200,
                json!({"models":[{"slug":"gpt-6-luna","display_name":"GPT-6 Luna","visibility":"list"}]}),
            ),
            _ => Reply::Json(404, json!({"error":"not found"})),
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
            (ECHO_FLAG, echoing.into()),
            ("CODEX_HOME", codex_home.into()),
        ],
    );
    command
        .arg("--ignored")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("GEMINI_API_KEY");
    for variable in [
        "ARTIFACTIZE_CODEX_AUTH_FILE",
        "ARTIFACTIZE_REMOTE",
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
    let repo = root.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let state = root.path().join("state");
    let launch = Launch {
        mode: Mode::Monitor,
        state: state.clone(),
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
    let owned = Owned { window, app };
    let call = |command: &str, args: Value| invoke(&owned.window, command, args);
    let secret_free = |value: &Value| {
        let text = value.to_string();
        for secret in [
            OPENAI_KEY,
            SAVED_KEY,
            ENDPOINT_KEY,
            REMOTE_TOKEN,
            ECHO_TOKEN,
        ] {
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
            "review": {"kind": "harness"},
        })
    );
    assert_eq!(agents[1]["chat"], json!({"kind": "bundled"}));
    assert_eq!(
        agents[2]["chat"],
        json!({"kind": "native", "command": "agy acp"})
    );
    assert_eq!(agents[2]["review"]["kind"], "chatOnly");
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

    // Remote: not configured, a refused token saves nothing, then login, status, logout.
    let none = call("remote_status", json!({})).unwrap();
    assert_eq!(none["state"], json!("unconfigured"));
    let store = format!("{provider_url}/");
    let refused = call(
        "remote_login",
        json!({"url": store, "share": "summary", "token": "azt_wrongtoken0123456789abcdef"}),
    )
    .unwrap_err();
    assert_eq!(refused["kind"], "account");
    assert_eq!(
        call("remote_status", json!({})).unwrap()["state"],
        json!("unconfigured")
    );
    // Signing in with a token the store echoes back: refused, and never shown.
    let echoed = call(
        "remote_login",
        json!({"url": store, "share": "summary", "token": ECHO_TOKEN}),
    )
    .unwrap_err();
    secret_free(&echoed);
    assert_eq!(
        echoed["message"],
        "The remote store answered HTTP 400: [withheld: it contained part of the credential sent]"
    );
    let invalid = call(
        "remote_login",
        json!({"url": "http://reviews.example/", "share": "summary", "token": REMOTE_TOKEN}),
    )
    .unwrap_err();
    assert_eq!(invalid["kind"], "invalid");
    let status = call(
        "remote_login",
        json!({"url": store, "share": "full", "token": format!(" {REMOTE_TOKEN}\n")}),
    )
    .unwrap();
    secret_free(&status);
    assert_eq!(
        status,
        json!({
            "state": "configured",
            "url": store,
            "share": "full",
            "tokenSource": "file",
            "connection": {
                "state": "signedIn",
                "principal": "alice-laptop",
                "scopes": ["read", "publish"],
            },
            "pushedToday": 0,
            "pushes": [],
        })
    );
    assert_eq!(call("remote_status", json!({})).unwrap(), status);
    // A store that echoes the saved token in a client error: status and push say so, without
    // the token.
    let echoing = support::os::environment_variable(ECHO_FLAG).unwrap();
    std::fs::write(&echoing, "echo").unwrap();
    let echoed = call("remote_status", json!({})).unwrap();
    secret_free(&echoed);
    assert_eq!(echoed["connection"]["state"], json!("refused"));
    assert_eq!(
        echoed["connection"]["error"],
        "The remote store answered HTTP 400: [withheld: it contained part of the credential sent]"
    );
    let failed = call("remote_push", json!({"dryRun": true})).unwrap_err();
    secret_free(&failed);
    assert!(
        failed["message"].as_str().unwrap().contains("[withheld"),
        "{failed}"
    );
    std::fs::remove_file(&echoing).unwrap();
    let pushed = call("remote_push", json!({"dryRun": true})).unwrap();
    assert_eq!(pushed["pushed"], json!(0));
    let out = call("remote_logout", json!({})).unwrap();
    assert_eq!(out["state"], json!("unconfigured"));
    // The owned window and app drop before the fixture root and fake provider, also on panic.
    drop(owned);
    println!("{PROBE_COMPLETED}");
}
