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

const CHILD_CASE: &str = "BASE_CONTRACT_CHILD_CASE";
const OPENAI_KEY: &str = "fixture-openai-key-41a";
const ANTHROPIC_KEY: &str = "fixture-anthropic-key-5cb";
const GEMINI_KEY: &str = "fixture-gemini-key-598";
// A synthetic, unsigned JWT with only the account claim needed by Codex's login.
const ACCESS_TOKEN: &str = "fixture.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9hY2NvdW50X2lkIjoiZml4dHVyZS1hY2NvdW50In19.signature";
const REFRESH_TOKEN: &str = "fixture-refresh-token-63e";
const OAUTH_CODE: &str = "fixture-authorization-code";
const ROTATED: &str = "fixture-rotated-refresh-token-17f";
// The token endpoint declares the public lifetime; no credential file is opened by tests.
const EXPIRES_SOON: u64 = 1;

thread_local! { static CHILD_ROOT: std::cell::OnceCell<PathBuf> = const { std::cell::OnceCell::new() }; }

fn child_root() -> Option<PathBuf> {
    CHILD_ROOT.with(|root| root.get().cloned())
}

#[test]
#[ignore = "launched only by the provider contract fixture"]
fn isolated_case() {
    let Ok(case) = env::var(CHILD_CASE) else {
        return;
    };
    CHILD_ROOT.with(|root| root.set(env::current_dir().unwrap()).unwrap());
    match case.as_str() {
        "provider::prv_owns_prv_no_process_prv_no_domain_prv_credential_use_http_model_catalog" => prv_owns_prv_no_process_prv_no_domain_prv_credential_use_http_model_catalog(),
        "provider::prv_owns_prv_credential_use_prv_no_process_prv_scrub_oauth_persists_scopes_and_forgets_tokens" => prv_owns_prv_credential_use_prv_no_process_prv_scrub_oauth_persists_scopes_and_forgets_tokens(),
        "provider::prv_owns_saved_api_keys_survive_exit_and_removal_survives_restart" => prv_owns_saved_api_keys_survive_exit_and_removal_survives_restart(),
        "provider::prv_credential_use_oauth_exchange_does_not_forward_a_code_to_an_unrelated_origin" => prv_credential_use_oauth_exchange_does_not_forward_a_code_to_an_unrelated_origin(),
        "provider::prv_credential_use_refresh_does_not_forward_tokens_to_an_unrelated_origin" => prv_credential_use_refresh_does_not_forward_tokens_to_an_unrelated_origin(),
        "provider::prv_scrub_direct_codex_turn_protects_the_refresh_token_rotated_after_client_creation" => prv_scrub_direct_codex_turn_protects_the_refresh_token_rotated_after_client_creation(),
        "provider::driver::prv_owns_prv_tools_injected_prv_credential_use_driver_invokes_only_the_supplied_tool" => driver::prv_owns_prv_tools_injected_prv_credential_use_driver_invokes_only_the_supplied_tool(),
        "provider::driver::prv_withheld_managed_credentials_are_not_exported_in_listings_or_tool_arguments" => driver::prv_withheld_managed_credentials_are_not_exported_in_listings_or_tool_arguments(),
        "provider::driver::prv_scrub_remembers_a_credential_created_and_replaced_inside_a_tool_call" => driver::prv_scrub_remembers_a_credential_created_and_replaced_inside_a_tool_call(),
        "provider::driver::prv_scrub_short_key_authenticates_without_hiding_ordinary_text" => driver::prv_scrub_short_key_authenticates_without_hiding_ordinary_text(),
        "provider::driver::prv_scrub_inventory_and_stream_remove_multiple_managed_values" => driver::prv_scrub_inventory_and_stream_remove_multiple_managed_values(),
        "provider::driver::prv_scrub_cross_process_rotation_cannot_complete_a_key_in_delivery" => driver::prv_scrub_cross_process_rotation_cannot_complete_a_key_in_delivery(),
        "provider::driver::prv_scrub_interleaved_text_and_summaries_do_not_disclose_a_key" => driver::prv_scrub_interleaved_text_and_summaries_do_not_disclose_a_key(),
        "provider::driver::prv_tools_injected_driver_respects_a_callers_denial_of_an_offered_tool" => driver::prv_tools_injected_driver_respects_a_callers_denial_of_an_offered_tool(),
        "provider::driver::prv_credential_use_direct_turn_cannot_send_a_key_to_a_redirect_origin" => driver::prv_credential_use_direct_turn_cannot_send_a_key_to_a_redirect_origin(),
        "provider::driver::prv_credential_use_distinguishes_custom_endpoints_with_the_same_api" => driver::prv_credential_use_distinguishes_custom_endpoints_with_the_same_api(),
        "provider::driver::prv_withheld_redacts_escape_spellings_in_structured_answers" => driver::prv_withheld_redacts_escape_spellings_in_structured_answers(),
        _ => panic!("unknown provider fixture case {case}"),
    }
}

