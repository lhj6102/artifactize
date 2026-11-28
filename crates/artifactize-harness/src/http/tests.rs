use std::{sync::Mutex, time::Duration};

use rig_core::{
    completion::ToolDefinition,
    http_client::StatusCode,
    message::{AssistantContent, UserContent},
    providers::{anthropic::AnthropicConfig, openai::OpenAIConfig},
    test_utils::{MockHttpResponse, SequencedHttpClient},
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    ToolOutput,
    budgets::Budgets,
    error::{Attempt, Code},
    verdict::Priority,
};

mod budgets;
mod issues;
mod repair;

const MODEL: &str = "exact-model";
const SESSION: &str = "0f4c2a9e-review-session";
const TOOL: &str = "a-tools_inspect_a";

struct Fixture {
    backend: String,
    budgets: Budgets,
    calls: Mutex<Vec<Call>>,
}

struct Outcome {
    result: Result<Judgment, Failure>,
    attempts: Vec<Attempt>,
}

// Calls the model requested, and which received a tool result.
type Call = (String, Option<bool>);

#[derive(Default)]
struct Observer {
    calls: Vec<Call>,
    attempts: Vec<Attempt>,
}

impl Io for Observer {
    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Attempt(attempt) => self.attempts.push(attempt),
            Event::Message {
                message: Message::Assistant { content, .. },
                ..
            } => {
                self.calls
                    .extend(content.iter().filter_map(|part| match part {
                        AssistantContent::ToolCall(call) => {
                            Some((call.id.wire().into_owned(), None))
                        }
                        _ => None,
                    }));
            }
            Event::ToolResults {
                results: Message::User { content },
                failed,
                ..
            } => {
                for (result, failed) in content
                    .iter()
                    .filter_map(|part| match part {
                        UserContent::ToolResult(result) => Some(result),
                        _ => None,
                    })
                    .zip(failed)
                {
                    self.calls
                        .iter_mut()
                        .rev()
                        .find(|(id, reply)| reply.is_none() && id.as_str() == result.call.wire())
                        .expect("a tool result answers an observed call")
                        .1 = Some(*failed);
                }
            }
            _ => {}
        }
    }

    async fn invoke(
        &mut self,
        name: &str,
        arguments: Value,
        _cancellation: CancellationToken,
    ) -> ToolOutput {
        assert_eq!(name, TOOL);
        if arguments.get("path").and_then(Value::as_str).is_none() {
            return ToolOutput::error("Expected a path.");
        }
        ToolOutput {
            failed: false,
            content: vec![
                Content::Text("tool evidence".into()),
                Content::Json(json!({"ok":true})),
            ],
        }
    }
}

impl Fixture {
    fn new(backend: &str) -> Self {
        Self {
            backend: backend.into(),
            budgets: Budgets::default(),
            calls: Mutex::default(),
        }
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    async fn run(&self, responses: Vec<MockHttpResponse>) -> (Outcome, SequencedHttpClient) {
        let http = SequencedHttpClient::new(responses);
        let client = match self.backend.as_str() {
            "openai" => Client::from_openai(
                Box::new(
                    OpenAIConfig::new("fake-openai-key")
                        .connect(http.clone())
                        .responses(MODEL),
                ),
                "fake-openai-key".into(),
            ),
            "anthropic" => Client::from_anthropic(
                Box::new(
                    AnthropicConfig::new("fake-anthropic-key")
                        .connect(http.clone())
                        .completion(MODEL),
                ),
                "fake-anthropic-key".into(),
            ),
            _ => panic!("unknown mock backend"),
        };
        (self.review(&client, &CancellationToken::new()).await, http)
    }

    async fn review(&self, client: &Client, cancellation: &CancellationToken) -> Outcome {
        let model = MODEL.parse().unwrap();
        let limits = self.budgets.resolve().unwrap();
        let mut io = Observer::default();
        let result = review(client, Review {
            model: &model,
            reasoning: Some("high"),
            cache_key: SESSION,
            system: "Review the evidence.".into(),
            prompt: "Check a.".into(),
            tools: vec![ToolDefinition {
                name: TOOL.into(),
                description: "Read evidence.".into(),
                parameters: json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}),
            }],
            red_at: Some(Priority::P1),
            limits,
            cancellation,
        }, &mut io).await;
        *self.calls.lock().unwrap() = io.calls;
        Outcome {
            result,
            attempts: io.attempts,
        }
    }
}

