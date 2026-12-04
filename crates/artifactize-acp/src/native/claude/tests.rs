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
               "name": "Read", "kind": "read", "locations": [{"path": crate::platform::path_text(&cwd.path().join("test.txt"))}],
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
        assert_eq!(stop(serde_json::from_value(event).unwrap()), Ok(reason));
    }
    let login =
        json!({"subtype": "success", "is_error": true, "result": "Not logged in · Run /login"});
    assert_eq!(
        stop(serde_json::from_value(login).unwrap()),
        Err("Sign in with `claude auth login` and try again.".into())
    );
}

/// What Chat sends with an image, a text file and a link reaches Claude Code as human input.
#[test]
fn a_chat_prompts_attachments_reach_claude_as_human_input() {
    let blocks = prompt::convert(super::super::tests::chat_prompt()).unwrap();
    assert_eq!(
        wire::human_message("one", blocks)["message"]["content"],
        json!([
            {"type": "text", "text": "Compare these"},
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "aW1n"}},
            {"type": "text", "text": "notes.txt"},
            {"type": "text", "text": "https://example.com/spec"},
            {"type": "text", "text": "\n<context ref=\"notes.txt\">\none\ntwo\n</context>"},
        ])
    );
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

/// Every update the CLI's `lines` give, in order.
fn bridged(lines: Vec<Value>, cwd: &std::path::Path) -> Vec<Value> {
    let mut updates = Updates::default();
    let mut sent = Vec::new();
    for line in lines {
        updates
            .line(serde_json::from_value(line).unwrap(), cwd, |update| {
                sent.push(update);
                Ok(())
            })
            .unwrap();
    }
    sent
}

#[test]
fn a_read_names_its_lines_and_an_edit_shows_the_diff_claude_applied() {
    let cwd = tempfile::tempdir().unwrap();
    let file = cwd.path().join("total.ts");
    let path = crate::platform::path_text(&file);
    let sent = bridged(
        vec![
            json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "id": "read", "name": "Read", "input": {"file_path": "total.ts", "offset": 10, "limit": 11}},
                {"type": "tool_use", "id": "edit", "name": "Edit", "input": {"file_path": "total.ts", "old_string": "a", "new_string": "b"}},
            ]}}),
            json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": "read", "content": [{"type": "text", "text": "10 a"}]},
            ]}}),
            json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": "edit", "content": "The file was updated."},
            ]}, "tool_use_result": {"filePath": path, "structuredPatch": [
                {"oldStart": 9, "oldLines": 3, "newStart": 9, "newLines": 3, "lines": [" before", "-a", "+b", " after"]},
                {"oldStart": 40, "oldLines": 1, "newStart": 40, "newLines": 1, "lines": ["-a2", "+b2"]},
            ]}}),
        ],
        cwd.path(),
    );
    assert_eq!(sent[0]["name"], "Read", "the CLI's own tool name");
    assert_eq!(sent[0]["title"], format!("Read: {path} (lines 10-20)"));
    assert_eq!(sent[0]["locations"], json!([{"path": path, "line": 10}]));
    let applied = sent
        .iter()
        .find(|update| update["toolCallId"] == "edit" && update["status"] == "completed")
        .unwrap();
    assert_eq!(
        applied["content"],
        json!([
            {"type": "diff", "path": path, "oldText": "before\na\nafter\n", "newText": "before\nb\nafter\n"},
            {"type": "diff", "path": path, "oldText": "a2\n", "newText": "b2\n"},
            {"type": "content", "content": {"type": "text", "text": "The file was updated."}},
        ]),
        "every hunk Claude Code applied, then its text"
    );
}

#[test]
fn a_tools_image_result_reaches_acp_as_an_image() {
    let cwd = tempfile::tempdir().unwrap();
    let sent = bridged(
        vec![
            json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "id": "shot", "name": "Read", "input": {"file_path": "shot.png"}},
            ]}}),
            json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": "shot", "content": [
                    {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}},
                ]},
            ]}}),
        ],
        cwd.path(),
    );
    assert_eq!(
        sent[1]["content"],
        json!([{"type": "content", "content": {"type": "image", "mimeType": "image/png", "data": "iVBORw0KGgo="}}])
    );
}
