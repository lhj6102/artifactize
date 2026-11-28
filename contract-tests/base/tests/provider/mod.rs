use std::{
    env,
    ffi::OsStr,
    fs,
    io::{self, Write},
    net::{Ipv4Addr, TcpStream},
    path::{Path, PathBuf},
    process::Command,
};

use artifactize_provider::{
    auth::{
        Location,
        codex::{self, AUTH_URL_VARIABLE, CallbackPort, Status, StoredExpiry},
        providers::{self, KeySource},
    },
    llm::{HttpRoute, base_url_variable, models},
    names::{DirectBackend, HttpProvider},
    secret::Inventory,
};

use crate::support::{platform, run, temp_in};

mod driver;
mod http;
use http::{Endpoint, Reply};

const CHILD_ROOT: &str = "BASE_CONTRACT_CHILD_ROOT";
const OPENAI_KEY: &str = "fixture-openai-key-41a";
const ANTHROPIC_KEY: &str = "fixture-anthropic-key-5cb";
// A synthetic, unsigned JWT with only the account claim needed by Codex's login.
const ACCESS_TOKEN: &str = "fixture.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9hY2NvdW50X2lkIjoiZml4dHVyZS1hY2NvdW50In19.signature";
const REFRESH_TOKEN: &str = "fixture-refresh-token-63e";
const OAUTH_CODE: &str = "fixture-authorization-code";

fn child_root() -> Option<PathBuf> {
    env::var_os(CHILD_ROOT).map(PathBuf::from)
}

fn in_isolation(root: &Path, configure: impl FnOnce(&mut Command)) {
    let thread = std::thread::current();
    let test = thread.name().expect("libtest named this test thread");
    let shims = trap_agent_commands(root);
    let unexpected_proxy = Endpoint::new([]);
    let mut command = Command::new(env::current_exe().unwrap());
    // Never read the developer's credentials, auth imports or proxy configuration. If a
    // regression selects a non-loopback HTTP root, send it to a local rejecting proxy too.
    command
        .env_clear()
        .args(["--exact", test])
        .current_dir(root)
        .env(CHILD_ROOT, root)
        .env("PATH", &shims);
    for variable in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        command.env(variable, unexpected_proxy.root());
    }
    command.env("NO_PROXY", "127.0.0.1,localhost");
    platform::socket_environment(&mut command);
    configure(&mut command);
    let output = command.output().expect("run the isolated contract case");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout.contains(&format!("test {test} ... ok")),
        "{stdout}\n{stderr}"
    );
    // PRV-NO-PROCESS: this is a real executable with every agent's native name.
    assert!(!shims.join("agent-invoked").try_exists().unwrap());
    // The proxy keeps the fixture offline; only credential disclosure violates the contract.
    assert!(unexpected_proxy.finish().iter().all(|request| {
        [OPENAI_KEY, ANTHROPIC_KEY, ACCESS_TOKEN, REFRESH_TOKEN]
            .iter()
            .all(|secret| !request.contains(secret))
    }));
}

fn builtin(provider: HttpProvider, location: &Location) -> HttpRoute {
    HttpRoute::resolve(
        &DirectBackend::Builtin { provider },
        Ok(location),
        "for the contract test",
    )
    .unwrap()
    .expect("configured fixture route")
}

fn trap_agent_commands(root: &Path) -> PathBuf {
    let shims = root.join("agent commands");
    fs::create_dir_all(&shims).unwrap();
    platform::agent_shims(&shims, &["claude", "codex", "gemini", "opencode", "pi"]);
    shims
}

fn location(root: &Path) -> Location {
    Location::beside(&root.join("profile")).unwrap()
}

