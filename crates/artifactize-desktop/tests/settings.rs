//! Settings at the command boundary, against the CLI tests' loopback fake for the Codex
//! sign-in, the model listings and a remote review store: where each API key comes from (never
//! values), saved keys and custom providers, `login`/`logout codex` with a pasted redirect and a
//! cancel, `models`, and `remote login|status|logout`. A child probe owns its environment, separate from the shared fixture
//! lifecycle tests running in this binary.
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
/// panics: closing stops the Codex sign-ins and joins those nobody waits for, so none of them
/// still listens or writes when the temporary state goes.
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

/// The `state=` of a Codex authorize URL.
fn oauth_state(url: &str) -> String {
    url.split(['?', '&'])
        .find_map(|part| part.strip_prefix("state="))
        .unwrap()
        .to_owned()
}

#[test]
fn settings_use_the_clis_sign_ins_keys_listings_and_remote_store() {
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
            ("POST", "/oauth/token") => {
                codex::tokens(&codex::jwt("account-1", codex::VALID_EXPIRY), "refresh-1")
            }
            ("POST", "/oauth/revoke") => Reply::Json(200, json!({})),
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
    let mut command = support::os::test_command(
        "settings_command_probe",
        &[
            ("OPENAI_API_KEY", OPENAI_KEY.into()),
            ("ARTIFACTIZE_OPENAI_BASE_URL", provider.openai_base().into()),
            ("ARTIFACTIZE_CODEX_BASE_URL", provider.codex_base().into()),
            ("ARTIFACTIZE_CODEX_AUTH_URL", provider.url.clone().into()),
            (ECHO_FLAG, echoing.into()),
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
    // The joined child can exchange only the two codes explicitly pasted while active;
    // late pastes after cancellation never reach this provider.
    let requests = provider.requests();
    let exchanges: Vec<_> = requests
        .iter()
        .filter(|request| request.path == "/oauth/token")
        .map(|request| request.body.as_str().unwrap())
        .collect();
    assert_eq!(exchanges.len(), 2, "{exchanges:?}");
    assert!(exchanges[0].contains("code=fake-code"), "{exchanges:?}");
    assert!(exchanges[1].contains("code=newer-code"), "{exchanges:?}");
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.path == "/oauth/revoke")
            .count(),
        2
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

    // API keys: where each comes from, never its value.
    // Every built-in provider, in the library's order, with the name `backend` takes.
    let builtin = json!(["codex", "claude-agent", "openai", "anthropic", "gemini"]);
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
        json!({"builtin": builtin, "aliasTargets": ["codex", "openai", "anthropic", "gemini"], "keys": keys("absent"), "custom": []})
    );
    call(
        "provider_key_save",
        json!({"provider": "gemini", "key": SAVED_KEY}),
    )
    .unwrap();
    let providers = call("providers_list", json!({})).unwrap();
    secret_free(&providers);
    assert_eq!(providers["keys"], keys("saved"));
    let codex_key = call(
        "provider_key_save",
        json!({"provider": "codex", "key": SAVED_KEY}),
    );
    assert_eq!(codex_key.unwrap_err()["kind"], "account");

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
    let builtin = call(
        "provider_custom_save",
        json!({"name": "openai", "target": {"kind": "alias", "provider": "codex"}, "key": {"kind": "none"}}),
    );
    assert_eq!(builtin.unwrap_err()["kind"], "account");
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
    let signed_out = call("models_list", json!({"provider": "codex"})).unwrap();
    assert_eq!(
        signed_out,
        json!({"kind":"notSetUp","reason":"Sign in to Codex."})
    );
    let refused = call("provider_custom_save", json!({
        "name":"native", "target":{"kind":"alias","provider":"claude-agent"}, "key":{"kind":"none"},
    })).unwrap_err();
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("cannot be aliased")
    );
    call("provider_custom_save", json!({
        "name":"broken", "target":{"kind":"endpoint","api":"openaiChat","url":format!("{provider_url}/unknown")}, "key":{"kind":"none"},
    })).unwrap();
    let failed = call("models_list", json!({"provider":"broken"})).unwrap();
    assert_eq!(failed["kind"], "failed");
    assert!(failed["error"].is_string());

    // Codex, in the frontend's order: start, then wait, and while the wait is pending a paste
    // of the redirect URL (as the CLI accepts it on stdin) or a cancel must still reach the
    // sign-in.
    assert_eq!(
        call("codex_status", json!({})).unwrap(),
        json!({"state": "absent"})
    );
    let start = |args| {
        let id = call("codex_login_start", args).unwrap();
        call("codex_login_prompt", json!({"signIn": id})).unwrap()
    };
    let prompt = start(json!({"browser": false}));
    let url = prompt["url"].as_str().unwrap().to_owned();
    assert!(
        url.starts_with(&format!("{provider_url}/oauth/authorize?")),
        "{url}"
    );
    let redirect = format!(
        "http://localhost:1455/auth/callback?code=fake-code&state={}",
        oauth_state(&url)
    );
    // The paste reaches the sign-in whether or not its waiter has taken it yet.
    let wait = |prompt: &Value| json!({"signIn": prompt["signIn"]});
    let status = std::thread::scope(|scope| {
        let waiting = scope.spawn(|| call("codex_login_wait", wait(&prompt)));
        call(
            "codex_login_paste",
            json!({"signIn": prompt["signIn"], "redirect": redirect}),
        )
        .unwrap();
        waiting.join().unwrap()
    })
    .unwrap();
    assert_eq!(status["state"], "stored");
    assert_eq!(status["expiry"]["state"], json!("usable"));
    secret_free(&status);
    assert!(!status.to_string().contains("refresh-1"));
    let models = call("models_list", json!({"provider": "codex"})).unwrap();
    assert_eq!(
        models["models"],
        json!([{"slug": "gpt-6-luna", "displayName": "GPT-6 Luna", "efforts": [], "defaultEffort": null}])
    );
    // A finished sign-in takes no more pastes.
    let late = call(
        "codex_login_paste",
        json!({"signIn": prompt["signIn"], "redirect": redirect}),
    );
    assert_eq!(late.unwrap_err()["kind"], "missing");

    // Signing in again while signed in is the CLI's re-login; cancelling it keeps the old one.
    let cancel_while_waiting = |then: &dyn Fn(&str, &Value)| {
        let prompt = start(json!({"browser": false}));
        let url = prompt["url"].as_str().unwrap().to_owned();
        // The cancel reaches the sign-in whether or not its waiter has taken it yet.
        let cancelled = std::thread::scope(|scope| {
            let waiting = scope.spawn(|| call("codex_login_wait", wait(&prompt)));
            call("codex_login_cancel", wait(&prompt)).unwrap();
            waiting.join().unwrap()
        });
        assert_eq!(
            cancelled.unwrap_err(),
            json!({"kind": "account", "message": "Codex sign-in was cancelled."})
        );
        then(&url, &prompt);
    };
    cancel_while_waiting(&|_, _| {});
    assert_eq!(call("codex_status", json!({})).unwrap()["state"], "stored");

    // Sign out: revoked at the fake, removed locally.
    let out = call("codex_logout", json!({})).unwrap();
    assert_eq!(out, json!({"revoked": true, "status": {"state": "absent"}}));
    // The parent observes revocations after this probe exits.

    // A cancelled sign-in stores nothing and a late redirect paste finds no sign-in.
    // Do not probe the released callback port: another fixture or app could own it now.
    cancel_while_waiting(&|url, prompt| {
        let callback = format!("/auth/callback?code=late-code&state={}", oauth_state(url));
        let late = call(
            "codex_login_paste",
            json!({"signIn": prompt["signIn"], "redirect": format!("http://localhost:1455{callback}")}),
        );
        assert_eq!(late.unwrap_err()["kind"], "missing");
    });
    // The waiter returned once the sign-in's task was gone. The parent checks that no
    // cancelled code reached its provider after joining this entire probe.
    assert_eq!(
        call("codex_status", json!({})).unwrap(),
        json!({"state": "absent"})
    );

    // Overlapping starts, in order and without waiting on time: B's start stops A and
    // registers B; only then does A's waiter run, so A ends after B is registered. A reads as
    // cancelled, B is untouched, and nothing of A is exchanged or saved.
    let older = start(json!({"browser": false}));
    let newer = start(json!({"browser": false}));
    assert_ne!(older["signIn"], newer["signIn"]);
    assert_eq!(
        call("codex_login_wait", wait(&older)).unwrap_err(),
        json!({"kind": "account", "message": "Codex sign-in was cancelled."})
    );
    assert_eq!(
        call("codex_status", json!({})).unwrap(),
        json!({"state": "absent"})
    );
    let redirect = format!(
        "http://localhost:1455/auth/callback?code=newer-code&state={}",
        oauth_state(newer["url"].as_str().unwrap())
    );
    call("codex_login_cancel", wait(&older)).unwrap();
    assert_eq!(
        call(
            "codex_login_paste",
            json!({"signIn": older["signIn"], "redirect": redirect})
        )
        .unwrap_err()["kind"],
        "missing"
    );
    call(
        "codex_login_paste",
        json!({"signIn": newer["signIn"], "redirect": redirect}),
    )
    .unwrap();
    let status = call("codex_login_wait", wait(&newer)).unwrap();
    assert_eq!(status["state"], "stored");
    call("codex_logout", json!({})).unwrap();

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
}

