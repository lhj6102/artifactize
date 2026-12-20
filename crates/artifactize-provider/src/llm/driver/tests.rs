use super::*;
use rig_core::{
    completion::ToolDefinition,
    message::{AdditionalParams, LocalCallId, Text, ToolFunction, ToolName},
    providers::openai::OpenAIConfig,
    test_utils::SequencedHttpClient,
};
use serde_json::json;

#[derive(Default)]
struct Calls {
    names: Vec<String>,
    results: Vec<Vec<ToolResultContent>>,
}

impl Handler for Calls {
    fn event(&mut self, event: Event<'_>) {
        if let Event::Tool { result, .. } = event {
            self.results.push(result.content.clone());
        }
    }

    async fn invoke(&mut self, call: &ToolCall, _: ToolContext<'_>) -> Result<Outcome, Failure> {
        self.names.push(call.function.name.to_string());
        Ok(Outcome {
            failed: false,
            content: vec![ToolResultContent::text("tool output with fixture-secret")],
        })
    }
}

#[tokio::test(start_paused = true)]
async fn only_an_offered_tool_reaches_the_executor_and_results_are_scrubbed() {
    let config = OpenAIConfig::new("fixture-secret");
    let client = Client::from_openai(
        Box::new(
            config
                .connect(SequencedHttpClient::new(vec![]))
                .responses("fixture"),
        ),
        "fixture-secret".into(),
    );
    let cancellation = CancellationToken::new();
    let model = "fixture".parse().unwrap();
    let mut driver = Driver::new(
        &client,
        Options {
            model: &model,
            deadline: Instant::now() + std::time::Duration::from_secs(15),
            cancellation: &cancellation,
            max_tokens: None,
            max_tool_calls: None,
        },
    );
    let mut request = CompletionRequest::new("example");
    request.tools.push(ToolDefinition {
        name: "allowed".into(),
        description: "a fixture".into(),
        parameters: json!({}),
    });
    let mut calls = Calls::default();
    let call = |name: &str| {
        ToolCall::new(
            LocalCallId::new().into(),
            ToolFunction::new(rig_core::message::ToolName::new(name).unwrap(), json!({})),
        )
    };
    driver
        .call_tools(
            &request,
            vec![call("not_offered"), call("allowed")],
            &mut calls,
        )
        .await
        .unwrap();
    assert_eq!(calls.names, ["allowed"]);
    assert_eq!(
        calls.results[1],
        [ToolResultContent::text("tool output with [REDACTED]")]
    );
}

