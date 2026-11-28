use super::*;
use rig_core::{
    completion::ToolDefinition,
    message::{LocalCallId, ToolFunction},
    providers::openai::OpenAIConfig,
    test_utils::SequencedHttpClient,
};
use serde_json::json;

#[derive(Default)]
struct Calls(Vec<String>);

impl Handler for Calls {
    fn event(&mut self, _: Event<'_>) {}

    async fn invoke(&mut self, call: &ToolCall, _: ToolContext<'_>) -> Result<Outcome, Failure> {
        self.0.push(call.function.name.to_string());
        Ok(Outcome {
            failed: false,
            content: vec![ToolResultContent::text("tool output with fixture-secret")],
        })
    }
}

#[tokio::test]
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
    let refused = driver
        .call_tool(&request, &call("not_offered"), &mut calls)
        .await
        .unwrap();
    assert!(refused.failed);
    assert!(calls.0.is_empty());
    let result = driver
        .call_tool(&request, &call("allowed"), &mut calls)
        .await
        .unwrap();
    assert_eq!(calls.0, ["allowed"]);
    assert_eq!(
        result.content,
        [ToolResultContent::text("tool output with [REDACTED]")]
    );
}