#[test]
fn claude_agent_settings_run_claude_codes_own_sign_in() {
    let root = support::os::tempdir();
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    support::claude_code::scripted(&bin);
    let mut command = support::os::test_command(
        "claude_agent_command_probe",
        &[
            ("PATH", support::claude_code::path(&bin)),
            // Claude Code's own configuration, never the real one, should it ever run.
            ("CLAUDE_CONFIG_DIR", bin.join("config").into()),
        ],
    );
    command.arg("--ignored");
    let child = support::os::start(&mut command);
    let output = support::os::finish(child, "Claude Agent settings probe");
    assert!(
        output.status.success(),
        "Claude Agent settings probe failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    // Signed in through the pasted code, then out again.
    assert!(!bin.join("signed-in").exists());
}

#[test]
#[ignore = "launched with a scripted Claude Code first on PATH by the Claude Agent settings test"]
fn claude_agent_command_probe() {
    let root = support::os::tempdir();
    let state = root.path().join("state");
    let launch = Launch {
        mode: Mode::Monitor,
        state: state.clone(),
        repo: None,
        reviewer: "alice".parse().unwrap(),
        request: None,
        chat_state: None,
    };
    let app = artifactize_desktop::app(mock_builder(), launch)
        .setup(|_| Ok(()))
        .build(mock_context(noop_assets()))
        .unwrap();
    let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let owned = Owned { window, app };
    let call = |command: &str, args: Value| invoke(&owned.window, command, args);
    let wait = |prompt: &Value| json!({"signIn": prompt["signIn"]});
    let signed_out = json!({"state": "signedOut"});

    assert_eq!(call("claude_agent_status", json!({})).unwrap(), signed_out);

    // A cancelled sign-in stops Claude Code before it signs in.
    let start = |args| {
        let id = call("claude_agent_login_start", args).unwrap();
        call("claude_agent_login_prompt", json!({"signIn": id})).unwrap()
    };
    let prompt = start(json!({}));
    assert_eq!(
        prompt["url"],
        "https://claude.example/oauth/authorize?code=true"
    );
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| call("claude_agent_login_wait", wait(&prompt)));
        call("claude_agent_login_cancel", wait(&prompt)).unwrap();
        assert_eq!(
            waiting.join().unwrap().unwrap_err(),
            json!({"kind": "account", "message": "Claude Code sign-in was cancelled."})
        );
    });
    assert_eq!(call("claude_agent_status", json!({})).unwrap(), signed_out);
    assert_eq!(
        call(
            "claude_agent_login_paste",
            json!({"signIn": prompt["signIn"], "code": "good-code"})
        )
        .unwrap_err(),
        json!({"kind": "missing", "message": "No Claude Code sign-in is waiting for a code."})
    );

    // The pasted code reaches Claude Code; the status is Claude Code's, without the account.
    let prompt = start(json!({}));
    let status = std::thread::scope(|scope| {
        let waiting = scope.spawn(|| call("claude_agent_login_wait", wait(&prompt)));
        call(
            "claude_agent_login_paste",
            json!({"signIn": prompt["signIn"], "code": " good-code\n"}),
        )
        .unwrap();
        waiting.join().unwrap().unwrap()
    });
    let signed_in = json!({"state": "signedIn", "method": "claude.ai", "plan": "max"});
    assert_eq!(status, signed_in);
    assert_eq!(call("claude_agent_status", json!({})).unwrap(), signed_in);

    // A refused code ends the sign-in with Claude Code's own error.
    let prompt = start(json!({}));
    let refused = std::thread::scope(|scope| {
        let waiting = scope.spawn(|| call("claude_agent_login_wait", wait(&prompt)));
        call(
            "claude_agent_login_paste",
            json!({"signIn": prompt["signIn"], "code": "bad-code"}),
        )
        .unwrap();
        waiting.join().unwrap().unwrap_err()
    });
    assert_eq!(
        refused,
        json!({"kind": "account", "message": "Claude Code could not sign in: Login failed: That code was not accepted."})
    );

    assert_eq!(call("claude_agent_logout", json!({})).unwrap(), signed_out);
}