#[tokio::test(start_paused = true)]
async fn rotated_keys_are_removed_from_failures_unavailable_replies_and_tool_events() {
    use crate::{
        auth::providers,
        llm::{Api, HttpRoute, tests::Server},
        names::HttpProvider,
    };
    use rig_core::test_utils::MockHttpResponse;

    const ROTATED: &str = r#"rotated-key-"-\-fixture"#;
    #[derive(Clone, Copy)]
    enum Exit {
        Unavailable,
        Failure,
        Success,
    }
    struct Fixture {
        exit: Exit,
        emitted: Vec<String>,
    }
    impl Handler for Fixture {
        fn event(&mut self, event: Event<'_>) {
            match event {
                Event::Tool { result, .. } => {
                    self.emitted.push(serde_json::to_string(result).unwrap())
                }
                Event::ToolBatch { results, .. } => {
                    self.emitted.push(serde_json::to_string(results).unwrap())
                }
                _ => {}
            }
        }

        fn unavailable(&self, _: &str) -> String {
            format!("unavailable {ROTATED:?}")
        }

        async fn invoke(&mut self, _: &ToolCall, _: ToolContext<'_>) -> Result<Outcome, Failure> {
            if matches!(self.exit, Exit::Failure) {
                return Err(Failure::new(
                    Code::Configuration,
                    format!("failed {ROTATED:?}"),
                ));
            }
            let (head, tail) = ROTATED.split_at(ROTATED.len() / 2);
            Ok(Outcome {
                content: vec![ToolResultContent::text(head), ToolResultContent::text(tail)],
                failed: false,
            })
        }
    }

    for exit in [Exit::Unavailable, Exit::Failure, Exit::Success] {
        let chunk = |delta, finish| {
            json!({
                "id":"fixture-turn", "object":"chat.completion.chunk", "model":"fixture",
                "choices":[{"index":0,"delta":delta,"finish_reason":finish}]
            })
        };
        let requested = if matches!(exit, Exit::Unavailable) {
            "missing"
        } else {
            "allowed"
        };
        let tool = chunk(
            json!({"role":"assistant", "tool_calls":[{
                "index":0,"id":"fixture-call","type":"function",
                "function":{"name":requested,"arguments":"{}"},
            }]}),
            "tool_calls",
        );
        let answer = chunk(
            json!({"role":"assistant", "content":"fixture done"}),
            "stop",
        );
        let sse = |chunk| {
            MockHttpResponse::success_typed(
                format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                "text/event-stream",
            )
        };
        Server::run(vec![sse(tool), sse(answer)], async |server| {
            let root = tempfile::tempdir().unwrap();
            let location = crate::auth::Location::beside(&root.path().join("profile")).unwrap();
            let model = "fixture".parse().unwrap();
            let client = Client::at(
                HttpRoute {
                    api: Api::OpenaiChat,
                    base: server.base.parse().unwrap(),
                    key: None,
                    location: Some(location.clone()),
                    env: crate::platform::Env::process(),
                },
                &model,
                Ok(location.clone()),
            )
            .unwrap();
            providers::save_key(&location, HttpProvider::Anthropic, ROTATED.parse().unwrap())
                .await
                .unwrap();
            let mut request = CompletionRequest::new("example");
            request.tools.push(ToolDefinition {
                name: "allowed".into(),
                description: "fixture".into(),
                parameters: json!({}),
            });
            let cancellation = CancellationToken::new();
            let options = Options {
                model: &model,
                deadline: Instant::now() + std::time::Duration::from_secs(10),
                cancellation: &cancellation,
                max_tokens: None,
                max_tool_calls: None,
            };
            let mut fixture = Fixture {
                exit,
                emitted: Vec::new(),
            };
            let result = crate::llm::tests::delivery::with_held_clock(
                Driver::new(&client, options).run(&mut request, Tools::Offered, &mut fixture),
            )
            .await;
            let escaped = format!("{ROTATED:?}");
            let secret = escaped.trim_matches('"');
            if matches!(exit, Exit::Failure) {
                let failure = result.err().expect("tool failure reaches the caller");
                assert_eq!(failure.code, Code::Configuration);
                assert!(!failure.message.contains(ROTATED) && !failure.message.contains(secret));
            } else {
                assert!(matches!(result, Ok(Answer::Final(_))));
                assert!(!fixture.emitted.is_empty());
                for emission in fixture.emitted {
                    assert!(!emission.contains(ROTATED) && !emission.contains(secret));
                    if matches!(exit, Exit::Success) {
                        let (head, tail) = ROTATED.split_at(ROTATED.len() / 2);
                        assert!(!emission.contains(head) && !emission.contains(tail));
                    } else {
                        assert!(emission.contains("unavailable"));
                        assert!(!emission.contains("rotated-key"));
                    }
                }
            }
        })
        .await;
    }
}

#[test]
fn tool_events_cannot_rejoin_text_and_structured_result_parts() {
    let inventory = Inventory::new(["abcdefgh".into()]);
    let call = ToolCall::new(
        LocalCallId::new().into(),
        ToolFunction::new(ToolName::new("fixture").unwrap(), json!({})),
    );
    let mut results = [
        call.result(vec![
            ToolResultContent::Text(Text {
                text: "abc".into(),
                additional_params: AdditionalParams::from_entries([(
                    "unrendered",
                    json!("annotation"),
                )]),
            }),
            ToolResultContent::json(json!(["d", "ef"])),
        ]),
        call.result(vec![ToolResultContent::text("gh")]),
    ];
    scrub_results(&inventory, &mut results).unwrap();
    let mut joined = String::new();
    for part in results.iter().flat_map(|result| &result.content) {
        if let Some(text) = part.as_text() {
            joined.push_str(text);
        }
        if let Some(value) = part.as_json() {
            for item in value.as_array().unwrap() {
                joined.push_str(item.as_str().unwrap());
            }
        }
    }
    assert!(!joined.contains("abcdefgh"));
}

mod summary;
