//! Encoded and loopback requests, usage events, and the caller's transcript.
use super::*;
use crate::llm::{Api, HttpRoute, codex, tests::Server};
use rig_core::{
    completion::Usage,
    http_client::StatusCode,
    message::Reasoning,
    providers::{anthropic, chatgpt, gemini},
    test_utils::MockHttpResponse,
    wire::{Body, Encoded, Mode, Wire},
};
use serde_json::Value;

fn policy() -> Summary {
    Summary {
        instruction: "Write cumulative notes.",
        parameters: json!({"response_format":{"type":"json_object"}}),
        continuation: "Continue the review. Notes are not evidence.",
    }
}

#[derive(Default)]
struct Review {
    attempts: Vec<Attempt>,
    reads: Vec<String>,
    displayed: String,
}

impl Handler for Review {
    fn accept_summary(&mut self, notes: &str) -> bool {
        notes.starts_with("notes-")
    }

    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Attempt(attempt) => self.attempts.push(attempt),
            Event::Output { response, .. } => self.displayed += &text(response),
            Event::Delivery(delivery) => self.displayed += &delivery.text,
            _ => (),
        }
    }

    async fn invoke(&mut self, call: &ToolCall, _: ToolContext<'_>) -> Result<Outcome, Failure> {
        let path = call.function.arguments["path"].as_str().unwrap();
        self.reads.push(path.into());
        let page = match path {
            "old" => "old evidence".repeat(12_000),
            "recent" => "recent evidence".repeat(4_000),
            "new" => "new evidence".repeat(6_000),
            _ => panic!("unexpected call"),
        };
        Ok(Outcome {
            content: vec![ToolResultContent::text(page)],
            failed: false,
        })
    }
}

fn request() -> CompletionRequest {
    let mut request = CompletionRequest::new("review input").preamble("instructions");
    request.tools.push(ToolDefinition {
        name: "read".into(),
        description: "read files".into(),
        parameters: json!({"type":"object","properties":{"path":{"type":"string"}}}),
    });
    request.max_tokens = Some(512);
    request
}

fn call(id: &str, path: &str) -> ToolCall {
    ToolCall::from_dual_wire(
        format!("fc_{id}"),
        format!("call_{id}"),
        ToolFunction::new(
            ToolName::new("read").unwrap(),
            json!({"path":path,"offset":120,"limit":80}),
        ),
    )
}

fn body(
    wire: impl Wire<Op = rig_core::operation::Completion, Payload = Encoded>,
    request: &CompletionRequest,
) -> Value {
    let encoded = wire.encode(request.clone(), Mode::Streaming).unwrap();
    let Body::Bytes(bytes) = encoded.request.body() else {
        panic!("JSON request")
    };
    serde_json::from_slice(bytes).unwrap()
}

