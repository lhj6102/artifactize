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
    },
    names::{DirectBackend, HttpProvider, ModelId},
    secret::Inventory,
};

use super::{
    ACCESS_TOKEN, ANTHROPIC_KEY, Endpoint, OPENAI_KEY, REFRESH_TOKEN, Reply, child_root,
    in_isolation, location, submit_oauth_callback,
};
use crate::support::{run, temp_in};

const MODEL: &str = "fixture-direct-model";
pub(super) const ROUTE_KEY: &str = "fixture-direct-key-398";
const OFFERED: &str = "record_fixture";
const UNOFFERED: &str = "unoffered_fixture";
const TOOL_RESULT: &str = "fixture-result-from-the-caller";
pub(super) const MID_CALL_KEY: &str = "fixture-key-only-known-mid-call";
pub(super) const REPLACEMENT_KEY: &str = "fixture-key-after-rotation";
// Liveness bound for a failed request; no assertion depends on time passing.
const TURN_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(super) struct Caller {
    calls: Vec<(String, serde_json::Value)>,
    deny: bool,
    deltas: String,
    completions: Vec<String>,
    results: Vec<serde_json::Value>,
    attempts: Vec<serde_json::Value>,
    batches: Vec<serde_json::Value>,
    rotate: Option<std::path::PathBuf>,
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
            Event::Tool { result, .. } => self.results.push(serde_json::to_value(result).unwrap()),
            Event::ToolBatch { results, .. } => {
                self.batches.push(serde_json::to_value(results).unwrap())
            }
            _ => {}
        }
        if let Event::Delivery(delivery) = event
            && delivery.kind == DeliveryKind::Text
        {
            match delivery.state {
                DeliveryState::Delta => self.deltas.push_str(&delivery.text),
                DeliveryState::Complete => self.completions.push(delivery.text),
                DeliveryState::Interrupted => (),
            }
        }
    }

    async fn invoke(&mut self, call: &ToolCall, _: ToolContext<'_>) -> Result<Outcome, Failure> {
        self.calls.push((
            call.function.name.to_string(),
            call.function.arguments.clone(),
        ));
        if self.deny {
            return Ok(Outcome {
                content: vec![ToolResultContent::text("fixture caller denied")],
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
        for name in [
            "workspace.artf",
            "chat-session.json",
            "verify-schedule.json",
        ] {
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
    let name = "fixture-direct".parse().unwrap();
    providers::save_custom(
        location,
        name,
        Custom::Endpoint {
            api: EndpointApi::OpenaiChat,
            url: endpoint.root().parse().unwrap(),
            key: None,
        },
        KeyChange::Set(ROUTE_KEY.parse().unwrap()),
    )
    .await
    .unwrap();
    let route = HttpRoute::resolve(
        &DirectBackend::Custom {
            name: "fixture-direct".parse().unwrap(),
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
    let cancellation = Default::default();
    let options = Options {
        model,
        deadline: (Instant::now() + TURN_TIMEOUT).into(),
        cancellation: &cancellation,
        max_tokens: None,
        max_tool_calls: None,
    };
    Driver::new(client, options)
        .run(&mut offered_request(), Tools::Offered, caller)
        .await
}

#[test]
pub(super) fn prv_owns_prv_tools_injected_prv_credential_use_driver_invokes_only_the_supplied_tool()
{
    scenario(|root| {
        let calls = format!(r#"{{"role":"assistant","tool_calls":[
            {{"index":0,"id":"call-unknown","type":"function","function":{{"name":"{UNOFFERED}","arguments":"{{}}"}}}},
            {{"index":1,"id":"call-offered","type":"function","function":{{"name":"{OFFERED}","arguments":"{{\"payload\":\"caller-owned-arg\"}}"}}}}
        ]}}"#).replace('\n', "");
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
        assert!(prompt.body.contains(OFFERED) && !prompt.body.contains(UNOFFERED));
        assert!(continuation.body.contains(TOOL_RESULT));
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
    let call = serde_json::json!({
        "role": "assistant",
        "tool_calls": [{
            "index": 0,
            "id": "call-fixture",
            "type": "function",
            "function": {
                "name": OFFERED,
                "arguments": serde_json::json!({"payload": value}).to_string(),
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
                for value in protected {
                    let endpoint = Endpoint::new([call_reply(value), final_reply()]);
                    let (client, model) = client(&endpoint, &location).await;
                    let mut caller = Caller::default();
                    let result = ask(&client, &model, &mut caller).await;
                    for (_, arguments) in &caller.calls {
                        let wire = arguments.to_string();
                        assert!(protected.iter().all(|secret| !wire.contains(secret)));
                    }
                    let outward = match result {
                        Ok(Answer::Final(answer)) => driver::text(&answer),
                        Ok(Answer::ToolsDisabled) => String::new(),
                        Err(failure) => failure.message,
                    };
                    for surface in [
                        outward,
                        caller.delivered_text(),
                        format!(
                            "{:?}{:?}{:?}",
                            caller.results, caller.batches, caller.attempts
                        ),
                    ] {
                        assert!(protected.iter().all(|secret| !surface.contains(secret)));
                    }
                    let outbound = endpoint.finish();
                    assert!(
                        outbound
                            .first()
                            .is_some_and(|request| request.body.contains(OFFERED))
                    );
                    for request in outbound {
                        assert_eq!(
                            request.header("authorization"),
                            Some(format!("Bearer {ROUTE_KEY}").as_str())
                        );
                        assert!(!request.body.contains(ROUTE_KEY));
                        assert!(protected[1..].iter().all(|value| !request.contains(value)));
                    }
                }
                // Explicitly asking for a named API key is distinct from listing credentials
                // (and does not allow the secrets of other providers or a sign-in to leave).
                for (name, expected) in [
                    (HttpProvider::Openai, OPENAI_KEY),
                    (HttpProvider::Anthropic, ANTHROPIC_KEY),
                ] {
                    let named = providers::key(name, Ok(&location)).unwrap().unwrap();
                    let wire = serde_json::to_string(&named).unwrap();
                    assert_eq!(serde_json::from_str::<String>(&wire).unwrap(), expected);
                    assert!(
                        protected
                            .iter()
                            .filter(|&&value| value != expected)
                            .all(|value| !wire.contains(value))
                    );
                    assert!(
                        protected
                            .iter()
                            .all(|value| !format!("{named:?}").contains(value))
                    );
                }
                assert!(
                    providers::key(HttpProvider::Codex, Ok(&location))
                        .unwrap()
                        .is_none()
                );
                for public_view in [
                    serde_json::to_string(&providers::list(&location).unwrap()).unwrap(),
                    serde_json::to_string(&codex::status(Ok(&location)).unwrap()).unwrap(),
                ] {
                    assert!(protected.iter().all(|value| !public_view.contains(value)));
                }
            })
        },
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
            assert!(events.iter().any(|event| event.contains(TOOL_RESULT)));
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
            outbound
                .iter()
                .all(|request| !request.contains(MID_CALL_KEY))
        );
    });
}

#[test]
pub(super) fn prv_scrub_inventory_and_stream_remove_multiple_managed_values() {
    scenario(|root| {
        let (first, last) = ROUTE_KEY.split_at(ROUTE_KEY.len() / 2);
        let head = format!(r#"{{"role":"assistant","content":"before {first}"}}"#);
        let tail = format!(r#"{{"content":"{last} then {OPENAI_KEY} and {ANTHROPIC_KEY} after"}}"#);
        let endpoint = Endpoint::new([chat_reply(&[(&head, "null"), (&tail, r#""stop""#)])]);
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

            let mut caller = Caller::default();
            let Answer::Final(answer) = ask(&client, &model, &mut caller).await.unwrap() else {
                panic!("expected a completed turn")
            };
            assert_scrubbed(&driver::text(&answer));
            for visible in [&caller.deltas, &caller.completions.concat()] {
                for value in [ROUTE_KEY, OPENAI_KEY, ANTHROPIC_KEY] {
                    assert!(
                        !visible.contains(value),
                        "managed credential survived delivery"
                    );
                }
            }
        });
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
        let requested = format!(
            r#"{{"role":"assistant","tool_calls":[{{"index":0,"id":"denied-call","type":"function","function":{{"name":"{OFFERED}","arguments":"{{}}"}}}}]}}"#
        );
        let endpoint = Endpoint::new([
            chat_reply(&[(&requested, r#""tool_calls""#)]),
            chat_reply(&[(
                r#"{"role":"assistant","content":"answered after denial"}"#,
                r#""stop""#,
            )]),
        ]);
        run(async {
            let (client, model) = client(&endpoint, &location(root)).await;
            let mut caller = Caller {
                deny: true,
                ..Caller::default()
            };
            let _ = ask(&client, &model, &mut caller).await;
            assert_eq!(caller.calls, [(OFFERED.to_owned(), serde_json::json!({}))]);
            assert!(
                caller
                    .results
                    .iter()
                    .chain(&caller.batches)
                    .all(|event| !event.to_string().contains(TOOL_RESULT))
            );
        });
        let requests = endpoint.finish();
        assert!(
            requests
                .iter()
                .all(|request| !request.body.contains(TOOL_RESULT))
        );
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