fn sse(events: Vec<Value>) -> MockHttpResponse {
    MockHttpResponse::success_typed(
        events
            .into_iter()
            .enumerate()
            .map(|(index, mut event)| {
                event["sequence_number"] = json!(index);
                format!(
                    "event: {}\ndata: {event}\n\n",
                    event["type"].as_str().unwrap()
                )
            })
            .collect::<String>(),
        "text/event-stream",
    )
}

fn openai_response(
    model: &str,
    status: &str,
    output: Vec<Value>,
    usage: Value,
) -> MockHttpResponse {
    let mut events = Vec::new();
    for (index, item) in output.iter().enumerate() {
        if item["type"] == "function_call" {
            events.push(
                json!({"type":"response.output_item.added","output_index":index,"item":item}),
            );
            events
                .push(json!({"type":"response.output_item.done","output_index":index,"item":item}));
        }
    }
    let response = json!({
        "id":"resp_1",
        "object":"response",
        "created_at":1,
        "model":model,
        "status":status,
        "output":output,
        "usage":usage,
    });
    events.push(json!({
        "type":if status == "completed" {
            "response.completed"
        } else {
            "response.incomplete"
        },
        "response":response,
    }));
    sse(events)
}

fn message(text: &str) -> Value {
    json!({
        "type":"message",
        "id":"msg_1",
        "role":"assistant",
        "status":"completed",
        "content":[{"type":"output_text","text":text,"annotations":[]}],
    })
}

fn call(id: &str, name: &str) -> Value {
    json!({
        "type":"function_call",
        "id":format!("fc_{id}"),
        "call_id":id,
        "name":name,
        "arguments":"{\"path\":\"file.txt\"}",
        "status":"completed",
    })
}

fn final_openai() -> MockHttpResponse {
    openai_response(
        "exact-model",
        "completed",
        vec![message(
            "{\"issues\":[{\"priority\":\"P2\",\"reason\":\"minor\"}]}",
        )],
        json!({
            "input_tokens":10,
            "output_tokens":4,
            "total_tokens":14,
            "input_tokens_details":{"cached_tokens":0},
            "output_tokens_details":{"reasoning_tokens":2},
        }),
    )
}

/// An Anthropic final answer of `text`.
fn anthropic_text(text: &str) -> MockHttpResponse {
    sse(vec![
        json!({"type":"message_start","message":{
            "id":"msg_1","type":"message","role":"assistant","model":"exact-model",
            "content":[],"usage":{"input_tokens":1,"output_tokens":0}
        }}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":1}}),
        json!({"type":"message_stop"}),
    ])
}

fn anthropic_response(tools: bool, stop: &str) -> MockHttpResponse {
    let content = if tools {
        json!({"type":"tool_use","id":"call_1","name":"a-tools_inspect_a","input":{}})
    } else {
        json!({"type":"text","text":""})
    };
    let delta = if tools {
        json!({"type":"input_json_delta","partial_json":"{\"path\":\"file.txt\"}"})
    } else {
        json!({"type":"text_delta","text":"{\"issues\":[{\"priority\":\"P0\",\"reason\":\"broken\"}]}"})
    };
    sse(vec![
        json!({
            "type":"message_start",
            "message":{
                "id":"msg_1",
                "type":"message",
                "role":"assistant",
                "model":"exact-model",
                "content":[],
                "stop_reason":null,
                "stop_sequence":null,
                "usage":{
                    "input_tokens":10,
                    "output_tokens":0,
                    "cache_read_input_tokens":2,
                    "cache_creation_input_tokens":5,
                    "cache_creation":{"ephemeral_1h_input_tokens":3,"ephemeral_5m_input_tokens":2},
                },
            },
        }),
        json!({"type":"content_block_start","index":0,"content_block":content}),
        json!({"type":"content_block_delta","index":0,"delta":delta}),
        json!({"type":"content_block_stop","index":0}),
        json!({
            "type":"message_delta",
            "delta":{"stop_reason":stop,"stop_sequence":null},
            "usage":{"output_tokens":4},
        }),
        json!({"type":"message_stop"}),
    ])
}
