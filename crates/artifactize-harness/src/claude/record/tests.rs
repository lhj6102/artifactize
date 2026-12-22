use serde_json::json;

use super::*;

#[test]
fn usage_keeps_each_counters_highest_report_and_counts_cache_as_input() {
    let mut counters = Counters::default();
    for usage in [
        json!({"input_tokens": 2, "output_tokens": 24, "cache_read_input_tokens": 1214, "cache_creation_input_tokens": 93}),
        json!({"input_tokens": 2, "output_tokens": 212, "cache_read_input_tokens": 1214, "cache_creation_input_tokens": 93,
               "cache_creation": {"ephemeral_1h_input_tokens": 93}, "output_tokens_details": {"thinking_tokens": 38}}),
    ] {
        merge(&mut counters, &serde_json::from_value(usage).unwrap());
    }
    assert_eq!(counters.total(), 2 + 1214 + 93 + 212);
    assert_eq!(
        serde_json::to_value(counters.usage()).unwrap(),
        json!({
            "inputTokens": 1309, "outputTokens": 212, "totalTokens": 1521,
            "cacheReadTokens": 1214, "cacheWriteTokens": 93, "cacheWrite1hTokens": 93,
            "reasoningTokens": 38,
        })
    );
}

#[test]
fn a_reached_limit_names_its_window_and_reset() {
    let limit: RateLimit = serde_json::from_value(
        json!({"status": "rejected", "resetsAt": 1794489000, "rateLimitType": "five_hour"}),
    )
    .unwrap();
    assert!(reached(&limit));
    let failure = limit_failure(&limit);
    assert_eq!(failure.code, Code::Quota);
    assert_eq!(
        failure.message,
        "Claude Code subscription limit reached in the 5-hour window; it resets at 2026-11-12T13:10:00Z."
    );
}

#[test]
fn tool_calls_are_saved_under_artifactize_tool_names() {
    let message = assistant(
        &"msg_1".parse().unwrap(),
        &[
            Block::Text {
                text: "Reading.".into(),
            },
            Block::ToolUse {
                id: "toolu_1".parse().unwrap(),
                name: "mcp__artifactize__read".into(),
                input: json!({"path": "README.md"}),
            },
        ],
    )
    .unwrap();
    let Message::Assistant { id, content } = message else {
        panic!("an assistant message")
    };
    assert_eq!(id.as_deref(), Some("msg_1"));
    let AssistantContent::ToolCall(call) = &content[1] else {
        panic!("a tool call")
    };
    assert_eq!(call.function.name.as_ref(), "read");
    assert_eq!(call.id.wire(), "toolu_1");
}