#[test]
fn every_wire_keeps_signed_tail_parts_and_complete_parallel_pairs() {
    let mut request = request();
    let mut plan = Projection::new(policy(), Some(100_000));
    let older = call("a", "old");
    request.chat_history.push(Message::Assistant {
        id: None,
        content: vec![AssistantContent::ToolCall(older.clone())],
    });
    request.chat_history.push(Message::tool_results(vec![
        older.result(vec![ToolResultContent::text("old source".repeat(20_000))]),
    ]));
    plan.batch(&request, Usage::default());
    let parallel = [
        call("b", "recent").with_signature(Some("call-signature".into())),
        call("c", "new"),
    ];
    let mut content = vec![
        AssistantContent::Reasoning(
            Reasoning::new("standalone thinking").sealed(gemini::PROVIDER_NAME),
        ),
        AssistantContent::Text(Text {
            text: "visible note".into(),
            additional_params: gemini::text_signature_extras(
                gemini::GEMINI_TEXT_EXTRAS_KEY,
                "text-signature".into(),
            ),
        }),
    ];
    content.extend(parallel.iter().cloned().map(AssistantContent::ToolCall));
    request
        .chat_history
        .push(Message::Assistant { id: None, content });
    request.chat_history.push(Message::tool_results(vec![
        parallel[0].result(vec![ToolResultContent::text("first answer")]),
        parallel[1].result(vec![ToolResultContent::text("second answer")]),
    ]));
    plan.batch(
        &request,
        Usage {
            input_tokens: Some(91_000),
            ..Usage::default()
        },
    );
    let cut = plan.cut(&request, plan.crossing().unwrap()).unwrap();
    plan.commit(
        cut,
        CompletionResponse::new(
            vec![AssistantContent::text("notes-A")],
            Usage::default(),
            "fixture",
            Value::Null,
        )
        .with_finish_reason(FinishReason::Stop),
        &mut Review::default(),
    )
    .unwrap();
    let view = plan.view(&request);
    let gemini = gemini::GeminiConfig::new("fixture")
        .connect(SequencedHttpClient::new(vec![]))
        .completion("gemini-3-flash-preview")
        .wire;
    let openai = OpenAIConfig::new("fixture").connect(SequencedHttpClient::new(vec![]));
    let mut config = OpenAIConfig::with_key(&chatgpt::DIALECT, "fixture");
    config.instructions = None;
    let codex = codex::Responses(
        config
            .connect(SequencedHttpClient::new(vec![]))
            .responses("fixture")
            .wire,
    );
    let anthropic = anthropic::AnthropicConfig::new("fixture")
        .connect(SequencedHttpClient::new(vec![]))
        .completion("fixture")
        .wire;
    let messages = body(anthropic, &view);
    let chat = body(openai.chat("fixture").wire, &view);
    let contents = body(gemini, &view);
    let responses = body(openai.responses("fixture").wire, &view);
    let codex = body(codex, &view);

    for wire in [&messages, &chat, &contents, &responses, &codex] {
        let text = wire.to_string();
        for needle in [
            "review input",
            "instructions",
            "notes-A",
            "visible note",
            "read files",
            "first answer",
            "second answer",
        ] {
            assert!(text.contains(needle), "{needle} absent in {text}");
        }
        assert!(!text.contains("old source") && !text.contains("standalone thinking"));
        assert!(text.find("notes-A") < text.find("first answer"));
    }
    for wire in [&responses, &codex] {
        let pairs: Vec<_> = wire["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| Some((item["type"].as_str()?, item["call_id"].as_str()?)))
            .collect();
        assert_eq!(
            pairs,
            [
                ("function_call", "call_b"),
                ("function_call", "call_c"),
                ("function_call_output", "call_b"),
                ("function_call_output", "call_c")
            ]
        );
    }
    let parts = contents["contents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "model")
        .unwrap()["parts"]
        .as_array()
        .unwrap();
    assert_eq!(parts[0]["thoughtSignature"], "text-signature");
    assert_eq!(parts[1]["thoughtSignature"], "call-signature");
}

fn chat(call: Option<(&str, &str)>, input: u64, reply: &str) -> MockHttpResponse {
    let (delta, finish) = match call {
        Some((id, path)) => (
            json!({"role":"assistant","tool_calls":[{
                "index":0,"id":id,"type":"function","function":{"name":"read","arguments":json!({"path":path}).to_string()}
            }]}),
            "tool_calls",
        ),
        None => (json!({"role":"assistant","content":reply}), "stop"),
    };
    let chunk = json!({"id":"fixture-turn","object":"chat.completion.chunk","model":"fixture",
        "choices":[{"index":0,"delta":delta,"finish_reason":finish}],
        "usage":{"prompt_tokens":input,"completion_tokens":10,"total_tokens":input+10}});
    MockHttpResponse::success_typed(
        format!("data: {chunk}\n\ndata: [DONE]\n\n"),
        "text/event-stream",
    )
}

fn rejection(code: &str, message: &str) -> MockHttpResponse {
    MockHttpResponse::error(
        StatusCode::BAD_REQUEST,
        json!({"error":{"code":code,"message":message}}).to_string(),
    )
}

async fn drive(
    server: &Server,
    review: &mut Review,
    max_tokens: Option<u64>,
) -> (Result<Answer, Failure>, CompletionRequest) {
    let model = "fixture".parse().unwrap();
    let client = Client::at(
        HttpRoute {
            api: Api::OpenaiChat,
            base: server.base.parse().unwrap(),
            key: None,
            location: None,
            env: crate::platform::Env::process(),
        },
        &model,
        Err("unused".into()),
    )
    .unwrap();
    let cancellation = CancellationToken::new();
    let mut driver = Driver::new(
        &client,
        Options {
            model: &model,
            deadline: Instant::now() + std::time::Duration::from_secs(15),
            cancellation: &cancellation,
            max_tokens,
            max_tool_calls: None,
        },
    )
    .with_summary(policy());
    let mut request = request();
    request.additional_params = Some(
        json!({"response_format":{"type":"json_schema","json_schema":{"name":"verdict","schema":{"type":"object"}}}}),
    );
    let answer = crate::llm::tests::delivery::with_held_clock(driver.run(
        &mut request,
        Tools::Offered,
        review,
    ))
    .await;
    (answer, request)
}

fn crossing() -> Vec<MockHttpResponse> {
    vec![
        chat(Some(("a", "old")), 100, ""),
        chat(Some(("b", "recent")), 52_000, ""),
        rejection(
            "context_length_exceeded",
            "This model's maximum context length is 70,000 tokens. You requested 71000.",
        ),
    ]
}

#[tokio::test(start_paused = true)]
async fn confirmed_overflow_then_a_second_threshold_crossing_rolls_the_previous_notes_forward() {
    let mut responses = crossing();
    responses.extend([
        chat(None, 43_000, "notes-A"),
        chat(Some(("c", "new")), 52_000, ""),
        chat(None, 19_000, "notes-B"),
        chat(None, 23_000, "verdict"),
    ]);
    Server::run(responses, async |server| {
        let mut review = Review::default();
        let (answer, canonical) = drive(server, &mut review, None).await;
        assert!(matches!(answer, Ok(Answer::Final(_))), "{:?}", answer.err());
        let requests = server.requests();
        assert_eq!(requests.len(), 7);
        assert_eq!(review.reads, ["old", "recent", "new"]);
        assert!(!review.displayed.contains("notes-"));
        assert_eq!(
            review
                .attempts
                .iter()
                .map(|a| (a.turn, a.attempt))
                .collect::<Vec<_>>(),
            [(1, 1), (2, 1), (3, 1), (3, 2), (3, 3), (4, 1), (4, 2)]
        );
        assert_eq!(
            review
                .attempts
                .iter()
                .filter_map(|a| a.usage.get("totalTokens"))
                .sum::<u64>(),
            189_160
        );
        let body = |index: usize| requests[index].body.to_string();
        assert!(body(2).contains("old evidence") && body(2).contains("recent evidence"));
        for index in [3, 5] {
            let request = &requests[index].body;
            assert!(request.get("tools").is_none_or(|tools| tools == &json!([])));
            assert!(body(index).contains("Write cumulative notes."));
            assert_eq!(request["response_format"]["type"], "json_object");
        }
        assert!(body(3).contains("old evidence") && !body(3).contains("recent evidence"));
        assert!(body(5).contains("notes-A") && body(5).contains("recent evidence"));
        assert!(!body(5).contains("old evidence") && !body(5).contains("new evidence"));
        for index in [4, 6] {
            assert_eq!(requests[index].body["tools"], requests[0].body["tools"]);
            assert_eq!(
                requests[index].body["response_format"]["json_schema"]["name"],
                "verdict"
            );
            assert!(body(index).contains("instructions") && body(index).contains("review input"));
            assert!(!body(index).contains("old evidence"));
        }
        assert!(body(4).contains("notes-A") && body(4).contains("recent evidence"));
        assert!(body(6).contains("notes-B") && body(6).contains("new evidence"));
        assert!(!body(6).contains("notes-A") && !body(6).contains("recent evidence"));
        let saved = serde_json::to_string(&canonical).unwrap();
        assert!(
            saved.contains("old evidence")
                && saved.contains("recent evidence")
                && saved.contains("new evidence")
        );
        assert!(!saved.contains("notes-") && !saved.contains("Write cumulative notes."));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn failed_summary_or_rejected_replacement_ends_the_review_without_a_verdict() {
    for extra in [
        vec![rejection("context_length_exceeded", "too large")],
        vec![chat(None, 40_000, "invalid answer")],
        vec![chat(Some(("c", "new")), 40_000, "")],
        vec![chat(None, 40_000, &"notes-".repeat(30_000))],
        vec![
            chat(None, 40_000, "notes-A"),
            rejection("context_length_exceeded", "too large"),
        ],
    ] {
        let mut responses = crossing();
        responses.extend(extra);
        let count = responses.len();
        responses.push(chat(None, 100, "verdict"));
        Server::run(responses, async |server| {
            let mut review = Review::default();
            let (answer, canonical) = drive(server, &mut review, None).await;
            let failure = answer.err().expect("no verdict");
            assert!(failure.message.contains("Incomplete review"), "{failure}");
            assert_eq!(server.requests().len(), count);
            assert_eq!(review.reads, ["old", "recent"]);
            assert!(
                serde_json::to_string(&canonical)
                    .unwrap()
                    .contains("old evidence")
            );
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_summary_spends_the_same_token_budget() {
    let mut responses = crossing();
    responses.extend([chat(None, 43_000, "notes-A"), chat(None, 100, "verdict")]);
    Server::run(responses, async |server| {
        let mut review = Review::default();
        let answer = drive(server, &mut review, Some(90_000)).await.0;
        assert_eq!(answer.err().unwrap().code, Code::BudgetExceeded);
        assert_eq!(server.requests().len(), 4);
    })
    .await;
}

#[test]
fn verified_capacity_and_provider_input_errors_distinguish_limits_from_requested_tokens() {
    use crate::llm::context::{Overflow, input_limit, rejection};
    assert_eq!(input_limit(Api::Codex, "gpt-6-luna"), Some(872_000));
    assert_eq!(input_limit(Api::OpenaiChat, "gpt-6-luna"), None);
    assert_eq!(input_limit(Api::Codex, "gpt-6-unknown"), None);
    for (api, text, limit) in [
        (
            Api::Anthropic,
            "prompt is too long: 215000 tokens > 200000 maximum",
            183_616,
        ),
        (
            Api::Gemini,
            "the input token count (1250000) exceeds the maximum number of tokens allowed (1048576).",
            1_048_576,
        ),
        (
            Api::OpenaiResponses,
            "this model's maximum context length is 128,000 tokens. however, you requested 129780 tokens",
            128_000,
        ),
    ] {
        assert!(
            matches!(rejection(api,Some(400),None,text), Some(Overflow::InputLimit(tokens)) if tokens == limit)
        );
    }
    assert!(matches!(
        rejection(
            Api::Codex,
            None,
            Some("context_length_exceeded"),
            "input too large"
        ),
        Some(Overflow::Unspecified)
    ));
    assert!(
        rejection(
            Api::Gemini,
            Some(429),
            None,
            "input token count exceeds the maximum number of tokens allowed"
        )
        .is_none()
    );
    assert!(rejection(Api::Anthropic, Some(413), None, "request entity too large").is_none());
}
