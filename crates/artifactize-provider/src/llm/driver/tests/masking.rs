//! Inspect encoded requests and the caller's transcript, never the mask indices.
use super::*;
use crate::llm::{Api, HttpRoute, codex, tests::Server};
use rig_core::{
    completion::Usage,
    http_client::StatusCode,
    message::{Reasoning, UserContent},
    providers::{anthropic, chatgpt, gemini},
    test_utils::MockHttpResponse,
    wire::{Body, Encoded, Mode, Wire},
};
use serde_json::Value;

const CONTINUE: &str = "Continue this review.";

#[derive(Default)]
struct Review {
    attempts: Vec<Attempt>,
    reads: Vec<String>,
    lose_page: bool,
}

impl Handler for Review {
    fn event(&mut self, event: Event<'_>) {
        if let Event::Attempt(attempt) = event {
            self.attempts.push(attempt);
        }
    }

    fn reproducible(&self, name: &str) -> bool {
        name == "read" || name == "view_image"
    }

    async fn invoke(&mut self, call: &ToolCall, _: ToolContext<'_>) -> Result<Outcome, Failure> {
        let path = call.function.arguments["path"].as_str().unwrap();
        let failed = self.lose_page && self.reads.iter().any(|old| old == path);
        self.reads.push(path.into());
        Ok(Outcome {
            content: vec![ToolResultContent::text(match path {
                _ if failed => "missing".into(),
                "old" => "old evidence".repeat(1_000),
                _ => "latest evidence".into(),
            })],
            failed,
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

fn batch(
    plan: &mut Projection,
    request: &mut CompletionRequest,
    input: u64,
    items: Vec<(ToolCall, ToolResultContent, bool)>,
) {
    let mut calls = Vec::new();
    let mut results = Vec::new();
    let mut failed = Vec::new();
    let mut content = vec![
        AssistantContent::Reasoning(
            Reasoning::new("private thinking").sealed(gemini::PROVIDER_NAME),
        ),
        AssistantContent::Text(Text {
            text: "visible note".into(),
            additional_params: gemini::text_signature_extras(
                gemini::GEMINI_TEXT_EXTRAS_KEY,
                "text-signature".into(),
            ),
        }),
    ];
    for (call, body, error) in items {
        results.push(call.result(vec![body]));
        content.push(AssistantContent::ToolCall(call.clone()));
        calls.push(call);
        failed.push(error);
    }
    request
        .chat_history
        .push(Message::Assistant { id: None, content });
    request.chat_history.push(Message::tool_results(results));
    plan.batch(
        request,
        Usage {
            input_tokens: Some(input),
            output_tokens: Some(100),
            ..Usage::default()
        },
        &calls,
        &failed,
        &Review::default(),
    )
    .unwrap();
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
fn projected_pairs_on_every_wire_keep_signed_parts_and_drop_only_standalone_thinking() {
    let mut request = request();
    let mut plan = Projection::new(CONTINUE, Some(10_000));
    let page = ToolResultContent::json(
        json!({"startLine":120,"endLine":199,"text":"old source".repeat(1_200)}),
    );
    batch(
        &mut plan,
        &mut request,
        500,
        vec![(
            call("a", "first").with_signature(Some("call-signature".into())),
            page,
            false,
        )],
    );
    let gemini = gemini::GeminiConfig::new("fixture")
        .connect(SequencedHttpClient::new(vec![]))
        .completion("gemini-3-flash-preview")
        .wire;
    let initial = body(gemini.clone(), &plan.view(&request)).to_string();
    assert!(initial.contains("private thinking") && initial.contains("old source"));
    batch(
        &mut plan,
        &mut request,
        8_900,
        vec![(
            call("b", "second"),
            ToolResultContent::text("latest evidence"),
            false,
        )],
    );
    let view = plan.view(&request);
    let canonical = serde_json::to_string(&request).unwrap();
    assert!(
        canonical.contains("old source")
            && canonical.contains("private thinking")
            && !canonical.contains(CONTINUE)
    );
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
            "visible note",
            "first",
            "second",
            "read files",
            "Omitted; not evidence",
            "lines 120–199",
            "latest evidence",
            CONTINUE,
        ] {
            assert!(text.contains(needle), "{needle} absent in {text}");
        }
        assert!(!text.contains("old source") && !text.contains("private thinking"));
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
                ("function_call", "call_a"),
                ("function_call_output", "call_a"),
                ("function_call", "call_b"),
                ("function_call_output", "call_b")
            ]
        );
    }
    for (index, id) in [(1, "call_a"), (3, "call_b")] {
        assert_eq!(
            messages["messages"][index]["content"][1]["id"], id,
            "{messages}"
        );
        assert_eq!(
            messages["messages"][index + 1]["content"][0]["tool_use_id"],
            id
        );
        assert_eq!(
            chat["messages"][index + 1]["tool_calls"][0]["id"],
            id,
            "{chat}"
        );
        assert_eq!(chat["messages"][index + 2]["tool_call_id"], id);
        assert_eq!(
            contents["contents"][index]["parts"][1]["functionCall"]["id"], id,
            "{contents}"
        );
        assert_eq!(
            contents["contents"][index + 1]["parts"][0]["functionResponse"]["id"],
            id
        );
    }
    assert_eq!(
        contents["contents"][1]["parts"][0]["thoughtSignature"],
        "text-signature"
    );
    assert_eq!(
        contents["contents"][1]["parts"][1]["thoughtSignature"],
        "call-signature"
    );
    assert!(
        contents["contents"][3]["parts"][1]
            .get("thoughtSignature")
            .is_none()
    );
}

#[test]
fn duplicate_first_then_oldest_with_an_append_only_prefix_between_crossings() {
    let mut plan = Projection::new(CONTINUE, Some(10_000));
    let mut request = request();
    let page = |label: &str| ToolResultContent::text(label.repeat(1_000));
    let mut command = call("c", "live");
    command.function.name = ToolName::new("live").unwrap();
    batch(
        &mut plan,
        &mut request,
        50,
        vec![
            (call("a", "oldest"), page("unique-page"), false),
            (call("b", "copy"), page("duplicate"), false),
            (command, ToolResultContent::text("nonrepeatable"), false),
            (
                call("d", "typo"),
                ToolResultContent::text("failed read"),
                true,
            ),
        ],
    );
    batch(
        &mut plan,
        &mut request,
        6_300,
        vec![(call("e", "copy"), page("duplicate"), false)],
    );
    let prefix = plan.view(&request).chat_history.clone();
    let Message::User { content } = &prefix[3] else {
        panic!()
    };
    let slot = |index: usize| {
        let UserContent::ToolResult(result) = &content[index] else {
            panic!()
        };
        result.content[0].as_text().unwrap()
    };
    assert!(slot(0).contains("unique-page"));
    assert!(slot(1).contains("Omitted") && slot(1).contains("copy"));
    assert_eq!(slot(2), "nonrepeatable");
    assert_eq!(slot(3), "failed read");
    batch(
        &mut plan,
        &mut request,
        6_800,
        vec![(
            call("f", "new"),
            ToolResultContent::text("new evidence"),
            false,
        )],
    );
    assert!(plan.view(&request).chat_history.starts_with(&prefix));
    batch(
        &mut plan,
        &mut request,
        8_900,
        vec![(call("g", "last"), ToolResultContent::text("latest"), false)],
    );
    let text = serde_json::to_string(&*plan.view(&request)).unwrap();
    assert_eq!(text.matches("Omitted;").count(), 2);
    assert!(!text.contains("unique-page") && text.contains("duplicate") && text.contains("latest"));
    assert_eq!(text.matches(CONTINUE).count(), 1);
}

fn chat(call: Option<(&str, &str)>, input: u64) -> MockHttpResponse {
    let (delta, finish) = match call {
        Some((id, path)) => (
            json!({"role":"assistant","tool_calls":[{
                "index":0,"id":id,"type":"function","function":{"name":"read","arguments":json!({"path":path}).to_string()}
            }]}),
            "tool_calls",
        ),
        None => (
            json!({"role":"assistant","content":"clean verdict"}),
            "stop",
        ),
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
            max_tokens: None,
            max_tool_calls: None,
        },
    )
    .with_observation_masking(CONTINUE);
    let mut request = request();
    let answer = crate::llm::tests::delivery::with_held_clock(driver.run(
        &mut request,
        Tools::Offered,
        review,
    ))
    .await;
    (answer, request)
}

