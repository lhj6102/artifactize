use std::{
    env,
    path::Path,
    time::{Duration, Instant},
};

use artifactize_provider::{
    auth::{
        Location,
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

use super::{ANTHROPIC_KEY, Endpoint, OPENAI_KEY, Reply, child_root, in_isolation, location};
use crate::support::{run, temp_in};

const MODEL: &str = "fixture-direct-model";
const ROUTE_KEY: &str = "fixture-direct-key-398";
const OFFERED: &str = "record_fixture";
const UNOFFERED: &str = "unoffered_fixture";
const TOOL_RESULT: &str = "fixture-result-from-the-caller";
// Liveness bound for a failed request; no assertion depends on time passing.
const TURN_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Caller {
    calls: Vec<(String, serde_json::Value)>,
    deny: bool,
    deltas: String,
    completions: Vec<String>,
}

impl Handler for Caller {
    fn event(&mut self, event: Event<'_>) {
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
        Ok(Outcome {
            content: vec![ToolResultContent::text(TOOL_RESULT)],
            failed: false,
        })
    }
}

fn scenario(case: impl FnOnce(&Path)) {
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

async fn ask(client: &Client, model: &ModelId, caller: &mut Caller) -> Result<Answer, Failure> {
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
fn prv_owns_prv_tools_injected_prv_credential_use_driver_invokes_only_the_supplied_tool() {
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
        assert_eq!(prompt.line, "POST /chat/completions HTTP/1.1");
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

#[test]
fn prv_withheld_model_cannot_put_managed_credentials_in_tool_arguments() {
    // Base owns the turn seam. The consumer suites exercise their own child process
    // environment and plugin configuration policies at the consuming boundaries.
    scenario(|root| {
        run(async {
            let location = location(root);
            providers::save_key(&location, HttpProvider::Openai, OPENAI_KEY.parse().unwrap())
                .await
                .unwrap();
            // Give each source its own call. One correctly withheld key must not hide a
            // leak in handling another source.
            for value in [ROUTE_KEY, OPENAI_KEY, ANTHROPIC_KEY] {
                let call = format!(
                    r#"{{"role":"assistant","tool_calls":[{{"index":0,"id":"call-secret","type":"function","function":{{"name":"{OFFERED}","arguments":"{{\"payload\":\"{value}\"}}"}}}}]}}"#
                );
                let endpoint = Endpoint::new([
                    chat_reply(&[(&call, r#""tool_calls""#)]),
                    chat_reply(&[(r#"{"content":"turn ended"}"#, r#""stop""#)]),
                ]);
                let (client, model) = client(&endpoint, &location).await;
                let mut caller = Caller::default();
                // Either declining the protected call or sanitizing it satisfies withholding.
                let _ = ask(&client, &model, &mut caller).await;
                assert!(
                    caller
                        .calls
                        .iter()
                        .all(|(_, arguments)| !arguments.to_string().contains(value)),
                    "managed credential reached a caller's tool"
                );
                assert!(
                    endpoint
                        .finish()
                        .first()
                        .is_some_and(|request| request.body.contains(OFFERED)),
                    "the protected call must follow a real offer of the tool"
                );
            }
        });
    });
}

#[test]
fn prv_scrub_inventory_and_stream_remove_multiple_managed_values() {
    // Per-boundary application is exercised by ACP-REDACTED, CD-SCRUBBED and MCP-SCRUBBED.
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
fn prv_tools_injected_driver_respects_a_callers_denial_of_an_offered_tool() {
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
            let Answer::Final(answer) = ask(&client, &model, &mut caller).await.unwrap() else {
                panic!("expected the provider to continue after denial");
            };
            assert_eq!(driver::text(&answer), "answered after denial");
            assert_eq!(caller.calls, [(OFFERED.to_owned(), serde_json::json!({}))]);
        });
        let requests = endpoint.finish();
        assert!(
            requests
                .iter()
                .any(|request| request.body.contains("fixture caller denied"))
        );
        assert!(
            requests
                .iter()
                .all(|request| !request.body.contains(TOOL_RESULT))
        );
    });
}

#[test]
fn prv_credential_use_direct_turn_cannot_send_a_key_to_a_redirect_origin() {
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