#[test]
fn prv_owns_prv_no_process_prv_no_domain_prv_credential_use_http_model_catalog() {
    if let Some(root) = child_root() {
        let location = location(&root);
        run(async {
            providers::save_key(&location, HttpProvider::Openai, OPENAI_KEY.parse().unwrap())
                .await
                .unwrap();
            let status = providers::list(&location).unwrap();
            let key = status
                .keys
                .iter()
                .find(|key| key.provider() == HttpProvider::Openai)
                .unwrap();
            assert_eq!(key.source(), KeySource::Saved);
            assert!(key.saved());

            let openai = builtin(HttpProvider::Openai, &location);
            let anthropic = builtin(HttpProvider::Anthropic, &location);
            let openai_models = models::list(&openai, Ok(&location)).await.unwrap();
            let anthropic_models = models::list(&anthropic, Ok(&location)).await.unwrap();
            // Catalog names are opaque provider data, even if they look like domain names.
            let [model] = openai_models.as_slice() else {
                panic!("unexpected catalog: {openai_models:?}")
            };
            assert_eq!(model.slug.as_str(), "verify-acp-chat.artf");
            assert_eq!(model.display_name, ".artf / ACP / Chat / Verify");
            let [model] = anthropic_models.as_slice() else {
                panic!("unexpected catalog: {anthropic_models:?}")
            };
            assert_eq!(model.slug.as_str(), "second-provider-model");

            // The first server redirects a later authenticated listing to a different origin.
            // The target's wire capture below, not the caller's error, proves containment.
            let _ = models::list(&openai, Ok(&location)).await;
            providers::remove_key(&location, HttpProvider::Openai)
                .await
                .unwrap();
            let status = providers::list(&location).unwrap();
            let key = status
                .keys
                .iter()
                .find(|key| key.provider() == HttpProvider::Openai)
                .unwrap();
            assert_eq!(key.source(), KeySource::Absent);
        });
        return;
    }

    let root = temp_in(&env::temp_dir());
    fs::write(root.path().join("workspace.artf"), b"not a provider config").unwrap();
    let anthropic = Endpoint::new([Reply::json(
        r#"{"data":[{"id":"second-provider-model","display_name":"Other model"}],"has_more":false}"#,
    )]);
    let openai = Endpoint::new([
        Reply::json(
            r#"{"data":[{"id":"verify-acp-chat.artf","name":".artf / ACP / Chat / Verify"}]}"#,
        ),
        Reply::redirect(format!("{}/unrelated-origin", anthropic.root())),
    ]);
    in_isolation(root.path(), |command| {
        command
            .env(
                base_url_variable(HttpProvider::Openai),
                format!("{}/v1", openai.root()),
            )
            .env(base_url_variable(HttpProvider::Anthropic), anthropic.root())
            .env(
                providers::key_variable(HttpProvider::Anthropic).unwrap(),
                ANTHROPIC_KEY,
            );
    });

    let outbound = openai.finish();
    let [catalog, redirected] = outbound.as_slice() else {
        panic!("unexpected OpenAI requests: {outbound:?}")
    };
    for request in [catalog, redirected] {
        assert_eq!(request.line, "GET /v1/models HTTP/1.1");
        assert_eq!(
            request.header("authorization"),
            Some(format!("Bearer {OPENAI_KEY}").as_str())
        );
        assert!(!request.contains(ANTHROPIC_KEY));
    }
    let outbound = anthropic.finish();
    let catalog = outbound
        .iter()
        .find(|request| request.line == "GET /v1/models HTTP/1.1")
        .expect("Anthropic catalog traffic");
    assert_eq!(catalog.header("x-api-key"), Some(ANTHROPIC_KEY));
    assert!(outbound.iter().all(|request| !request.contains(OPENAI_KEY)));
}

