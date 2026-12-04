use serde_json::{Value, json};

use super::{Config, Updates, prompt, stop, wire};

#[test]
fn claude_text_and_tools_reach_acp_once_and_in_order() {
    let mut updates = Updates::default();
    let mut sent = Vec::new();
    let cwd = tempfile::tempdir().unwrap();
    let cli = [
        json!({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "Plan"}}}),
        json!({"type": "stream_event", "event": {"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "Café"}}}),
        json!({"type": "assistant", "message": {"id": "a", "content": [
            {"type": "thinking", "thinking": "Plan"}, {"type": "text", "text": "Café!"},
            {"type": "tool_use", "id": "one", "name": "Read", "input": {"file_path": "test.txt"}},
        ]}}),
        json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "one", "content": [{"type": "text", "text": "The file"}]},
        ]}}),
    ];
    for line in cli {
        updates
            .line(
                serde_json::from_value(line).unwrap(),
                cwd.path(),
                |update| {
                    sent.push(update);
                    Ok(())
                },
            )
            .unwrap();
    }
    assert_eq!(
        sent,
        vec![
            json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "Plan"}}),
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Café"}}),
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "!"}}),
            json!({"sessionUpdate": "tool_call", "toolCallId": "one", "title": format!("Read: {}", crate::platform::path_text(&cwd.path().join("test.txt"))),
               "kind": "read", "locations": [{"path": crate::platform::path_text(&cwd.path().join("test.txt"))}],
               "rawInput": {"file_path": "test.txt"}, "status": "in_progress"}),
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "one", "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": "The file"}}]}),
        ]
    );
}

#[test]
fn permission_before_consolidated_tool_call_references_one_acp_call() {
    let cwd = tempfile::tempdir().unwrap();
    let mut updates = Updates::default();
    let mut sent = Vec::new();
    let input = json!({"command": "example", "description": "Check output"});
    let mut emit = |update| {
        sent.push(update);
        Ok(())
    };
    let call = updates
        .permission(cwd.path(), &"a".parse().unwrap(), "Bash", &input, &mut emit)
        .unwrap();
    updates
        .line(
            serde_json::from_value(json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "id": "a", "name": "Bash", "input": input},
            ]}}))
            .unwrap(),
            cwd.path(),
            &mut emit,
        )
        .unwrap();
    updates.finish("cancelled", emit).unwrap();
    assert_eq!(call["toolCallId"], "a");
    assert_eq!(call["rawInput"]["command"], "example");
    assert_eq!(
        sent.iter()
            .map(|update| (&update["sessionUpdate"], &update["status"]))
            .collect::<Vec<_>>(),
        vec![
            (&json!("tool_call"), &json!("pending")),
            (&json!("tool_call_update"), &json!("in_progress")),
            (&json!("tool_call_update"), &json!("cancelled")),
        ]
    );
}

#[test]
fn native_model_options_keep_their_own_effort_choices_without_bypass() {
    let initialized = serde_json::from_value(json!({"current_permission_mode": "default", "models": [
        {"value": "default", "displayName": "Default", "supportsEffort": true, "supportedEffortLevels": ["low", "high"]},
        {"value": "haiku", "displayName": "Haiku", "supportsEffort": false},
    ]})).unwrap();
    let mut config = Config::new(initialized, Some(json!({"applied": {"effort": "low"}})));
    assert_eq!(config.options()[2]["currentValue"], "low");
    assert_eq!(config.options()[2]["category"], "thought_level");
    assert!(config.select("mode", "bypassPermissions").is_err());
    assert_eq!(
        config.select("effort", "default").unwrap().request(),
        json!({"subtype": "apply_flag_settings", "settings": {"effortLevel": null}})
    );
    let selection = config.select("model", "haiku").unwrap();
    assert_eq!(
        selection.request(),
        json!({"subtype": "set_model", "model": "haiku"})
    );
    config.apply(selection, &Value::Null).unwrap();
    assert_eq!(config.options()[0]["currentValue"], "haiku");
    assert_eq!(config.options().len(), 2);
}

#[test]
fn maps_claude_terminal_reasons_and_auth_errors() {
    for (event, reason) in [
        (json!({"subtype": "success"}), "end_turn"),
        (
            json!({"subtype": "error_during_execution", "is_error": true, "stop_reason": "refusal"}),
            "refusal",
        ),
        (
            json!({"subtype": "error_during_execution", "is_error": true, "stop_reason": "max_tokens"}),
            "max_tokens",
        ),
        (json!({"subtype": "error_max_turns"}), "max_turn_requests"),
        (
            json!({"subtype": "success", "terminal_reason": "aborted_tools"}),
            "cancelled",
        ),
    ] {
        assert_eq!(
            stop(&serde_json::from_value(event).unwrap(), None, None),
            Ok(reason)
        );
    }
    let login =
        json!({"subtype": "success", "is_error": true, "result": "Not logged in · Run /login"});
    let reply = stop(&serde_json::from_value(login).unwrap(), None, None)
        .unwrap_err()
        .frame(&json!(1));
    assert_eq!(reply["error"]["code"], -32000);
    assert_eq!(reply["error"]["data"]["errorKind"], "auth_required");
}

#[test]
fn sends_native_multimodal_content_as_human_input() {
    let blocks = prompt::convert(vec![
        json!({"type": "text", "text": "/mcp:sample:describe things\nwith arguments"}),
        json!({"type": "image", "mimeType": "image/png", "data": "aW1hZ2U="}),
        json!({"type": "resource", "resource": {"uri": "file:///notes.txt", "mimeType": "text/plain", "blob": "aGVsbG8="}}),
    ]).unwrap();
    let message = wire::human_message("one", blocks);
    assert_eq!(message["origin"], json!({"kind": "human"}));
    assert_eq!(
        message["message"]["content"],
        json!([
            {"type": "text", "text": "/sample:describe (MCP) things\nwith arguments"},
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "aW1hZ2U="}},
            {"type": "text", "text": "[@notes.txt](file:///notes.txt)"},
            {"type": "text", "text": "\n<context ref=\"file:///notes.txt\">\nhello\n</context>"},
        ])
    );
}

#[test]
fn an_mcp_results_resource_links_reach_acp_beside_its_text() {
    let cwd = tempfile::tempdir().unwrap();
    let mut updates = Updates::default();
    let mut sent = Vec::new();
    let run = "artifactize:run/run-live";
    // Claude Code shows the model each link as a text line and keeps the blocks beside it.
    let cli = [
        json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "verify", "name": "mcp__artifactize__verify", "input": {}},
        ]}}),
        json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "verify", "content": [
                {"type": "text", "text": "{\"run\":\"run-live\"}"},
                {"type": "text", "text": format!("[Resource link: run-live] {run}")},
            ]},
        ]}, "tool_use_result": {"content": [], "resourceLinks": [
            {"type": "resource_link", "uri": run, "name": "run-live", "title": "Run run-live"},
            {"type": "resource_link", "name": "no address"},
        ]}}),
    ];
    for line in cli {
        updates
            .line(
                serde_json::from_value(line).unwrap(),
                cwd.path(),
                |update| {
                    sent.push(update);
                    Ok(())
                },
            )
            .unwrap();
    }
    assert_eq!(
        sent[1]["content"],
        json!([
            {"type": "content", "content": {"type": "text", "text": format!("{{\"run\":\"run-live\"}}\n[Resource link: run-live] {run}")}},
            {"type": "content", "content": {"type": "resource_link", "uri": run, "name": "run-live", "title": "Run run-live"}},
        ])
    );
}