#[tokio::test(start_paused = true)]
async fn unknown_limit_retries_the_rejection_once_and_counts_the_reread() {
    for message in [
        "input too large",
        "This model's maximum context length is 5,000 tokens. You requested 5100.",
    ] {
        let responses = vec![
            chat(Some(("a", "old")), 100),
            chat(Some(("b", "latest")), 5_000),
            rejection("context_length_exceeded", message),
            chat(Some(("c", "old")), 500),
            chat(None, 2_000),
        ];
        Server::run(responses, async |server| {
            let mut review = Review::default();
            let (answer, request) = drive(server, &mut review).await;
            assert!(matches!(answer, Ok(Answer::Final(_))), "{:?}", answer.err());
            let requests = server.requests();
            assert_eq!(requests.len(), 5);
            assert_eq!(review.reads, ["old", "latest", "old"]);
            assert_eq!(
                review
                    .attempts
                    .iter()
                    .map(|a| (a.turn, a.attempt))
                    .collect::<Vec<_>>(),
                [(1, 1), (2, 1), (3, 1), (3, 2), (4, 1)]
            );
            assert_eq!(
                review
                    .attempts
                    .iter()
                    .filter_map(|a| a.usage.get("totalTokens"))
                    .sum::<u64>(),
                7_640
            );
            assert!(!requests[2].body.to_string().contains(CONTINUE));
            let retry = &requests[3].body["messages"];
            assert!(retry.to_string().contains("Omitted; not evidence"));
            assert!(!retry.to_string().contains("old evidence"));
            assert!(retry.to_string().contains("latest evidence"));
            let last = &requests[4].body["messages"];
            assert!(
                last.as_array()
                    .unwrap()
                    .starts_with(retry.as_array().unwrap())
            );
            assert!(last.to_string().contains("old evidence"));
            let saved = serde_json::to_string(&request).unwrap();
            assert!(
                !saved.contains(CONTINUE)
                    && !saved.contains("Omitted;")
                    && saved.contains("old evidence")
            );
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn no_clean_verdict_when_evidence_or_space_runs_out_and_no_retry_for_other_errors() {
    enum Exit {
        Unrecoverable,
        StillTooBig,
        NoEligiblePage,
        Other,
    }
    for exit in [
        Exit::Unrecoverable,
        Exit::StillTooBig,
        Exit::NoEligiblePage,
        Exit::Other,
    ] {
        let overflow = || rejection("context_length_exceeded", "over limit");
        let mut responses = vec![chat(Some(("a", "old")), 100)];
        if !matches!(exit, Exit::NoEligiblePage) {
            responses.push(chat(Some(("b", "latest")), 4_000));
        }
        responses.push(if matches!(exit, Exit::Other) {
            rejection("invalid_request_error", "unsupported schema")
        } else {
            overflow()
        });
        match exit {
            Exit::Unrecoverable => responses.push(chat(Some(("c", "old")), 500)),
            Exit::StillTooBig => responses.push(overflow()),
            _ => (),
        }
        let count = responses.len();
        responses.push(chat(None, 100));
        Server::run(responses, async |server| {
            let mut review = Review {
                lose_page: true,
                ..Review::default()
            };
            let failure = drive(server, &mut review)
                .await
                .0
                .err()
                .expect("no verdict");
            assert_eq!(server.requests().len(), count);
            assert_eq!(
                failure.message.contains("Incomplete review"),
                !matches!(exit, Exit::Other),
                "{failure}"
            );
        })
        .await;
    }
}

#[test]
fn image_bytes_are_not_text_and_their_slot_becomes_the_exact_invocation() {
    use rig_core::message::ImageMediaType;
    let mut request = request();
    let mut plan = Projection::new(CONTINUE, Some(7_000));
    let image = ToolCall::from_wire(
        "img",
        ToolFunction::new(
            ToolName::new("view_image").unwrap(),
            json!({"path":"figure.png"}),
        ),
    );
    let data = "AAAA".repeat(20_000);
    batch(
        &mut plan,
        &mut request,
        100,
        vec![(
            image,
            ToolResultContent::image_base64(data.clone(), Some(ImageMediaType::PNG), None),
            false,
        )],
    );
    assert!(
        serde_json::to_string(&*plan.view(&request))
            .unwrap()
            .contains(&data)
    );
    batch(
        &mut plan,
        &mut request,
        6_200,
        vec![(
            call("src", "file"),
            ToolResultContent::text("latest"),
            false,
        )],
    );
    let view = plan.view(&request);
    let Message::User { content } = &view.chat_history[3] else {
        panic!()
    };
    let UserContent::ToolResult(result) = &content[0] else {
        panic!()
    };
    assert_eq!(result.call.wire(), "img");
    assert_eq!(
        result.content[0].as_text(),
        Some(r#"Omitted; not evidence. Re-read view_image({"path":"figure.png"})"#)
    );
    assert!(!serde_json::to_string(&*view).unwrap().contains(&data));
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