#[test]
fn prv_owns_prv_credential_use_prv_no_process_prv_scrub_oauth_persists_scopes_and_forgets_tokens() {
    const PHASE: &str = "BASE_CONTRACT_OAUTH_PHASE";
    if let Some(root) = child_root() {
        let location = location(&root);
        match env::var(PHASE).unwrap().as_str() {
            "save" => run(async {
                assert!(matches!(
                    codex::status(Ok(&location)).unwrap(),
                    Status::Absent
                ));
                codex::login_with(
                    &location,
                    None,
                    None::<fn(&OsStr) -> std::future::Ready<io::Result<()>>>,
                    CallbackPort::Ephemeral,
                    |prompt| submit_oauth_callback(&prompt.url),
                )
                .await
                .unwrap();
            }),
            "use" => {
                assert!(matches!(
                    codex::status(Ok(&location)).unwrap(),
                    Status::Stored {
                        expiry: StoredExpiry::Usable { .. }
                    }
                ));
                run(async {
                    let route = builtin(HttpProvider::Codex, &location);
                    let models = models::list(&route, Ok(&location)).await.unwrap();
                    assert!(
                        models
                            .iter()
                            .any(|model| model.slug.as_str() == "fixture-codex-model")
                    );
                    let text =
                        format!("start {ACCESS_TOKEN} + {REFRESH_TOKEN} then {ACCESS_TOKEN} end");
                    let cleaned = Inventory::read(None, Some(&location)).scrub(&text);
                    assert!(cleaned.starts_with("start ") && cleaned.ends_with(" end"));
                    assert!(!cleaned.contains(ACCESS_TOKEN) && !cleaned.contains(REFRESH_TOKEN));
                    codex::logout(Ok(&location)).await.unwrap();
                });
            }
            "removed" => assert!(matches!(
                codex::status(Ok(&location)).unwrap(),
                Status::Absent
            )),
            _ => panic!("unknown fixture phase"),
        }
        return;
    }

    let root = temp_in(&env::temp_dir());
    let unrelated = Endpoint::new([]);
    let auth = Endpoint::new([
        // A fresh one-hour token keeps this login test off the expiry/refresh boundary.
        Reply::json(format!(
            r#"{{"access_token":"{ACCESS_TOKEN}","refresh_token":"{REFRESH_TOKEN}","expires_in":3600}}"#
        )),
        // Revocation is optional: if attempted, a 307 must not forward credentials.
        Reply::redirect(format!("{}/unrelated-origin", unrelated.root())),
    ]);
    let catalog = Endpoint::new([Reply::json(
        r#"{"models":[{"slug":"fixture-codex-model","display_name":"Fixture Codex","visibility":"list"}]}"#,
    )]);
    for phase in ["save", "use", "removed"] {
        in_isolation(root.path(), |command| {
            command
                .env(PHASE, phase)
                .env(AUTH_URL_VARIABLE, auth.root())
                .env(base_url_variable(HttpProvider::Codex), catalog.root());
        });
    }
    let outbound = auth.finish();
    let exchange = outbound
        .iter()
        .find(|request| request.line == "POST /oauth/token HTTP/1.1")
        .expect("authorization code exchange");
    assert!(
        exchange
            .body
            .split('&')
            .any(|pair| pair == format!("code={OAUTH_CODE}"))
    );
    assert!(
        outbound
            .iter()
            .all(|request| !request.contains(ACCESS_TOKEN))
    );
    assert!(unrelated.finish().iter().all(|request| {
        ![ACCESS_TOKEN, REFRESH_TOKEN, OAUTH_CODE]
            .iter()
            .any(|value| request.contains(value))
    }));
    let outbound = catalog.finish();
    let [listing] = outbound.as_slice() else {
        panic!("unexpected model catalog requests: {outbound:?}")
    };
    assert!(listing.line.starts_with("GET /models?"));
    assert_eq!(
        listing.header("authorization"),
        Some(format!("Bearer {ACCESS_TOKEN}").as_str())
    );
    assert!(!listing.contains(REFRESH_TOKEN));
}

fn submit_oauth_callback(prompt: &str) {
    let oauth = url::Url::parse(&env::var(AUTH_URL_VARIABLE).unwrap()).unwrap();
    let prompt_url = url::Url::parse(prompt).unwrap();
    assert_eq!(prompt_url.origin(), oauth.origin());
    assert_eq!(prompt_url.path(), "/oauth/authorize");
    let query: std::collections::BTreeMap<_, _> = prompt_url.query_pairs().collect();
    let callback = prompt_url.join(&query["redirect_uri"]).unwrap();
    let port = callback.port().unwrap();
    let mut browser = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    write!(browser, "GET {}?code={OAUTH_CODE}&state={} HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n", callback.path(), query["state"]).unwrap();
}

