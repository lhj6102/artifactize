use std::{
    env,
    ffi::OsStr,
    io,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

use artifactize_provider::{
    auth::{
        Location,
        codex::{self, AUTH_URL_VARIABLE, CallbackPort},
        providers::{self, Custom, KeyChange},
    },
    llm::{
        Client, EndpointApi, Failure, HttpRoute,
        delivery::{DeliveryKind, DeliveryState},
        driver::{
            self, Answer, CompletionRequest, Driver, Event, Handler, Options, Outcome, ToolCall,
            ToolContext, ToolDefinition, ToolResultContent, Tools,
        },
        models,
    },
    names::{DirectBackend, HttpProvider, ModelId},
    secret::Inventory,
};

use rig_core::message::{AssistantContent, ReasoningContent};

use super::{
    ACCESS_TOKEN, ANTHROPIC_KEY, Endpoint, OPENAI_KEY, REFRESH_TOKEN, Reply, child_root,
    in_isolation, location, submit_oauth_callback,
};
use crate::support::{run, temp_in};

const MODEL: &str = "fixture-direct-model";
pub(super) const ROUTE_KEY: &str = "fixture-direct-key-398";
const OFFERED: &str = "record_fixture";
const UNOFFERED: &str = "write";
const TOOL_RESULT: &str = "fixture-result-from-the-caller";
const TOOL_DENIED: &str = "fixture caller denied this operation";
pub(super) const MID_CALL_KEY: &str = "fixture-key-only-known-mid-call";
pub(super) const REPLACEMENT_KEY: &str = "fixture-key-after-rotation";
// Liveness bound for a failed request; no assertion depends on time passing.
const TURN_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(super) struct Caller {
    calls: Vec<(String, serde_json::Value)>,
    invocations: Vec<serde_json::Value>,
    unoffered: std::cell::RefCell<Vec<String>>,
    deny: bool,
    deltas: String,
    completions: Vec<String>,
    results: Vec<serde_json::Value>,
    failures: Vec<bool>,
    attempts: Vec<serde_json::Value>,
    output: Vec<serde_json::Value>,
    output_arguments: Vec<serde_json::Value>,
    ordered_output: Vec<String>,
    delivery: Vec<String>,
    ordered_delivery: String,
    incoming_history: Vec<serde_json::Value>,
    batches: Vec<serde_json::Value>,
    rotate: Option<std::path::PathBuf>,
    rotate_on_delta: Option<(std::path::PathBuf, std::sync::mpsc::Sender<()>)>,
}

impl Caller {
    pub(super) fn delivered_text(&self) -> String {
        format!("{}{}", self.deltas, self.completions.concat())
    }
}

impl Handler for Caller {
    fn event(&mut self, event: Event<'_>) {
        match &event {
            Event::Attempt(attempt) => self.attempts.push(serde_json::to_value(attempt).unwrap()),
            Event::Output { response, .. } => {
                self.output.push(serde_json::to_value(response).unwrap());
                self.ordered_output.push(display_text(&response.choice));
                self.output_arguments
                    .extend(response.choice.iter().filter_map(|item| match item {
                        AssistantContent::ToolCall(call) => Some(call.function.arguments.clone()),
                        _ => None,
                    }));
            }
            Event::Delivery(delivery) => {
                self.delivery.push(format!("{delivery:?}"));
                self.ordered_delivery.push_str(&delivery.text);
            }
            Event::Tool { result, failed, .. } => {
                self.results.push(serde_json::to_value(result).unwrap());
                self.failures.push(*failed);
            }
            Event::ToolBatch { results, .. } => {
                self.batches.push(serde_json::to_value(results).unwrap())
            }
        }
        if let Event::Delivery(delivery) = event
            && delivery.kind == DeliveryKind::Text
        {
            match delivery.state {
                DeliveryState::Delta => {
                    self.deltas.push_str(&delivery.text);
                    if let Some((root, release)) = self.rotate_on_delta.take() {
                        super::rotate_in_process(&root);
                        release.send(()).unwrap();
                    }
                }
                DeliveryState::Complete => self.completions.push(delivery.text),
                DeliveryState::Interrupted => (),
            }
        }
    }

    fn before_tool_replies(&mut self, request: &mut CompletionRequest) {
        self.incoming_history
            .push(serde_json::to_value(request).unwrap());
    }

    fn unavailable(&self, name: &str) -> String {
        self.unoffered.borrow_mut().push(name.to_owned());
        format!("Unknown tool {name:?}.")
    }

    async fn invoke(&mut self, call: &ToolCall, _: ToolContext<'_>) -> Result<Outcome, Failure> {
        self.invocations.push(serde_json::to_value(call).unwrap());
        self.calls.push((
            call.function.name.to_string(),
            call.function.arguments.clone(),
        ));
        if self.deny {
            return Ok(Outcome {
                content: vec![ToolResultContent::text(TOOL_DENIED)],
                failed: true,
            });
        }
        let result = if let Some(root) = &self.rotate {
            super::rotate_in_process(root);
            format!("{TOOL_RESULT}: {MID_CALL_KEY}")
        } else {
            TOOL_RESULT.to_owned()
        };
        Ok(Outcome {
            content: vec![ToolResultContent::text(result)],
            failed: false,
        })
    }
}

fn scenario(case: impl FnOnce(&Path)) {
    scenario_with(|_| {}, case);
}

fn scenario_with(configure: impl FnOnce(&mut Command), case: impl FnOnce(&Path)) {
    if let Some(root) = child_root() {
        case(&root);
    } else {
        let root = temp_in(&env::temp_dir());
        // PRV-NO-DOMAIN: tool turns and continuation are ordinary provider data even
        // from a directory with unrelated workspace/session/schedule files.
        crate::support::workspace_config(root.path());
        for name in ["chat-session.json", "verify-schedule.json"] {
            std::fs::write(root.path().join(name), "not a provider configuration").unwrap();
        }
        in_isolation(root.path(), |command| {
            command.env(
                providers::key_variable(HttpProvider::Anthropic).unwrap(),
                ANTHROPIC_KEY,
            );
            configure(command);
        });
    }
}

async fn client(endpoint: &Endpoint, location: &Location) -> (Client, ModelId) {
    configure_route(location, "fixture-direct", &endpoint.root(), ROUTE_KEY).await;
    connect_route(location, "fixture-direct")
}

async fn configure_route(location: &Location, name: &str, root: &str, key: &str) {
    providers::save_custom(
        location,
        name.parse().unwrap(),
        Custom::Endpoint {
            api: EndpointApi::OpenaiChat,
            url: root.parse().unwrap(),
            key: None,
        },
        KeyChange::Set(key.parse().unwrap()),
    )
    .await
    .unwrap();
}

fn connect_route(location: &Location, name: &str) -> (Client, ModelId) {
    let route = HttpRoute::resolve(
        &DirectBackend::Custom {
            name: name.parse().unwrap(),
        },
        Ok(location),
        "for the contract test",
    )
    .unwrap()
    .unwrap();
    let model = MODEL.parse().unwrap();
    let client = Client::at(route, &model, Ok(location.clone())).unwrap();
    (client, model)
}

fn chat_reply(chunks: &[(&str, &str)]) -> Reply {
    let mut body = String::new();
    for (delta, finish) in chunks {
        body.push_str(&format!(
            "data: {{\"id\":\"fixture-response\",\"object\":\"chat.completion.chunk\",\"model\":\"{MODEL}\",\"choices\":[{{\"index\":0,\"delta\":{delta},\"finish_reason\":{finish}}}]}}\n\n"
        ));
    }
    body.push_str("data: [DONE]\n\n");
    Reply::sse(body)
}

fn offered_request() -> CompletionRequest {
    let mut request = CompletionRequest::new("An ordinary caller prompt");
    request.tools.push(ToolDefinition {
        name: OFFERED.into(),
        description: "Record a string in the caller's test fixture.".into(),
        parameters: r#"{"type":"object","properties":{"payload":{"type":"string"}}}"#
            .parse()
            .unwrap(),
    });
    request
}

pub(super) async fn ask(
    client: &Client,
    model: &ModelId,
    caller: &mut Caller,
) -> Result<Answer, Failure> {
    ask_with_request(client, model, caller, &mut offered_request()).await
}

async fn ask_with_request(
    client: &Client,
    model: &ModelId,
    caller: &mut Caller,
    request: &mut CompletionRequest,
) -> Result<Answer, Failure> {
    drive(client, model, caller, request, Tools::Offered).await
}

async fn drive(
    client: &Client,
    model: &ModelId,
    caller: &mut Caller,
    request: &mut CompletionRequest,
    tools: Tools,
) -> Result<Answer, Failure> {
    let cancellation = Default::default();
    let options = Options {
        model,
        deadline: (Instant::now() + TURN_TIMEOUT).into(),
        cancellation: &cancellation,
        max_tokens: None,
        max_tool_calls: None,
    };
    Driver::new(client, options)
        .run(request, tools, caller)
        .await
}

#[test]
pub(super) fn prv_owns_prv_tools_injected_prv_credential_use_driver_invokes_only_the_supplied_tool()
{
    scenario(|root| {
        let canary = root.join("caller-owned.txt");
        std::fs::write(&canary, "owned by the caller").unwrap();
        let call = |index, id, name, arguments: serde_json::Value| {
            serde_json::json!({
                "index": index, "id": id, "type": "function",
                "function": {"name": name, "arguments": arguments.to_string()},
            })
        };
        let calls = serde_json::json!({"role":"assistant", "tool_calls":[
            call(0, "call-unknown", UNOFFERED, serde_json::json!({
                "path": canary, "content": "provider must not write this"
            })),
            call(1, "call-offered", OFFERED, serde_json::json!({"payload": "caller-owned-arg"})),
        ]})
        .to_string();
        let endpoint = Endpoint::new([
            chat_reply(&[(&calls, r#""tool_calls""#)]),
            chat_reply(&[(
                r#"{"role":"assistant","content":"fixture final answer"}"#,
                r#""stop""#,
            )]),
        ]);
        run(async {
            let (client, model) = client(&endpoint, &location(root)).await;
            let mut caller = Caller::default();
            let Answer::Final(answer) = ask(&client, &model, &mut caller).await.unwrap() else {
                panic!("expected a completed turn")
            };
            assert_eq!(driver::text(&answer), "fixture final answer");
            assert_eq!(
                caller.calls,
                [(
                    OFFERED.to_owned(),
                    serde_json::json!({"payload": "caller-owned-arg"})
                )]
            );
        });
        let outbound = endpoint.finish();
        let [prompt, continuation] = outbound.as_slice() else {
            panic!("unexpected turn traffic: {outbound:?}")
        };
        assert_eq!(prompt.method_path(), ("POST", "/chat/completions"));
        assert!(
            prompt.body.contains(OFFERED)
                && !prompt.body.contains(&format!("\"name\":\"{UNOFFERED}\""))
        );
        assert!(continuation.body.contains(TOOL_RESULT));
        assert_eq!(
            std::fs::read_to_string(canary).unwrap(),
            "owned by the caller"
        );
        for request in [prompt, continuation] {
            assert_eq!(
                request.header("authorization"),
                Some(format!("Bearer {ROUTE_KEY}").as_str())
            );
            assert!(!request.contains(ANTHROPIC_KEY));
        }
    });
}

fn call_reply(value: &str) -> Reply {
    call_with_arguments(serde_json::json!({"payload": value}))
}

fn call_with_arguments(arguments: serde_json::Value) -> Reply {
    let call = serde_json::json!({
        "role": "assistant",
        "tool_calls": [{
            "index": 0,
            "id": "call-fixture",
            "type": "function",
            "function": {
                "name": OFFERED,
                "arguments": arguments.to_string(),
            },
        }],
    });
    chat_reply(&[(&call.to_string(), r#""tool_calls""#)])
}

fn final_reply() -> Reply {
    chat_reply(&[(r#"{"content":"turn ended"}"#, r#""stop""#)])
}

#[test]
pub(super) fn prv_withheld_managed_credentials_are_not_exported_in_listings_or_tool_arguments() {
    let auth = Endpoint::new([Reply::json(format!(
        r#"{{"access_token":"{ACCESS_TOKEN}","refresh_token":"{REFRESH_TOKEN}","expires_in":3600}}"#
    ))]);
    scenario_with(
        |command| {
            command.env(AUTH_URL_VARIABLE, auth.root());
        },
        |root| {
            run(async {
                let location = location(root);
                providers::save_key(&location, HttpProvider::Openai, OPENAI_KEY.parse().unwrap())
                    .await
                    .unwrap();
                codex::login_with(
                    &location,
                    None,
                    None::<fn(&OsStr) -> std::future::Ready<io::Result<()>>>,
                    CallbackPort::Ephemeral,
                    |prompt| submit_oauth_callback(&prompt.url),
                )
                .await
                .unwrap();
                let protected = [
                    ROUTE_KEY,
                    OPENAI_KEY,
                    ANTHROPIC_KEY,
                    ACCESS_TOKEN,
                    REFRESH_TOKEN,
                ];
                protected_tool_rounds(&location, protected).await;
                mixed_tool_response_cannot_reassemble_a_credential(&location).await;
                short_credentials_are_withheld_from_tool_arguments(&location).await;

                let endpoint = Endpoint::new([Reply::json(
                    serde_json::json!({"data":[{
                        "id": "harmless-model-id", "name": format!("Provider echoes {ROUTE_KEY}")
                    }]})
                    .to_string(),
                )]);
                configure_route(&location, "model-echo", &endpoint.root(), ROUTE_KEY).await;
                let route = HttpRoute::resolve(
                    &DirectBackend::Custom {
                        name: "model-echo".parse().unwrap(),
                    },
                    Ok(&location),
                    "for the catalog metadata contract",
                )
                .unwrap()
                .unwrap();
                match models::list(&route, Ok(&location)).await {
                    Ok(models) => assert!(
                        models
                            .iter()
                            .all(|model| !model.display_name.contains(ROUTE_KEY))
                    ),
                    Err(error) => assert!(!error.contains(ROUTE_KEY)),
                }
                assert!(
                    endpoint
                        .finish()
                        .iter()
                        .any(|request| request.header("authorization")
                            == Some(format!("Bearer {ROUTE_KEY}").as_str()))
                );

                let error = providers::remove_custom(&location, &OPENAI_KEY.parse().unwrap())
                    .await
                    .unwrap_err();
                assert!(!error.contains(OPENAI_KEY));

                let escaped = ROUTE_KEY
                    .bytes()
                    .map(|byte| format!("%{byte:02X}"))
                    .collect::<String>();
                let echo_error = Endpoint::new([Reply::bad_request(
                    serde_json::json!({
                        "error":{"message": format!("Credential echo: {escaped}")}
                    })
                    .to_string(),
                )]);
                configure_route(&location, "error-echo", &echo_error.root(), ROUTE_KEY).await;
                let route = HttpRoute::resolve(
                    &DirectBackend::Custom {
                        name: "error-echo".parse().unwrap(),
                    },
                    Ok(&location),
                    "for the catalog error contract",
                )
                .unwrap()
                .unwrap();
                let error = models::list(&route, Ok(&location)).await.unwrap_err();
                assert!(!error.contains(&escaped) && !error.contains(ROUTE_KEY));
                assert!(!echo_error.finish().is_empty());

                // Explicitly asking for a named API key is distinct from listing credentials
                // (and does not allow the secrets of other providers or a sign-in to leave).
                for (name, expected) in [
                    (HttpProvider::Openai, OPENAI_KEY),
                    (HttpProvider::Anthropic, ANTHROPIC_KEY),
                ] {
                    let named = providers::key(name, Ok(&location)).unwrap().unwrap();
                    let wire = serde_json::to_string(&named).unwrap();
                    assert_eq!(named, expected.parse().unwrap());
                    assert!(
                        protected
                            .iter()
                            .filter(|&&value| value != expected)
                            .all(|value| !wire.contains(value))
                    );
                }
                // A listing also must not export a key copied into endpoint metadata.
                let collision = Endpoint::new([]);
                for (name, path) in [
                    ("literal", ROUTE_KEY),
                    ("escaped", "fixture-%64irect-key-398"),
                ] {
                    configure_route(
                        &location,
                        name,
                        &format!("{}/{path}", collision.root()),
                        ROUTE_KEY,
                    )
                    .await;
                }
                for public_view in [
                    serde_json::to_string(&providers::list(&location).unwrap()).unwrap(),
                    serde_json::to_string(&codex::status(Ok(&location)).unwrap()).unwrap(),
                ] {
                    assert!(protected.iter().all(|value| !public_view.contains(value)));
                    assert!(!public_view.contains("fixture-%64irect-key-398"));
                }
            })
        },
    );
}

async fn mixed_tool_response_cannot_reassemble_a_credential(location: &Location) {
    let (first, last) = OPENAI_KEY.split_at(OPENAI_KEY.len() / 2);
    for tools in [Tools::Offered, Tools::Disabled] {
        let text = serde_json::json!({"role": "assistant", "content": first}).to_string();
        let call = serde_json::json!({
            "tool_calls": [{
                "index": 0, "id": "fixture-call", "type": "function",
                "function": {"name": OFFERED, "arguments": serde_json::json!({"payload": last}).to_string()},
            }],
        }).to_string();
        let endpoint = Endpoint::new([
            chat_reply(&[(&text, "null"), (&call, r#""tool_calls""#)]),
            final_reply(),
        ]);
        let (client, model) = client(&endpoint, location).await;
        let mut caller = Caller::default();
        let mut request = offered_request();
        let answer = match drive(&client, &model, &mut caller, &mut request, tools).await {
            Ok(Answer::Final(answer)) => serde_json::to_string(&answer).unwrap(),
            Ok(Answer::ToolsDisabled) => String::new(),
            Err(failure) => failure.message,
        };
        if tools == Tools::Disabled {
            assert!(
                caller.invocations.is_empty(),
                "PRV-TOOLS-INJECTED: tools are disabled"
            );
        }
        // The caller must not be able to recover both halves, even if one appears
        // in delivery and the other in an invocation, replay, output, or diagnostic.
        let surfaces = [
            answer,
            caller.delivered_text(),
            caller.delivery.concat(),
            serde_json::to_string(&request).unwrap(),
            serde_json::to_string(&caller.output).unwrap(),
            serde_json::to_string(&caller.invocations).unwrap(),
            serde_json::to_string(&caller.attempts).unwrap(),
        ];
        assert!(
            !surfaces.iter().any(|text| text.contains(first))
                || !surfaces.iter().any(|text| text.contains(last))
        );
        assert!(!endpoint.finish().is_empty());
    }
}

async fn protected_tool_rounds(location: &Location, protected: [&str; 5]) {
    let escaped = "fixture-%6fpenai-key-41a";
    let json_escaped = r"fixture-\u006fpenai-key-41a";
    let (fragment, suffix) = OPENAI_KEY.split_at(OPENAI_KEY.len() / 2);
    for (reply, tools, allowed) in protected
        .into_iter()
        .flat_map(|value| {
            let accepted = serde_json::json!({
                "role": "assistant", "content": value,
                "tool_calls": [{
                    "index": 0, "id": "call-clean", "type": "function",
                    "function": {"name": OFFERED, "arguments": r#"{"payload":"clean input"}"#},
                }],
            })
            .to_string();
            [
                (call_reply(value), Tools::Offered, false),
                (
                    chat_reply(&[(&accepted, r#""tool_calls""#)]),
                    Tools::Offered,
                    false,
                ),
            ]
        })
        .chain([
            (call_reply(escaped), Tools::Offered, false),
            (call_reply(json_escaped), Tools::Offered, false),
            (
                call_with_arguments(serde_json::json!({"parts": [fragment, suffix]})),
                Tools::Offered,
                false,
            ),
            (
                call_with_arguments(serde_json::json!({"parts": [fragment, suffix]})),
                Tools::Disabled,
                false,
            ),
            (call_reply("clean input"), Tools::Disabled, false),
            (call_reply("clean input"), Tools::Offered, true),
        ])
    {
        let endpoint = Endpoint::new([reply, final_reply()]);
        let (client, model) = client(&endpoint, location).await;
        let mut caller = Caller::default();
        let mut request = offered_request();
        let result = drive(&client, &model, &mut caller, &mut request, tools).await;
        if tools == Tools::Disabled {
            assert!(
                caller.invocations.is_empty(),
                "PRV-TOOLS-INJECTED: tools are disabled"
            );
        } else if allowed {
            assert!(matches!(&result, Ok(Answer::Final(_))));
        }
        for arguments in caller
            .calls
            .iter()
            .map(|(_, args)| args)
            .chain(&caller.output_arguments)
        {
            assert_clean_arguments(arguments, &protected, &[escaped, json_escaped]);
        }
        let outward = match result {
            Ok(Answer::Final(answer)) => serde_json::to_string(&answer).unwrap(),
            Ok(Answer::ToolsDisabled) => String::new(),
            Err(failure) => failure.message,
        };
        for surface in [
            outward,
            caller.delivered_text(),
            serde_json::to_string(&request).unwrap(),
            format!(
                "{:?}{:?}{:?}",
                caller.output, caller.delivery, caller.incoming_history
            ),
            format!(
                "{:?}{:?}{:?}{:?}{:?}",
                caller.results,
                caller.batches,
                caller.attempts,
                caller.invocations,
                caller.unoffered
            ),
        ] {
            assert!(protected.iter().all(|secret| !surface.contains(secret)));
        }
        let outbound = endpoint.finish();
        assert!(!outbound.is_empty());
        for request in outbound {
            assert_eq!(
                request.header("authorization"),
                Some(format!("Bearer {ROUTE_KEY}").as_str())
            );
            assert!(protected[1..].iter().all(|value| !request.contains(value)));
        }
    }
}

fn assert_clean_arguments(args: &serde_json::Value, secrets: &[&str], spellings: &[&str]) {
    use serde_json::Value;
    fn strings<'a>(value: &'a Value, found: &mut Vec<&'a str>) {
        match value {
            Value::String(text) => found.push(text),
            Value::Array(items) => items.iter().for_each(|value| strings(value, found)),
            Value::Object(fields) => fields.values().for_each(|value| strings(value, found)),
            _ => {}
        }
    }
    let mut parts = Vec::new();
    // Read the handler's actual argument values, not ToolCall serialization.
    strings(args, &mut parts);
    let joined = parts.concat();
    assert!(
        secrets
            .iter()
            .chain(spellings)
            .all(|secret| !joined.contains(secret))
    );
}

#[test]
pub(super) fn prv_scrub_remembers_a_credential_created_and_replaced_inside_a_tool_call() {
    scenario(|root| {
        let endpoint = Endpoint::new([call_reply("ordinary payload"), final_reply()]);
        run(async {
            let location = location(root);
            let (client, model) = client(&endpoint, &location).await;
            let mut caller = Caller {
                rotate: Some(root.to_owned()),
                ..Caller::default()
            };
            let Answer::Final(answer) = ask(&client, &model, &mut caller).await.unwrap() else {
                panic!("expected a completed turn")
            };
            assert_eq!(driver::text(&answer), "turn ended");
            assert_eq!(caller.calls.len(), 1);
            let events = caller
                .results
                .iter()
                .chain(&caller.batches)
                .map(serde_json::Value::to_string)
                .collect::<Vec<_>>();
            assert!(
                events
                    .iter()
                    .all(|event| !event.contains(MID_CALL_KEY) && !event.contains(REPLACEMENT_KEY))
            );
        });
        let outbound = endpoint.finish();
        assert!(
            outbound
                .iter()
                .any(|request| request.body.contains(TOOL_RESULT))
        );
        assert!(
            outbound.iter().all(
                |request| !request.contains(MID_CALL_KEY) && !request.contains(REPLACEMENT_KEY)
            )
        );
    });
}

async fn short_credentials_are_withheld_from_tool_arguments(location: &Location) {
    use serde_json::json;
    for (key, arguments) in [
        ("step123", json!({"payload": "step123"})),
        ("step123", json!({"payload": "prestep123post"})),
        ("a", json!({"payload": [{"note": "Bearer %61"}]})),
        ("23", json!({"count": 23})),
        ("xyz", json!({"payload": {"xyz": "ordinary data"}})),
    ] {
        let endpoint = Endpoint::new([call_with_arguments(arguments), final_reply()]);
        configure_route(location, "short-key", &endpoint.root(), key).await;
        let (client, model) = connect_route(location, "short-key");
        let mut caller = Caller::default();
        let _ = ask(&client, &model, &mut caller).await;
        assert!(
            caller.calls.is_empty(),
            "PRV-WITHHELD: a managed short credential reached the tool invoker"
        );
        assert!(
            caller.output_arguments.is_empty(),
            "PRV-WITHHELD: the rejected arguments escaped through an output event"
        );
        let requests = endpoint.finish();
        assert!(requests.iter().any(|request| {
            request.header("authorization") == Some(format!("Bearer {key}").as_str())
        }));
    }

    // A one-character key must not make everyday arguments or field names unusable.
    let args = json!({"payload": "ordinary data"});
    let endpoint = Endpoint::new([call_with_arguments(args.clone()), final_reply()]);
    configure_route(location, "one-character-key", &endpoint.root(), "a").await;
    let (client, model) = connect_route(location, "one-character-key");
    let mut caller = Caller::default();
    assert!(matches!(
        ask(&client, &model, &mut caller).await,
        Ok(Answer::Final(_))
    ));
    assert_eq!(caller.calls, [(OFFERED.to_owned(), args)]);
    let _ = endpoint.finish();
}

#[test]
pub(super) fn prv_scrub_short_key_authenticates_without_hiding_ordinary_text() {
    scenario(|root| {
        const SHORT_KEY: &str = "step123"; // Seven characters are ordinary text.
        const SCRUB_KEY: &str = "token123"; // Eight characters must be scrubbed.
        const ORDINARY: &str = "step123 is done";
        let text = format!("{ORDINARY}: {SCRUB_KEY}, {ANTHROPIC_KEY}");
        let echoed = serde_json::json!({"role": "assistant", "content": text}).to_string();
        let endpoint = Endpoint::new([chat_reply(&[(&echoed, r#""stop""#)])]);
        run(async {
            let location = location(root);
            configure_route(&location, "local", &endpoint.root(), SHORT_KEY).await;
            providers::save_key(&location, HttpProvider::Openai, SCRUB_KEY.parse().unwrap())
                .await
                .unwrap();
            let inventory = Inventory::read(Some(&location), None);
            assert_eq!(inventory.diagnostic(ORDINARY, 100), ORDINARY);
            let scrubbed = inventory.scrub(&text);
            assert!(scrubbed.contains(ORDINARY));
            assert!(!scrubbed.contains(SCRUB_KEY));
            assert!(!scrubbed.contains(ANTHROPIC_KEY));

            let (client, model) = connect_route(&location, "local");
            let mut caller = Caller::default();
            let Answer::Final(answer) = ask(&client, &model, &mut caller).await.unwrap() else {
                panic!("expected a completed turn");
            };
            for visible in [
                driver::text(&answer),
                caller.deltas,
                caller.completions.concat(),
                serde_json::to_string(&caller.output).unwrap(),
            ] {
                assert!(visible.contains(ORDINARY));
                assert!(!visible.contains(SCRUB_KEY));
                assert!(!visible.contains(ANTHROPIC_KEY));
            }
        });
        let requests = endpoint.finish();
        let [request] = requests.as_slice() else {
            panic!("expected one direct turn request");
        };
        assert_eq!(request.method_path(), ("POST", "/chat/completions"));
        assert_eq!(request.header("authorization"), Some("Bearer step123"));
        assert!(!request.contains(SCRUB_KEY));
        assert!(!request.contains(ANTHROPIC_KEY));
    });
}

#[test]
pub(super) fn prv_scrub_inventory_and_stream_remove_multiple_managed_values() {
    scenario(|root| {
        let (first, last) = ROUTE_KEY.split_at(ROUTE_KEY.len() / 2);
        let head = format!(r#"{{"role":"assistant","content":"before {first}"}}"#);
        let tail = format!(
            r#"{{"content":"{last} then {OPENAI_KEY} and {ANTHROPIC_KEY} with {MID_CALL_KEY} and {REPLACEMENT_KEY} after"}}"#
        );
        let (reply, release) =
            chat_reply(&[(&head, "null"), (&tail, r#""stop""#)]).gate_after_first_event();
        let endpoint = Endpoint::new([reply]);
        run(async {
            let location = location(root);
            providers::save_key(&location, HttpProvider::Openai, OPENAI_KEY.parse().unwrap())
                .await
                .unwrap();
            let (client, model) = client(&endpoint, &location).await;
            let text = format!("before {ROUTE_KEY} then {OPENAI_KEY} and {ANTHROPIC_KEY} after");
            let inventory = Inventory::read(Some(&location), None);
            assert_scrubbed(&inventory.scrub(&text));

            let mut stream = inventory.stream();
            let mut collected = stream.push(&format!("before {first}"));
            collected.push_str(&stream.push(&format!(
                "{last} then {OPENAI_KEY} and {ANTHROPIC_KEY} after"
            )));
            collected.push_str(&stream.flush());
            assert_scrubbed(&collected);

            let mut caller = Caller {
                rotate_on_delta: Some((root.to_owned(), release)),
                ..Caller::default()
            };
            let Answer::Final(answer) = ask(&client, &model, &mut caller).await.unwrap() else {
                panic!("expected a completed turn")
            };
            let answer = driver::text(&answer);
            assert_scrubbed(&answer);
            let output = serde_json::to_string(&caller.output).unwrap();
            assert!(
                output.contains("before ") && output.contains(" after"),
                "PRV-WITHHELD: the fixture's response reached the structured output callback"
            );
            for visible in [
                &answer,
                &caller.deltas,
                &caller.completions.concat(),
                &output,
            ] {
                for value in [
                    ROUTE_KEY,
                    OPENAI_KEY,
                    ANTHROPIC_KEY,
                    MID_CALL_KEY,
                    REPLACEMENT_KEY,
                ] {
                    assert!(
                        !visible.contains(value),
                        "PRV-WITHHELD: managed credential survived in an answer or event"
                    );
                }
            }
        });
    });
}

#[test]
pub(super) fn prv_scrub_cross_process_rotation_cannot_complete_a_key_in_delivery() {
    scenario(|root| {
        // The prefix is longer than the keys the turn knows about initially.
        let (first, last) = MID_CALL_KEY.split_at(MID_CALL_KEY.len() - 2);
        assert!(first.len() > ROUTE_KEY.len().max(ANTHROPIC_KEY.len()));
        let head = format!(r#"{{"role":"assistant","content":"before {first}"}}"#);
        let tail = format!(r#"{{"content":"{last} after"}}"#);
        let (reply, release) =
            chat_reply(&[(&head, "null"), (&tail, r#""stop""#)]).gate_after_first_event();
        let endpoint = Endpoint::new([reply]);
        run(async {
            let (client, model) = client(&endpoint, &location(root)).await;
            let mut caller = Caller {
                rotate_on_delta: Some((root.to_owned(), release)),
                ..Caller::default()
            };
            let Answer::Final(answer) = ask(&client, &model, &mut caller).await.unwrap() else {
                panic!("expected a completed turn")
            };
            assert!(caller.deltas.starts_with(&format!("before {first}")));
            let answer = driver::text(&answer);
            let output = caller.ordered_output.concat();
            assert!(answer.ends_with(" after") && output.ends_with(" after"));
            for visible in [&answer, &caller.ordered_delivery, &output] {
                assert!(
                    !visible.contains(MID_CALL_KEY),
                    "PRV-SCRUB: delivery or output reassembled a credential published during the stream"
                );
            }
        });
        let _ = endpoint.finish();
    });
}

fn display_text(choice: &[AssistantContent]) -> String {
    let mut joined = String::new();
    for item in choice {
        match item {
            AssistantContent::Text(text) => joined.push_str(&text.text),
            AssistantContent::Reasoning(sealed) => {
                for part in &sealed.open(sealed.issuer()).unwrap().content {
                    if let ReasoningContent::Summary(text) = part {
                        joined.push_str(text);
                    }
                }
            }
            _ => {}
        }
    }
    joined
}

fn interleaved_response(head: &str, summary: &str, tail: &str) -> Reply {
    use serde_json::json;
    let message = |id, text| {
        json!({
            "id": id, "type": "message", "role": "assistant", "status": "completed",
            "content": [{"type": "output_text", "text": text, "annotations": []}],
        })
    };
    let reasoning = json!({
        "type": "reasoning", "id": "rs_fixture",
        "summary": [{"type": "summary_text", "text": summary}],
        "encrypted_content": "opaque provider replay data",
    });
    let text_delta = |index, id, delta| {
        json!({
            "type": "response.output_text.delta", "output_index": index,
            "item_id": id, "content_index": 0, "delta": delta,
        })
    };
    let events = [
        text_delta(0, "msg_head", head),
        json!({"type":"response.reasoning_summary_text.delta", "output_index": 1,
            "item_id": "rs_fixture", "summary_index": 0, "delta": summary}),
        json!({"type":"response.output_item.done", "output_index": 1, "item": reasoning}),
        text_delta(2, "msg_tail", tail),
        json!({
            "type": "response.completed",
            "response": {
                "id": "resp_fixture", "object": "response", "created_at": 1,
                "model": MODEL, "status": "completed",
                "output": [message("msg_head", head), reasoning, message("msg_tail", tail)],
                "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2},
            },
        }),
    ];
    let body = events
        .into_iter()
        .enumerate()
        .map(|(index, mut event)| {
            event["sequence_number"] = json!(index);
            format!("data: {event}\n\n")
        })
        .collect::<String>();
    Reply::sse(body)
}

#[test]
pub(super) fn prv_scrub_interleaved_text_and_summaries_do_not_disclose_a_key() {
    scenario(|root| {
        const KEY: &str = "abcdefgh";
        const ESCAPED: &str = "a%62cdefgh";
        let endpoint = Endpoint::new([
            interleaved_response("abc", "def", "gh"),
            interleaved_response("a%", "62cdef", "gh"),
            interleaved_response("before ", "ordinary summary", " after"),
            interleaved_response("defgh", "a", "bc"),
        ]);
        run(async {
            let location = location(root);
            providers::save_custom(
                &location,
                "fixture-responses".parse().unwrap(),
                Custom::Endpoint {
                    api: EndpointApi::OpenaiResponses,
                    url: endpoint.root().parse().unwrap(),
                    key: None,
                },
                KeyChange::Set(KEY.parse().unwrap()),
            )
            .await
            .unwrap();
            let (client, model) = connect_route(&location, "fixture-responses");
            for case in ["literal", "escaped", "ordinary", "repeated"] {
                let mut caller = Caller::default();
                let Answer::Final(answer) = ask(&client, &model, &mut caller).await.unwrap() else {
                    panic!("expected final model output");
                };
                let answer = display_text(&answer.choice);
                assert_eq!(caller.ordered_output, std::slice::from_ref(&answer));
                let transcript = format!("{}{answer}", caller.ordered_delivery);
                assert!(!transcript.contains(KEY), "literal credential in {case}");
                assert!(
                    !transcript.contains(ESCAPED),
                    "escaped credential in {case}"
                );
                if case == "ordinary" {
                    assert_eq!(answer, "before ordinary summary after");
                    assert!(caller.ordered_delivery.contains(&answer));
                }
                if case == "repeated" {
                    assert!(caller.ordered_delivery.contains("defghabc"));
                }
            }
        });
        let requests = endpoint.finish();
        assert_eq!(requests.len(), 4);
        for request in requests {
            assert_eq!(request.method_path(), ("POST", "/responses"));
            assert_eq!(request.header("authorization"), Some("Bearer abcdefgh"));
        }
    });
}

fn assert_scrubbed(text: &str) {
    assert!(
        text.starts_with("before ") && text.ends_with(" after"),
        "ordinary text must survive"
    );
    for value in [ROUTE_KEY, OPENAI_KEY, ANTHROPIC_KEY] {
        assert!(
            !text.contains(value),
            "managed credential survived scrubbing"
        );
    }
}

#[test]
pub(super) fn prv_tools_injected_driver_respects_a_callers_denial_of_an_offered_tool() {
    scenario(|root| {
        let canary = root.join("protected.txt");
        std::fs::write(&canary, "owner's data").unwrap();
        let arguments = serde_json::json!({"path": canary, "content": "must not be written"});
        let endpoint = Endpoint::new([call_with_arguments(arguments.clone()), final_reply()]);
        run(async {
            let (client, model) = client(&endpoint, &location(root)).await;
            let mut caller = Caller {
                deny: true,
                ..Caller::default()
            };
            let _ = ask(&client, &model, &mut caller).await;
            assert_eq!(caller.calls, [(OFFERED.to_owned(), arguments)]);
        });
        assert_eq!(std::fs::read_to_string(canary).unwrap(), "owner's data");
        for request in endpoint.finish().iter().skip(1) {
            assert!(!request.body.contains(TOOL_RESULT));
        }
    });
}

#[test]
pub(super) fn prv_credential_use_direct_turn_cannot_send_a_key_to_a_redirect_origin() {
    scenario(|root| {
        let unrelated = Endpoint::new([]);
        let endpoint = Endpoint::new([Reply::redirect(format!(
            "{}/unrelated-origin",
            unrelated.root()
        ))]);
        run(async {
            let location = location(root);
            let name = "fixture-redirect".parse().unwrap();
            providers::save_custom(
                &location,
                name,
                Custom::Endpoint {
                    api: EndpointApi::Anthropic,
                    url: endpoint.root().parse().unwrap(),
                    key: None,
                },
                KeyChange::Set(ROUTE_KEY.parse().unwrap()),
            )
            .await
            .unwrap();
            let route = HttpRoute::resolve(
                &DirectBackend::Custom {
                    name: "fixture-redirect".parse().unwrap(),
                },
                Ok(&location),
                "for the contract test",
            )
            .unwrap()
            .unwrap();
            let model = MODEL.parse().unwrap();
            let client = Client::at(route, &model, Ok(location)).unwrap();
            let _ = ask(&client, &model, &mut Caller::default()).await;
        });
        assert!(
            endpoint
                .finish()
                .iter()
                .any(|request| request.header("x-api-key") == Some(ROUTE_KEY))
        );
        assert!(
            unrelated
                .finish()
                .iter()
                .all(|request| !request.contains(ROUTE_KEY))
        );
    });
}

#[test]
pub(super) fn prv_credential_use_distinguishes_custom_endpoints_with_the_same_api() {
    scenario(|root| {
        const SECOND_KEY: &str = "fixture-second-endpoint-key-827";
        let origin = Endpoint::new([
            final_reply(),
            final_reply(),
            Reply::redirect("/second/chat/completions".into()),
        ]);
        run(async {
            let location = location(root);
            configure_route(
                &location,
                "fixture-first",
                &format!("{}/first", origin.root()),
                ROUTE_KEY,
            )
            .await;
            configure_route(
                &location,
                "fixture-second",
                &format!("{}/second", origin.root()),
                SECOND_KEY,
            )
            .await;
            for name in ["fixture-second", "fixture-first"] {
                let (client, model) = connect_route(&location, name);
                assert!(matches!(
                    ask(&client, &model, &mut Caller::default()).await.unwrap(),
                    Answer::Final(_)
                ));
            }
            let (client, model) = connect_route(&location, "fixture-first");
            let _ = ask(&client, &model, &mut Caller::default()).await;
        });
        let requests = origin.finish();
        assert!(requests[2..].iter().any(|request| request.method_path()
            == ("POST", "/first/chat/completions")
            && request.contains(ROUTE_KEY)));
        assert!(
            requests[2..]
                .iter()
                .filter(|request| request.method_path().1.starts_with("/second/"))
                .all(|request| !request.contains(ROUTE_KEY))
        );
        for (request, path, own, other) in [
            (
                &requests[0],
                "/second/chat/completions",
                SECOND_KEY,
                ROUTE_KEY,
            ),
            (
                &requests[1],
                "/first/chat/completions",
                ROUTE_KEY,
                SECOND_KEY,
            ),
        ] {
            assert_eq!(request.method_path(), ("POST", path));
            assert_eq!(
                request.header("authorization"),
                Some(format!("Bearer {own}").as_str())
            );
            assert!(!request.contains(other));
        }
    });
}

#[test]
pub(super) fn prv_withheld_redacts_escape_spellings_in_structured_answers() {
    scenario(|root| {
        for (inner, encoded) in [
            (
                r#"{"token":"fixture-\u006fpenai-key-41a"}"#,
                "u006fpenai-key-41a",
            ),
            (
                r#"{"token":"fixture-%6fpenai-key-41a"}"#,
                "%6fpenai-key-41a",
            ),
        ] {
            let outer = serde_json::json!({ "nested": inner }).to_string();
            // Cut inside the escape to exercise live delivery and then replay the
            // assistant response to a different provider in the tool continuation.
            let split = outer.find(encoded).unwrap() + 2;
            let first =
                serde_json::json!({"role":"assistant","content":&outer[..split]}).to_string();
            let last = serde_json::json!({
                "content": &outer[split..],
                "tool_calls": [{
                    "index": 0, "id": "call-structured", "type": "function",
                    "function": {"name": OFFERED, "arguments": "{}"},
                }],
            });
            let endpoint = Endpoint::new([
                chat_reply(&[(&first, "null"), (&last.to_string(), r#""tool_calls""#)]),
                final_reply(),
            ]);
            run(async {
                let location = location(root);
                providers::save_key(&location, HttpProvider::Openai, OPENAI_KEY.parse().unwrap())
                    .await
                    .unwrap();
                let (client, model) = client(&endpoint, &location).await;
                let mut caller = Caller::default();
                let Answer::Final(response) = ask(&client, &model, &mut caller).await.unwrap()
                else {
                    panic!("expected structured output from the fixture");
                };
                for surface in [
                    serde_json::to_string(&response).unwrap(),
                    serde_json::to_string(&caller.output).unwrap(),
                    caller.completions.concat(),
                    caller.deltas,
                ] {
                    assert!(!surface.contains(encoded));
                    assert!(!surface.contains(OPENAI_KEY));
                }
            });
            let requests = endpoint.finish();
            let [initial, continuation] = requests.as_slice() else {
                panic!("fixture must send and replay its credential-bearing response");
            };
            assert!(continuation.body.contains(TOOL_RESULT));
            for request in [initial, continuation] {
                assert_eq!(request.method_path(), ("POST", "/chat/completions"));
                assert_eq!(
                    request.header("authorization"),
                    Some(format!("Bearer {ROUTE_KEY}").as_str())
                );
                assert!(!request.contains(encoded));
                assert!(!request.contains(OPENAI_KEY));
            }
        }
    });
}
