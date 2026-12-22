use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use artifactize_provider::{
    agents::{self, AGENTS, API_PROVIDERS, Chat, Harness, Review, SignIn},
    auth::{
        Location,
        codex::{self, AUTH_URL_VARIABLE, CODEX_HOME_VARIABLE, FileExpiry, Status},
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
// A synthetic, unsigned JWT with only the account claim the Codex backend needs; it names no
// expiry, so it never expires.
const ACCESS_TOKEN: &str = "fixture.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9hY2NvdW50X2lkIjoiZml4dHVyZS1hY2NvdW50In19.signature";
// The same account's access token that expired in 1970, so it is refreshed before any use.
const EXPIRED_TOKEN: &str = "fixture.eyJleHAiOjEsImh0dHBzOi8vYXBpLm9wZW5haS5jb20vYXV0aCI6eyJjaGF0Z3B0X2FjY291bnRfaWQiOiJmaXh0dXJlLWFjY291bnQifX0.signature";
const REFRESH_TOKEN: &str = "fixture-refresh-token-63e";
const ROTATED: &str = "fixture-rotated-refresh-token-17f";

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
        "provider::prv_owns_prv_credential_use_prv_no_process_prv_scrub_codex_uses_the_codex_clis_sign_in_in_place" => prv_owns_prv_credential_use_prv_no_process_prv_scrub_codex_uses_the_codex_clis_sign_in_in_place(),
        "provider::prv_agent_catalog_prv_no_process_one_static_list_of_agents_and_api_providers" => prv_agent_catalog_prv_no_process_one_static_list_of_agents_and_api_providers(),
        "provider::prv_owns_saved_api_keys_survive_exit_and_removal_survives_restart" => prv_owns_saved_api_keys_survive_exit_and_removal_survives_restart(),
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
    // The Codex CLI's store of this case, never the developer's.
    command.env(CODEX_HOME_VARIABLE, codex_home(root));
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
            EXPIRED_TOKEN,
            REFRESH_TOKEN,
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

/// The Codex home every isolated case of `root` runs with.
fn codex_home(root: &Path) -> PathBuf {
    root.join("codex home")
}

/// Sign the Codex CLI in, as `codex login` saves it, with `access` and [`REFRESH_TOKEN`].
fn codex_signed_in(root: &Path, access: &str) {
    let home = codex_home(root);
    fs::create_dir_all(&home).unwrap();
    let store = serde_json::json!({
        "OPENAI_API_KEY": null,
        "tokens": {
            "id_token": "fixture-id-token",
            "access_token": access,
            "refresh_token": REFRESH_TOKEN,
            "account_id": "fixture-account",
        },
        "last_refresh": "2026-10-01T00:00:00Z",
    });
    fs::write(home.join("auth.json"), store.to_string()).unwrap();
}

fn codex_store(root: &Path) -> serde_json::Value {
    serde_json::from_slice(&fs::read(codex_home(root).join("auth.json")).unwrap()).unwrap()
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
fn prv_owns_prv_credential_use_prv_no_process_prv_scrub_codex_uses_the_codex_clis_sign_in_in_place()
{
    const PHASE: &str = "BASE_CONTRACT_CODEX_PHASE";
    if let Some(root) = child_root() {
        let location = location(&root);
        match env::var(PHASE).unwrap().as_str() {
            "use" => {
                assert!(matches!(
                    codex::status().unwrap(),
                    Status::File {
                        expiry: FileExpiry::Usable { .. },
                        ..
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
                    let cleaned = Inventory::read(Some(&location)).scrub(&text);
                    assert!(cleaned.starts_with("start ") && cleaned.ends_with(" end"));
                    assert!(!cleaned.contains(ACCESS_TOKEN) && !cleaned.contains(REFRESH_TOKEN));
                    let status = serde_json::to_string(&codex::status().unwrap()).unwrap();
                    assert!(!status.contains(ACCESS_TOKEN) && !status.contains(REFRESH_TOKEN));
                });
            }
            "removed" => run(async {
                assert!(matches!(codex::status().unwrap(), Status::Absent));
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
                    assert!(models::list(&route, Ok(&location)).await.is_err());
                }
            }),
            _ => panic!("unknown fixture phase"),
        }
        return;
    }

    let root = temp_in(&env::temp_dir());
    codex_signed_in(root.path(), ACCESS_TOKEN);
    let before = codex_store(root.path());
    let auth = Endpoint::new([]);
    let catalog = Endpoint::new([Reply::json(
        r#"{"models":[{"slug":"fixture-codex-model","display_name":"Fixture Codex","visibility":"list"}]}"#,
    )]);
    let removed_catalog = Endpoint::new([]);
    in_isolation(root.path(), |command| {
        command
            .env(PHASE, "use")
            .env(AUTH_URL_VARIABLE, auth.root())
            .env(base_url_variable(HttpProvider::Codex), catalog.root());
    });
    // A usable sign-in is only read: the Codex CLI's store is left as it was.
    assert_eq!(codex_store(root.path()), before);
    // Signing out of the Codex CLI removes its store.
    fs::remove_file(codex_home(root.path()).join("auth.json")).unwrap();
    in_isolation(root.path(), |command| {
        command
            .env(PHASE, "removed")
            .env(AUTH_URL_VARIABLE, auth.root())
            .env(
                base_url_variable(HttpProvider::Codex),
                removed_catalog.root(),
            );
    });
    let _ = (auth.finish(), removed_catalog.finish());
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

#[test]
fn prv_agent_catalog_prv_no_process_one_static_list_of_agents_and_api_providers() {
    if child_root().is_some() {
        // Each CLI's program, its self-update command and, where it speaks ACP itself, the
        // arguments that start that; the others chat through the adapter artifactize builds
        // in. Written out here, so that a wrong or missing entry fails.
        const BUILT_IN_ADAPTER: Chat = Chat::Bundled;
        const DOCUMENTED: &[(&str, &str, &[&str], Chat)] = &[
            ("claude", "claude", &["update"], BUILT_IN_ADAPTER),
            ("codex", "codex", &["update"], BUILT_IN_ADAPTER),
            (
                "antigravity",
                "agy",
                &["update"],
                Chat::Native { args: &["acp"] },
            ),
            (
                "opencode",
                "opencode",
                &["upgrade"],
                Chat::Native { args: &["acp"] },
            ),
            (
                "copilot",
                "copilot",
                &["update"],
                Chat::Native { args: &["--acp"] },
            ),
            (
                "cursor",
                "cursor-agent",
                &["update"],
                Chat::Native { args: &["acp"] },
            ),
            (
                "goose",
                "goose",
                &["update"],
                Chat::Native { args: &["acp"] },
            ),
            ("pi", "pi", &["update", "--self"], BUILT_IN_ADAPTER),
        ];
        let ids: Vec<&str> = AGENTS.iter().map(|agent| agent.id).collect();
        let documented: Vec<&str> = DOCUMENTED.iter().map(|(id, ..)| *id).collect();
        assert_eq!(ids, documented, "one entry per agent");
        for (agent, &(_, program, update, chat)) in AGENTS.iter().zip(DOCUMENTED) {
            assert_eq!(agent.program, program, "{agent:?}");
            assert_eq!(agent.update, Some(update), "{agent:?}");
            assert_eq!(agent.chat, chat, "{agent:?}");
            // One list for both stacks: Chat finds an agent by its ID and Review by its
            // harness, below, and both ways lead to this same entry.
            assert_eq!(agents::agent(agent.id), Some(agent));
            match agent.sign_in {
                SignIn::Commands {
                    status,
                    login,
                    logout,
                } => {
                    assert!(
                        !status.is_empty() && !login.is_empty() && !logout.is_empty(),
                        "{agent:?}"
                    );
                }
                SignIn::Acp { login } => assert!(!login.is_empty(), "{agent:?}"),
                SignIn::Terminal { command } => assert!(!command.trim().is_empty(), "{agent:?}"),
            }
            match agent.review {
                Review::Harness(harness) => assert_eq!(agents::reviewer(harness), agent),
                Review::ChatOnly { reason } => assert!(!reason.trim().is_empty(), "{agent:?}"),
            }
        }
        // Each reviewer harness belongs to an agent of the list.
        for harness in [Harness::ClaudeCode, Harness::Codex, Harness::Antigravity] {
            assert!(ids.contains(&agents::reviewer(harness).id));
        }
        // The providers artifactize calls itself, each once.
        let providers: Vec<_> = API_PROVIDERS.iter().map(|api| api.provider).collect();
        assert_eq!(
            providers,
            [
                HttpProvider::Openai,
                HttpProvider::Anthropic,
                HttpProvider::Gemini
            ]
        );
        return;
    }

    // Every program the catalog names waits on the PATH: reading the catalog starts none of them.
    let root = temp_in(&env::temp_dir());
    let programs: Vec<&str> = AGENTS.iter().map(|agent| agent.program).collect();
    for directory in [
        root.path().join("agent commands"),
        root.path().join("fake home").join(".local").join("bin"),
    ] {
        fs::create_dir_all(&directory).unwrap();
        platform::agent_shims(&directory, &programs);
    }
    in_isolation(root.path(), |_| {});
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
fn prv_credential_use_refresh_does_not_forward_tokens_to_an_unrelated_origin() {
    if let Some(root) = child_root() {
        run(async {
            let location = location(&root);
            assert!(matches!(codex::status().unwrap(), Status::File { .. }));
            let route = builtin(HttpProvider::Codex, &location);
            if let Err(error) = models::list(&route, Ok(&location)).await {
                assert!(!error.contains(REFRESH_TOKEN) && !error.contains(ACCESS_TOKEN));
            }
        });
        return;
    }
    let root = temp_in(&env::temp_dir());
    codex_signed_in(root.path(), EXPIRED_TOKEN);
    let before = codex_store(root.path());
    let unrelated = Endpoint::new([]);
    let auth = Endpoint::new([Reply::redirect(format!(
        "{}/unrelated-origin",
        unrelated.root()
    ))]);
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
            .all(|request| !request.contains(REFRESH_TOKEN) && !request.contains(EXPIRED_TOKEN))
    );
    // A failed refresh keeps the Codex CLI's sign-in as it was.
    assert_eq!(codex_store(root.path()), before);
}

#[test]
fn prv_scrub_direct_codex_turn_protects_the_refresh_token_rotated_after_client_creation() {
    const MODEL: &str = "fixture-codex-model";
    if let Some(root) = child_root() {
        run(async {
            use artifactize_provider::llm::Client;

            let location = location(&root);
            // The client exists before the expired sign-in is refreshed and rotated.
            let model = MODEL.parse().unwrap();
            let client = Client::at(
                builtin(HttpProvider::Codex, &location),
                &model,
                Ok(location.clone()),
            )
            .unwrap();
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
                Inventory::read(Some(&location)).scrub(&format!("before {ROTATED} after"));
            assert!(cleaned.starts_with("before ") && cleaned.ends_with(" after"));
            assert!(!cleaned.contains(ROTATED));
        });
        return;
    }
    let root = temp_in(&env::temp_dir());
    codex_signed_in(root.path(), EXPIRED_TOKEN);
    let auth = Endpoint::new([Reply::json(format!(
        r#"{{"access_token":"{ACCESS_TOKEN}","refresh_token":"{ROTATED}","expires_in":3600}}"#
    ))]);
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
    // The refresh is written back to the Codex CLI's store, which keeps the rest of it.
    let store = codex_store(root.path());
    assert_eq!(store["tokens"]["access_token"], ACCESS_TOKEN);
    assert_eq!(store["tokens"]["refresh_token"], ROTATED);
    assert_eq!(store["tokens"]["account_id"], "fixture-account");
    assert_eq!(store["tokens"]["id_token"], "fixture-id-token");
}