fn in_isolation(root: &Path, configure: impl FnOnce(&mut Command)) {
    let thread = std::thread::current();
    let test = thread.name().expect("libtest named this test thread");
    let shims = root.join("agent commands");
    let home = root.join("fake home");
    let absolute_bin = home.join(".local").join("bin");
    for directory in [&shims, &absolute_bin] {
        trap_agent_commands(directory);
    }
    let unexpected_proxy = Endpoint::new([]);
    let mut command = Command::new(env::current_exe().unwrap());
    // Never read the developer's credentials, auth imports or proxy configuration. If a
    // regression selects a non-loopback HTTP root, send it to a local rejecting proxy too.
    command
        .env_clear()
        .args(["--ignored", "--exact", "provider::isolated_case"])
        .current_dir(root)
        .env(CHILD_CASE, test)
        .env("PATH", &shims);
    for variable in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        command.env(variable, unexpected_proxy.root());
    }
    command.env("NO_PROXY", "127.0.0.1,localhost");
    platform::socket_environment(&mut command);
    platform::user_environment(&mut command, &home);
    configure(&mut command);
    let output = command.output().expect("run the isolated contract case");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout.contains("test provider::isolated_case ... ok"),
        "{stdout}\n{stderr}"
    );
    // Observe both PATH dispatch and lookup via a user-local absolute executable path.
    for directory in [&shims, &absolute_bin] {
        assert!(!directory.join("agent-invoked").try_exists().unwrap());
    }
    // The proxy keeps the fixture offline; only credential disclosure violates the contract.
    assert!(unexpected_proxy.finish().iter().all(|request| {
        [
            OPENAI_KEY,
            ANTHROPIC_KEY,
            GEMINI_KEY,
            ACCESS_TOKEN,
            REFRESH_TOKEN,
            OAUTH_CODE,
            driver::ROUTE_KEY,
            driver::MID_CALL_KEY,
            driver::REPLACEMENT_KEY,
            ROTATED,
        ]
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

#[test]
#[ignore = "launched only by the in-flight API key fixture"]
fn rotate_key_payload() {
    let root = env::current_dir().unwrap();
    let location = location(&root);
    run(async {
        for key in [driver::MID_CALL_KEY, driver::REPLACEMENT_KEY] {
            providers::save_key(&location, HttpProvider::Gemini, key.parse().unwrap())
                .await
                .unwrap();
        }
    });
}

pub(super) fn rotate_in_process(root: &Path) {
    let mut command = Command::new(env::current_exe().unwrap());
    command.env_clear().current_dir(root).args([
        "--ignored",
        "--exact",
        "provider::rotate_key_payload",
    ]);
    platform::socket_environment(&mut command);
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
}

fn trap_agent_commands(directory: &Path) {
    fs::create_dir_all(directory).unwrap();
    platform::agent_shims(directory, &["claude", "codex", "gemini", "opencode", "pi"]);
}

fn location(root: &Path) -> Location {
    Location::beside(&root.join("profile")).unwrap()
}

#[test]
fn prv_owns_prv_no_process_prv_no_domain_prv_credential_use_http_model_catalog() {
    const REDIRECT_ONLY: &str = "BASE_CONTRACT_CATALOG_REDIRECT";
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
            if env::var_os(REDIRECT_ONLY).is_some() {
                // Use a fresh process and endpoint so a valid cache cannot hide the redirect.
                let _ = models::list(&openai, Ok(&location)).await;
                return;
            }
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

            // Gemini fetches model IDs over HTTP and supplements them with static
            // effort metadata. Exercise both paths under the PRV-NO-PROCESS shims.
            let gemini = builtin(HttpProvider::Gemini, &location);
            let gemini_models = models::list(&gemini, Ok(&location)).await.unwrap();
            let [model] = gemini_models.as_slice() else {
                panic!("unexpected catalog: {gemini_models:?}");
            };
            assert_eq!(model.slug.as_str(), "gemini-3-pro-fixture");
            assert!(
                !model.efforts.is_empty(),
                "PRV-NO-PROCESS: the HTTP catalog was enriched with static effort data"
            );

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
    crate::support::workspace_config(root.path());
    let anthropic = Endpoint::new([Reply::json(
        r#"{"data":[{"id":"second-provider-model","display_name":"Other model"}],"has_more":false}"#,
    )]);
    let openai = Endpoint::new([Reply::json(
        r#"{"data":[{"id":"verify-acp-chat.artf","name":".artf / ACP / Chat / Verify"}]}"#,
    )]);
    let gemini = Endpoint::new([Reply::json(
        r#"{"models":[{"name":"models/gemini-3-pro-fixture","displayName":"Gemini fixture"}]}"#,
    )]);
    let redirected = Endpoint::new([Reply::redirect(format!(
        "{}/unrelated-origin",
        anthropic.root()
    ))]);
    in_isolation(root.path(), |command| {
        command
            .env(
                base_url_variable(HttpProvider::Openai),
                format!("{}/v1", openai.root()),
            )
            .env(base_url_variable(HttpProvider::Anthropic), anthropic.root())
            .env(base_url_variable(HttpProvider::Gemini), gemini.root())
            .env(
                providers::key_variable(HttpProvider::Anthropic).unwrap(),
                ANTHROPIC_KEY,
            )
            .env(
                providers::key_variable(HttpProvider::Gemini).unwrap(),
                GEMINI_KEY,
            );
    });

    in_isolation(root.path(), |command| {
        command.env(REDIRECT_ONLY, "1").env(
            base_url_variable(HttpProvider::Openai),
            format!("{}/v1", redirected.root()),
        );
    });
    for requests in [openai.finish(), redirected.finish()] {
        let catalog = requests
            .iter()
            .find(|request| request.method_path() == ("GET", "/v1/models"))
            .expect("OpenAI catalog at the configured endpoint");
        assert_eq!(
            catalog.header("authorization"),
            Some(format!("Bearer {OPENAI_KEY}").as_str())
        );
        assert!(
            requests
                .iter()
                .all(|request| !request.contains(ANTHROPIC_KEY) && !request.contains(GEMINI_KEY))
        );
    }
    let outbound = anthropic.finish();
    let catalog = outbound
        .iter()
        .find(|request| request.method_path() == ("GET", "/v1/models"))
        .expect("Anthropic catalog traffic");
    assert_eq!(catalog.header("x-api-key"), Some(ANTHROPIC_KEY));
    assert!(
        outbound
            .iter()
            .all(|request| { !request.contains(OPENAI_KEY) && !request.contains(GEMINI_KEY) })
    );
    let outbound = gemini.finish();
    let catalog = outbound
        .iter()
        .find(|request| request.method_path() == ("GET", "/v1beta/models"))
        .expect("Gemini catalog traffic");
    assert!(catalog.contains(GEMINI_KEY));
    assert!(
        outbound
            .iter()
            .all(|request| { !request.contains(OPENAI_KEY) && !request.contains(ANTHROPIC_KEY) })
    );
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
            "removed" => run(async {
                assert!(matches!(
                    codex::status(Ok(&location)).unwrap(),
                    Status::Absent
                ));
                if let Some(route) = HttpRoute::resolve(
                    &DirectBackend::Builtin {
                        provider: HttpProvider::Codex,
                    },
                    Ok(&location),
                    "for the removed credential contract",
                )
                .ok()
                .flatten()
                {
                    let _ = models::list(&route, Ok(&location)).await;
                }
            }),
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
    let removed_catalog = Endpoint::new([]);
    let removed_auth = Endpoint::new([]);
    for (phase, catalog, auth) in [
        ("save", &catalog, &auth),
        ("use", &catalog, &auth),
        ("removed", &removed_catalog, &removed_auth),
    ] {
        in_isolation(root.path(), |command| {
            command
                .env(PHASE, phase)
                .env(AUTH_URL_VARIABLE, auth.root())
                .env(base_url_variable(HttpProvider::Codex), catalog.root());
        });
    }
    assert!(
        removed_catalog
            .finish()
            .into_iter()
            .chain(removed_auth.finish())
            .all(|request| { !request.contains(ACCESS_TOKEN) && !request.contains(REFRESH_TOKEN) })
    );
    let outbound = auth.finish();
    let exchange = outbound
        .iter()
        .find(|request| request.method_path() == ("POST", "/oauth/token"))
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
    assert!(listing.method_path() == ("GET", "/models"));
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
                "removed" => {
                    assert!(
                        providers::list(&location)
                            .unwrap()
                            .keys
                            .iter()
                            .any(|key| key.provider() == HttpProvider::Openai
                                && key.source() == KeySource::Absent)
                    );
                    assert!(
                        providers::key(HttpProvider::Openai, Ok(&location))
                            .unwrap()
                            .is_none()
                    );
                    if let Some(route) = HttpRoute::resolve(
                        &DirectBackend::Builtin {
                            provider: HttpProvider::Openai,
                        },
                        Ok(&location),
                        "for the removed credential contract",
                    )
                    .ok()
                    .flatten()
                    {
                        let _ = models::list(&route, Ok(&location)).await;
                    }
                }
                _ => panic!("unknown fixture phase"),
            }
        });
        return;
    }
    let root = temp_in(&env::temp_dir());
    let catalog = Endpoint::new([Reply::json(r#"{"data":[{"id":"persisted-model"}]}"#)]);
    let removed = Endpoint::new([]);
    for (phase, catalog) in [("save", &catalog), ("use", &catalog), ("removed", &removed)] {
        in_isolation(root.path(), |command| {
            command
                .env(PHASE, phase)
                .env(base_url_variable(HttpProvider::Openai), catalog.root());
        });
    }
    assert!(
        removed
            .finish()
            .iter()
            .all(|request| !request.contains(OPENAI_KEY))
    );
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
    assert!(
        auth.finish()
            .iter()
            .any(|request| request.method_path() == ("POST", "/oauth/token")
                && request.contains(OAUTH_CODE))
    );
    assert!(
        unrelated
            .finish()
            .iter()
            .all(|request| !request.contains(OAUTH_CODE))
    );
}

async fn await_fixture_expiry(location: &Location) {
    use std::time::{Duration, Instant};

    // Wait on the actual, public state transition for the declared short OAuth lifetime.
    // Check the state first: host scheduling cannot make a completed expiry fail.
    let deadline = Instant::now() + Duration::from_secs(EXPIRES_SOON + 2);
    loop {
        match codex::status(Ok(location)).unwrap() {
            Status::Stored {
                expiry: StoredExpiry::Expired { .. },
            } => return,
            Status::Stored {
                expiry: StoredExpiry::Usable { .. },
            } => (),
            state => panic!("expected the fixture sign-in: {state:?}"),
        }
        assert!(Instant::now() < deadline, "fixture token did not expire");
        std::thread::park_timeout(Duration::from_millis(10));
    }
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
            await_fixture_expiry(&location).await;
            let route = builtin(HttpProvider::Codex, &location);
            if let Err(error) = models::list(&route, Ok(&location)).await {
                assert!(!error.contains(REFRESH_TOKEN) && !error.contains(ACCESS_TOKEN));
            }
        });
        return;
    }
    let root = temp_in(&env::temp_dir());
    let unrelated = Endpoint::new([]);
    let auth = Endpoint::new([
        Reply::json(format!(
            r#"{{"access_token":"{ACCESS_TOKEN}","refresh_token":"{REFRESH_TOKEN}","expires_in":{EXPIRES_SOON}}}"#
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
    assert!(
        model
            .finish()
            .iter()
            .all(|request| !request.contains(REFRESH_TOKEN))
    );
    assert!(
        unrelated
            .finish()
            .iter()
            .all(|request| !request.contains(REFRESH_TOKEN) && !request.contains(ACCESS_TOKEN))
    );
}

#[test]
fn prv_scrub_direct_codex_turn_protects_the_refresh_token_rotated_after_client_creation() {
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
            await_fixture_expiry(&location).await;
            let mut caller = driver::Caller::default();
            let answer = driver::ask(&client, &model, &mut caller).await.unwrap();
            let artifactize_provider::llm::driver::Answer::Final(answer) = answer else {
                panic!("expected a completed Codex turn");
            };
            let text = artifactize_provider::llm::driver::text(&answer);
            assert!(text.starts_with("before ") && text.ends_with(" after"));
            for value in [REFRESH_TOKEN, ROTATED] {
                assert!(!text.contains(value));
                assert!(!caller.delivered_text().contains(value));
            }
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
            r#"{{"access_token":"{ACCESS_TOKEN}","refresh_token":"{REFRESH_TOKEN}","expires_in":{EXPIRES_SOON}}}"#
        )),
        Reply::json(format!(
            r#"{{"access_token":"{ACCESS_TOKEN}","refresh_token":"{ROTATED}","expires_in":3600}}"#
        )),
    ]);
    let answer = serde_json::json!({
        "type":"response.completed", "sequence_number":0, "response":{
            "id":"resp_fixture", "object":"response", "created_at":1, "model":MODEL, "status":"completed",
            "output":[{"type":"message","id":"msg_fixture","role":"assistant","status":"completed",
                "content":[{"type":"output_text","text":format!("before {REFRESH_TOKEN} then {ROTATED} after"),"annotations":[]}] }],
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
