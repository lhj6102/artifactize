use rig_core::message::{ToolCall, ToolFunction, ToolName, ToolResultContent};
use serde_json::json;

use super::*;

fn call(id: &str, name: &str) -> ToolCall {
    ToolCall::from_wire(
        id,
        ToolFunction::new(ToolName::new(name).unwrap(), json!({})),
    )
}

#[test]
fn a_summary_counts_turns_tokens_and_failed_calls() {
    let answer = Message::Assistant {
        id: None,
        content: vec![
            AssistantContent::ToolCall(call("c1", "read")),
            AssistantContent::ToolCall(call("c2", "list")),
        ],
    };
    let results = Message::tool_results(
        [call("c1", "read"), call("c2", "list")]
            .into_iter()
            .map(|call| call.result(vec![ToolResultContent::text("ok")]))
            .collect(),
    );
    let unanswered = Message::Assistant {
        id: None,
        content: vec![AssistantContent::ToolCall(call("c3", "read"))],
    };
    let events = [
        json!({"kind":"review","backend":"openai","model":"m","at":"2026-10-06T01:00:00Z"}),
        json!({"kind":"attempt","turn":1,"attempt":1,"usage":{},"error":"busy"}),
        json!({
            "kind":"attempt",
            "turn":1,
            "attempt":2,
            "usage":{"inputTokens":10,"outputTokens":4,"cacheReadTokens":2},
        }),
        json!({"kind":"message","turn":1,"message":answer}),
        json!({"kind":"message","turn":2,"message":results,"isError":[true,false]}),
        json!({
            "kind":"attempt",
            "turn":2,
            "attempt":1,
            "usage":{"inputTokens":20,"outputTokens":6},
        }),
        json!({"kind":"end","result":{"verdict":"GREEN"}}),
        json!({"kind":"send","send":1}),
        json!({
            "kind":"attempt",
            "send":1,
            "turn":1,
            "attempt":1,
            "usage":{"inputTokens":30,"outputTokens":1,"reasoningTokens":1},
        }),
        json!({"kind":"message","send":1,"turn":1,"message":unanswered}),
        json!({"kind":"answer","send":1,"error":"stopped","at":"2026-10-06T01:00:02.5Z"}),
    ];
    let root = crate::test_os::tempdir();
    let path = root.path().join("session.jsonl");
    std::fs::write(
        &path,
        events
            .iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    let summary = Summary::new(&Conversation::load(&path).unwrap().unwrap());
    assert_eq!(
        summary.backend,
        Some(crate::config::Provider::Openai.into())
    );
    assert_eq!(
        summary.duration_ms,
        Some(std::time::Duration::from_millis(2500))
    );
    assert_eq!(summary.follow_ups, 1);
    let turns: Vec<_> = summary
        .turns
        .iter()
        .map(|turn| (turn.follow_up, turn.turn, turn.attempts))
        .collect();
    assert_eq!(turns, [(None, 1, 2), (None, 2, 1), (Some(1), 1, 1)]);
    assert_eq!(
        json!(summary.tokens),
        json!({"inputTokens":60,"outputTokens":11,"cacheReadTokens":2,"reasoningTokens":1})
    );
    assert_eq!(
        json!(summary.tool_calls),
        json!({"list":{"calls":1,"failed":0},"read":{"calls":2,"failed":2}})
    );
    assert_eq!(
        tokens_text(&summary.tokens).unwrap(),
        "input 60 · output 11 · cache read 2 · reasoning 1"
    );
}