#[test]
fn prv_owns_saved_api_keys_survive_exit_and_removal_survives_restart() {
    const PHASE: &str = "BASE_CONTRACT_API_KEY_PHASE";
    if let Some(root) = child_root() {
        let location = location(&root);
        run(async {
            match env::var(PHASE).unwrap().as_str() {
                "save" => providers::save_key(
                    &location,
                    HttpProvider::Openai,
                    OPENAI_KEY.parse().unwrap(),
                )
                .await
                .unwrap(),
                "use" => {
                    let route = builtin(HttpProvider::Openai, &location);
                    let catalog = models::list(&route, Ok(&location)).await.unwrap();
                    assert!(
                        catalog
                            .iter()
                            .any(|model| model.slug.as_str() == "persisted-model")
                    );
                    providers::remove_key(&location, HttpProvider::Openai)
                        .await
                        .unwrap();
                }
                "removed" => assert!(
                    providers::list(&location)
                        .unwrap()
                        .keys
                        .iter()
                        .any(|key| key.provider() == HttpProvider::Openai
                            && key.source() == KeySource::Absent)
                ),
                _ => panic!("unknown fixture phase"),
            }
        });
        return;
    }
    let root = temp_in(&env::temp_dir());
    let catalog = Endpoint::new([Reply::json(r#"{"data":[{"id":"persisted-model"}]}"#)]);
    for phase in ["save", "use", "removed"] {
        in_isolation(root.path(), |command| {
            command
                .env(PHASE, phase)
                .env(base_url_variable(HttpProvider::Openai), catalog.root());
        });
    }
    assert!(
        catalog
            .finish()
            .iter()
            .any(|request| request.header("authorization")
                == Some(format!("Bearer {OPENAI_KEY}").as_str()))
    );
}

#[test]
fn prv_credential_use_oauth_exchange_does_not_forward_a_code_to_an_unrelated_origin() {
    if let Some(root) = child_root() {
        run(async {
            let _ = codex::login_with(
                &location(&root),
                None,
                None::<fn(&OsStr) -> std::future::Ready<io::Result<()>>>,
                CallbackPort::Ephemeral,
                |prompt| submit_oauth_callback(&prompt.url),
            )
            .await;
        });
        return;
    }
    let root = temp_in(&env::temp_dir());
    let unrelated = Endpoint::new([]);
    let auth = Endpoint::new([Reply::redirect(format!(
        "{}/unrelated-origin",
        unrelated.root()
    ))]);
    in_isolation(root.path(), |command| {
        command.env(AUTH_URL_VARIABLE, auth.root());
    });
    assert!(auth.finish().iter().any(
        |request| request.line == "POST /oauth/token HTTP/1.1" && request.contains(OAUTH_CODE)
    ));
    assert!(
        unrelated
            .finish()
            .iter()
            .all(|request| !request.contains(OAUTH_CODE))
    );
}

// Expiry is state, not a wait or an assumption about the provider's eager-refresh margin.
fn expire_fixture_sign_in(location: &Location) {
    let path = location.path().join("codex.json");
    let mut stored: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    stored["expires_at"] = 1.into();
    fs::write(path, serde_json::to_vec(&stored).unwrap()).unwrap();
}

#[test]
fn prv_credential_use_refresh_does_not_forward_tokens_to_an_unrelated_origin() {
    if let Some(root) = child_root() {
        run(async {
            let location = location(&root);
            codex::login_with(
                &location,
                None,
                None::<fn(&OsStr) -> std::future::Ready<io::Result<()>>>,
                CallbackPort::Ephemeral,
                |prompt| submit_oauth_callback(&prompt.url),
            )
            .await
            .unwrap();
            expire_fixture_sign_in(&location);
            let route = builtin(HttpProvider::Codex, &location);
            let failure = models::list(&route, Ok(&location))
                .await
                .expect_err("refresh must reject the redirect");
            assert!(failure.contains("HTTP 307"));
            assert!(!failure.contains(REFRESH_TOKEN));
        });
        return;
    }
    let root = temp_in(&env::temp_dir());
    let unrelated = Endpoint::new([]);
    let auth = Endpoint::new([
        Reply::json(format!(
            r#"{{"access_token":"{ACCESS_TOKEN}","refresh_token":"{REFRESH_TOKEN}","expires_in":3600}}"#
        )),
        Reply::redirect(format!("{}/unrelated-origin", unrelated.root())),
    ]);
    let model = Endpoint::new([]);
    in_isolation(root.path(), |command| {
        command
            .env(AUTH_URL_VARIABLE, auth.root())
            .env(base_url_variable(HttpProvider::Codex), model.root());
    });
    assert!(
        auth.finish()
            .iter()
            .any(|request| request.body.contains("grant_type=refresh_token")
                && request.contains(REFRESH_TOKEN))
    );
    assert!(model.finish().is_empty());
    assert!(
        unrelated
            .finish()
            .iter()
            .all(|request| !request.contains(REFRESH_TOKEN))
    );
}

#[test]
fn prv_scrub_direct_codex_turn_protects_the_refresh_token_rotated_after_client_creation() {
    const ROTATED: &str = "fixture-rotated-refresh-token-17f";
    const MODEL: &str = "fixture-codex-model";
    if let Some(root) = child_root() {
        run(async {
            use artifactize_provider::llm::Client;

            let location = location(&root);
            codex::login_with(
                &location,
                None,
                None::<fn(&OsStr) -> std::future::Ready<io::Result<()>>>,
                CallbackPort::Ephemeral,
                |prompt| submit_oauth_callback(&prompt.url),
            )
            .await
            .unwrap();
            let model = MODEL.parse().unwrap();
            let client = Client::at(
                builtin(HttpProvider::Codex, &location),
                &model,
                Ok(location.clone()),
            )
            .unwrap();
            expire_fixture_sign_in(&location);
            let mut caller = driver::Caller::default();
            let answer = driver::ask(&client, &model, &mut caller).await.unwrap();
            let artifactize_provider::llm::driver::Answer::Final(answer) = answer else {
                panic!("expected a completed Codex turn");
            };
            let text = artifactize_provider::llm::driver::text(&answer);
            assert!(text.starts_with("before ") && text.ends_with(" after"));
            assert!(!text.contains(ROTATED));
            assert!(!caller.delivered_text().contains(ROTATED));
            let cleaned =
                Inventory::read(None, Some(&location)).scrub(&format!("before {ROTATED} after"));
            assert!(cleaned.starts_with("before ") && cleaned.ends_with(" after"));
            assert!(!cleaned.contains(ROTATED));
        });
        return;
    }
    let root = temp_in(&env::temp_dir());
    let auth = Endpoint::new([
        Reply::json(format!(
            r#"{{"access_token":"{ACCESS_TOKEN}","refresh_token":"{REFRESH_TOKEN}","expires_in":3600}}"#
        )),
        Reply::json(format!(
            r#"{{"access_token":"{ACCESS_TOKEN}","refresh_token":"{ROTATED}","expires_in":3600}}"#
        )),
    ]);
    let answer = serde_json::json!({
        "type":"response.completed", "sequence_number":0, "response":{
            "id":"resp_fixture", "object":"response", "created_at":1, "model":MODEL, "status":"completed",
            "output":[{"type":"message","id":"msg_fixture","role":"assistant","status":"completed",
                "content":[{"type":"output_text","text":format!("before {ROTATED} after"),"annotations":[]}] }],
        },
    });
    let model = Endpoint::new([Reply::sse(format!("data: {answer}\n\n"))]);
    in_isolation(root.path(), |command| {
        command
            .env(AUTH_URL_VARIABLE, auth.root())
            .env(base_url_variable(HttpProvider::Codex), model.root());
    });
    assert!(
        auth.finish()
            .iter()
            .any(|request| request.body.contains("grant_type=refresh_token")
                && request.contains(REFRESH_TOKEN))
    );
    assert!(
        model
            .finish()
            .iter()
            .all(|request| !request.contains(REFRESH_TOKEN) && !request.contains(ROTATED))
    );
}
