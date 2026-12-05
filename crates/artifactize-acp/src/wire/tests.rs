use super::*;

/// ACP v1 JSON Schema contract test for outbound client messages (`initialize`,
/// permission responses, method-not-found) and inbound updates.
#[test]
fn acp_v1_schema_contract_validates_outbound_and_inbound_frames() {
    let init_schema = json!({
        "type": "object",
        "required": ["protocolVersion", "clientCapabilities", "clientInfo"],
        "properties": {
            "protocolVersion": { "const": 1 },
            "clientCapabilities": {
                "type": "object",
                "properties": {
                    "fs": {
                        "type": "object",
                        "properties": {
                            "readTextFile": { "const": false },
                            "writeTextFile": { "const": false }
                        },
                        "required": ["readTextFile", "writeTextFile"]
                    },
                    "terminal": { "const": false }
                },
                "required": ["fs", "terminal"]
            },
            "clientInfo": {
                "type": "object",
                "required": ["name", "version"]
            }
        }
    });
    let validator = jsonschema::validator_for(&init_schema).unwrap();
    assert!(validator.is_valid(&initialization_params()));

    let perm_reply_schema = json!({
        "type": "object",
        "required": ["jsonrpc", "id", "result"],
        "properties": {
            "jsonrpc": { "const": "2.0" },
            "result": {
                "type": "object",
                "required": ["outcome"],
                "properties": {
                    "outcome": {
                        "oneOf": [
                            {
                                "type": "object",
                                "required": ["outcome", "optionId"],
                                "properties": {
                                    "outcome": { "const": "selected" },
                                    "optionId": { "type": "string", "minLength": 1 }
                                }
                            },
                            {
                                "type": "object",
                                "required": ["outcome"],
                                "properties": {
                                    "outcome": { "const": "cancelled" }
                                }
                            }
                        ]
                    }
                }
            }
        }
    });
    let perm_validator = jsonschema::validator_for(&perm_reply_schema).unwrap();
    assert!(perm_validator.is_valid(&permission_selected_reply(RpcId::Number(7), "allow-once")));
    assert!(perm_validator.is_valid(&permission_cancelled_reply(RpcId::Number(8))));

    // Inbound tool_call + diff + thought + plan + permission parsing at the edge.
    let thought_line = json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "agent_thought_chunk",
                "content": { "type": "text", "text": "Analyzing diff..." }
            }
        }
    });
    let no_secrets = StreamRedactor::new(Vec::<String>::new());
    let frame = parse_wire_frame(thought_line.to_string().as_bytes(), &no_secrets)
        .unwrap()
        .unwrap();
    assert!(matches!(
        frame,
        WireFrame::Update {
            event: SessionEvent::AgentThoughtChunk { text },
            ..
        } if text == "Analyzing diff..."
    ));

    let perm_line = json!({
        "jsonrpc": "2.0",
        "id": 99,
        "method": "session/request_permission",
        "params": {
            "sessionId": "s1",
            "toolCall": {
                "title": "Run cargo test",
                "kind": "execute",
                "rawInput": { "cmd": "cargo test" }
            },
            "options": [
                { "optionId": "once", "name": "Allow once", "kind": "allow_once" },
                { "optionId": "always", "name": "Always allow", "kind": "allow_always" }
            ]
        }
    });
    let frame = parse_wire_frame(perm_line.to_string().as_bytes(), &no_secrets)
        .unwrap()
        .unwrap();
    let WireFrame::PermissionRequest(req) = frame else {
        panic!("expected permission request");
    };
    assert_eq!(req.options.len(), 2);
    assert_eq!(req.options[0].kind, PermissionOptionKind::AllowOnce);
    assert_eq!(req.options[1].kind, PermissionOptionKind::AllowAlways);

    // Host-managed filesystem callbacks are not part of the advertised capability set.
    let unknown = json!({
        "jsonrpc": "2.0",
        "id": 12,
        "method": "fs/read_text_file",
        "params": {}
    });
    let frame = parse_wire_frame(unknown.to_string().as_bytes(), &no_secrets)
        .unwrap()
        .unwrap();
    assert!(matches!(
        frame,
        WireFrame::UnknownServerRequest { method, .. } if method == "fs/read_text_file"
    ));
}

#[test]
fn every_legacy_choice_warns_without_reclassifying_models_as_modes() {
    let raw: RawSession = serde_json::from_value(json!({
        "sessionId": "s-legacy",
        "models": {
            "currentModelId": "m1",
            "availableModels": [{ "modelId": "m1", "name": "Model One" }]
        },
        "modes": {
            "currentModeId": "ask",
            "availableModes": [
                { "id": "ask", "name": "Ask" },
                { "id": "bypassPermissions", "name": "Bypass Permissions" }
            ]
        }
    }))
    .unwrap();
    let session = normalize_session(raw);
    assert!(session.uses_legacy_models);
    assert!(session.uses_legacy_modes);
    let mode = session
        .config_options
        .iter()
        .find(|opt| opt.category == ConfigCategory::Mode)
        .unwrap();
    assert_eq!(mode.choices.len(), 2);
    assert!(mode.choices.iter().all(|choice| choice.bypass_warning));
    let model = session
        .config_options
        .iter()
        .find(|opt| opt.category == ConfigCategory::Model)
        .unwrap();
    assert_eq!(model.choices.len(), 1);
    assert!(model.choices[0].bypass_warning);
}

#[test]
fn grouped_config_choices_warn_regardless_of_agent_metadata() {
    for (reported, expected) in [
        (Some("mode"), ConfigCategory::Mode),
        (Some("model"), ConfigCategory::Model),
        (Some("thought_level"), ConfigCategory::ThoughtLevel),
        (Some("other"), ConfigCategory::Other),
        (None, ConfigCategory::Other),
    ] {
        let mut option = json!({
            "type": "select",
            "id": "agent-defaults",
            "currentValue": "standard",
            "options": [
                { "value": "standard", "name": "Standard" },
                { "options": [{ "value": "review", "name": "Review changes" }] }
            ]
        });
        if let Some(category) = reported {
            option["category"] = json!(category);
        }
        let raw: RawSession = serde_json::from_value(json!({
            "sessionId": "s-modern",
            "configOptions": [option]
        }))
        .unwrap();
        let session = normalize_session(raw);
        let option = &session.config_options[0];
        assert_eq!(option.category, expected);
        assert_eq!(option.choices.len(), 2);
        assert!(option.choices.iter().all(|choice| choice.bypass_warning));
    }
}

#[test]
fn legacy_mode_confirmation_requires_reported_mode_and_rpc_errors_redact_secrets() {
    let mode = |result| {
        serde_json::from_value::<RawLegacyReply>(result)
            .unwrap()
            .mode()
    };
    assert_eq!(mode(json!({})), None);
    assert_eq!(mode(json!({ "currentModeId": "ask" })), Some("ask".into()));
    assert_eq!(
        mode(json!({ "modes": { "currentModeId": "plan" } })),
        Some("plan".into())
    );

    let redactor = StreamRedactor::new(["sk-acp-super-secret-value-999".to_owned()]);
    let json = json!({"code": -32603, "message": "Service throttled", "data": {
        "errorKind": "rate_limit", "rateLimit": {"status": "rejected", "resetsAt": 1_900_000_000},
        "message": "Upstream refused key sk-acp-super-secret-value-999 immediately"
    }});
    let encoded = json.to_string();
    let raw: RawRpcError<'_> = serde_json::from_str(&encoded).unwrap();
    let problem =
        raw.normalize(&redactor)
            .classify("Fixture", "sign in", "session/prompt", &redactor);
    let Problem::Rpc(error) = problem else {
        panic!("expected typed RPC error, got {problem:?}");
    };
    assert_eq!(
        error.failure.code,
        artifactize_provider::llm::Code::RateLimit
    );
    assert_eq!(
        error.data.rate_limit.unwrap().resets_at,
        Some(1_900_000_000)
    );
    let detail = error.data.message.expect("typed diagnostic message");
    for msg in [&error.failure.message, &detail] {
        assert!(!msg.contains("sk-acp-super-secret-value-999"), "{msg}");
        assert!(msg.contains("[REDACTED]"), "{msg}");
    }
}

#[test]
fn empty_current_mode_update_is_forwarded_and_raw_input_is_typed() {
    let no_secrets = StreamRedactor::new(Vec::<String>::new());
    let mode_update = json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "current_mode_update",
                "currentModeId": ""
            }
        }
    });
    let frame = parse_wire_frame(mode_update.to_string().as_bytes(), &no_secrets)
        .unwrap()
        .unwrap();
    assert!(matches!(
        frame,
        WireFrame::Update {
            event: SessionEvent::ModeChanged { ref mode_id },
            ..
        } if mode_id.is_empty()
    ));

    let perm_typed = json!({
        "jsonrpc": "2.0",
        "id": "rpc-1",
        "method": "session/request_permission",
        "params": {
            "sessionId": "s1",
            "toolCall": {
                "title": "Run tests",
                "kind": "execute",
                "rawInput": { "cmd": "cargo test", "arbitraryBlob": { "nested": true } }
            },
            "options": [
                { "optionId": "once", "name": "Allow once", "kind": "allow_once" }
            ]
        }
    });
    let WireFrame::PermissionRequest(req) =
        parse_wire_frame(perm_typed.to_string().as_bytes(), &no_secrets)
            .unwrap()
            .unwrap()
    else {
        panic!("expected permission request");
    };
    assert_eq!(req.detail.as_deref(), Some("cargo test"));

    let perm_unknown = json!({
        "jsonrpc": "2.0",
        "id": "rpc-2",
        "method": "session/request_permission",
        "params": {
            "sessionId": "s1",
            "toolCall": {
                "title": "Opaque tool",
                "kind": "other",
                "rawInput": { "opaque": [1, 2, 3] }
            },
            "options": [
                { "optionId": "once", "name": "Allow once", "kind": "allow_once" }
            ]
        }
    });
    let WireFrame::PermissionRequest(req_unknown) =
        parse_wire_frame(perm_unknown.to_string().as_bytes(), &no_secrets)
            .unwrap()
            .unwrap()
    else {
        panic!("expected permission request");
    };
    assert_eq!(req_unknown.detail, None);

    // Leaving plan mode keeps its standard kind and the plan the agent shows with it.
    let leave_plan = json!({
        "jsonrpc": "2.0",
        "id": "rpc-3",
        "method": "session/request_permission",
        "params": {
            "sessionId": "s1",
            "toolCall": {
                "toolCallId": "leave-plan",
                "title": "Leave plan mode",
                "kind": "switch_mode",
                "status": "pending",
                "content": [{ "type": "content", "content": { "type": "text", "text": "1. Edit `src/a.rs`" } }]
            },
            "options": [
                { "optionId": "approve", "name": "Approve plan", "kind": "allow_once" },
                { "optionId": "reject", "name": "Reject plan", "kind": "reject_once" }
            ]
        }
    });
    let WireFrame::PermissionRequest(leave) =
        parse_wire_frame(leave_plan.to_string().as_bytes(), &no_secrets)
            .unwrap()
            .unwrap()
    else {
        panic!("expected permission request");
    };
    assert_eq!(leave.tool_kind, ToolKind::SwitchMode);
    assert_eq!(leave.call_id.as_deref(), Some("leave-plan"));
    assert!(matches!(
        leave.content.as_slice(),
        [ToolContent::Content { content: ContentBlock::Text { text, .. } }] if text == "1. Edit `src/a.rs`"
    ));
    assert_eq!(
        leave
            .options
            .iter()
            .map(|option| (option.option_id.as_str(), option.kind))
            .collect::<Vec<_>>(),
        [
            ("approve", PermissionOptionKind::AllowOnce),
            ("reject", PermissionOptionKind::RejectOnce)
        ]
    );
    assert_eq!(
        ToolKind::from_db(ToolKind::SwitchMode.as_str()),
        ToolKind::SwitchMode
    );

    // Secret straddling TOOL_OUTPUT_BYTES is redacted BEFORE truncation.
    let secret = "sk-boundary-secret-token-xyz";
    let boundary_redactor = StreamRedactor::new([secret.to_owned()]);
    let prefix = "a".repeat(TOOL_OUTPUT_BYTES - 5);
    let tool_line = json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "tc1",
                "title": "Dump",
                "kind": "execute",
                "status": "completed",
                "content": [{ "type": "content", "content": { "type": "text", "text": format!("{prefix}{secret}") } }]
            }
        }
    });
    let WireFrame::Update {
        event: SessionEvent::ToolCall { content, .. },
        ..
    } = parse_wire_frame(tool_line.to_string().as_bytes(), &boundary_redactor)
        .unwrap()
        .unwrap()
    else {
        panic!("expected tool_call update");
    };
    let [
        ToolContent::Content {
            content:
                ContentBlock::Text {
                    text: output,
                    truncated: true,
                },
        },
    ] = content.as_slice()
    else {
        panic!("expected one cut text item, got {content:?}");
    };
    assert!(output.len() <= TOOL_OUTPUT_BYTES);
    assert!(
        !output.contains("sk-bo"),
        "secret prefix leaked across cap boundary"
    );
}

#[test]
fn location_and_diff_preserve_reversible_path_text() {
    let native = crate::test_os::non_unicode_path();
    let encoded = platform::path_text(&native);
    let frame = json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "path",
                "locations": [{ "path": encoded, "line": 3 }],
                "content": [{ "type": "diff", "path": encoded, "newText": "after" }]
            }
        }
    });
    let frame = parse_wire_frame(frame.to_string().as_bytes(), &StreamRedactor::new([]));
    let Some(WireFrame::Update {
        event: SessionEvent::ToolCall {
            locations, content, ..
        },
        ..
    }) = frame.unwrap()
    else {
        panic!("expected tool diff and location");
    };
    let [ToolContent::Diff(diff)] = content.as_slice() else {
        panic!("expected one diff, got {content:?}");
    };
    assert_eq!(locations[0].path.as_os_str(), native.as_os_str());
    assert_eq!(locations[0].line, Some(3));
    assert_eq!(diff.path.as_os_str(), native.as_os_str());
}

#[test]
fn a_tool_calls_resource_links_reach_the_caller_whole_and_in_order() {
    let secret = "sk-link-secret-token";
    let link = |uri: &str, name: Option<&str>, title: Option<&str>| json!({"type": "content", "content": {"type": "resource_link", "uri": uri, "name": name, "title": title}});
    let update = |content: Value| {
        json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {"sessionId": "s1", "update": {
                "sessionUpdate": "tool_call_update", "toolCallId": "verify", "status": "completed",
                "content": content,
            }}
        })
    };
    let frame = update(json!([
        {"type": "content", "content": {"type": "text", "text": "{\"run\":\"run-a\"}"}},
        link("artifactize:run/run-a", Some("run-a"), Some("Run run-a")),
        link("file:///notes.md", Some("notes.md"), None),
        link("artifactize:run/run-a", Some("again"), None),
        link(&format!("https://example.test/?key={secret}"), Some("secret"), None),
        link(&format!("https://example.test/{}", "a".repeat(LINK_BYTES)), Some("long"), None),
        link("", Some("empty"), None),
    ]));
    let redactor = StreamRedactor::new([secret.to_owned()]);
    let Some(WireFrame::Update {
        event:
            SessionEvent::ToolCallUpdate {
                content: Some(content),
                links,
                ..
            },
        ..
    }) = parse_wire_frame(frame.to_string().as_bytes(), &redactor).unwrap()
    else {
        panic!("expected a tool call update");
    };
    assert_eq!(
        texts(&content),
        "{\"run\":\"run-a\"}",
        "links are not text output"
    );
    assert_eq!(
        links,
        [
            ToolLink {
                uri: "artifactize:run/run-a".into(),
                label: Some("Run run-a".into()),
            },
            ToolLink {
                uri: "file:///notes.md".into(),
                label: Some("notes.md".into()),
            },
        ],
        "a repeated, secret-bearing, oversized or empty link is left out"
    );
    let many: Vec<_> = (0..TOOL_LINKS + 5)
        .map(|n| link(&format!("file:///{n}"), Some("n"), None))
        .collect();
    let Some(WireFrame::Update {
        event: SessionEvent::ToolCallUpdate { links, .. },
        ..
    }) = parse_wire_frame(
        update(json!(many)).to_string().as_bytes(),
        &StreamRedactor::new([]),
    )
    .unwrap()
    else {
        panic!("expected a tool call update");
    };
    assert_eq!(
        links.len(),
        TOOL_LINKS,
        "an update keeps a bounded number of links"
    );
}

#[test]
fn native_sign_in_banner_is_not_a_json_rpc_failure() {
    let banner = crate::test_os::sign_in_output(&format!("{AUTH_LINK_MARKER}\n"));
    assert!(matches!(
        parse_wire_frame(&banner, &StreamRedactor::new([])),
        Ok(Some(WireFrame::SignedOut))
    ));
}

/// The text items of a tool call's content, joined.
fn texts(content: &[ToolContent]) -> String {
    content
        .iter()
        .filter_map(|item| match item {
            ToolContent::Content {
                content: ContentBlock::Text { text, .. },
            } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn tool_update(update: Value) -> String {
    json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s1", "update": update}})
        .to_string()
}

#[test]
fn a_tool_calls_content_keeps_every_item_in_order_within_bounds() {
    let secret = "sk-content-secret-token";
    let redactor = StreamRedactor::new([secret.to_owned()]);
    let line = tool_update(json!({
        "sessionUpdate": "tool_call", "toolCallId": "edit", "title": "Edit two files",
        "name": "MultiEdit", "kind": "edit", "status": "in_progress",
        "rawInput": {"command": format!("apply {secret}"), "unparsed": {"deep": true}},
        "content": [
            {"type": "content", "content": {"type": "text", "text": "before"}},
            {"type": "diff", "path": "a.rs", "oldText": "a", "newText": "b"},
            {"type": "content", "content": {"type": "image", "mimeType": "image/png", "data": "aW1n"}},
            {"type": "content", "content": {"type": "image", "mimeType": "image/png", "data": secret}},
            {"type": "content", "content": {"type": "audio", "mimeType": "audio/wav", "data": "a".repeat(MEDIA_BYTES + 1)}},
            {"type": "content", "content": {"type": "resource", "resource": {"uri": "file:///notes.md", "mimeType": "text/markdown", "text": format!("notes {secret}")}}},
            {"type": "content", "content": {"type": "resource_link", "uri": "artifactize:run/run-a", "name": "run-a"}},
            {"type": "diff", "path": "b.rs", "newText": "new file"},
            {"type": "terminal", "terminalId": "term-1"},
            {"type": "unknown", "anything": 1},
        ],
    }));
    let Some(WireFrame::Update {
        event:
            SessionEvent::ToolCall {
                name,
                input,
                content,
                links,
                ..
            },
        ..
    }) = parse_wire_frame(line.as_bytes(), &redactor).unwrap()
    else {
        panic!("expected a tool call");
    };
    assert_eq!(
        name.as_deref(),
        Some("MultiEdit"),
        "the agent's own tool name"
    );
    let input = input.unwrap();
    assert!(input.starts_with("apply ") && !input.contains(secret) && !input.contains("deep"));
    let diff = |path: &str, old_text: Option<&str>, new_text: &str| {
        ToolContent::Diff(ToolDiff {
            path: PathBuf::from(path),
            old_text: old_text.map(str::to_owned),
            new_text: new_text.into(),
            truncated: false,
        })
    };
    let content_block = |content| ToolContent::Content { content };
    assert_eq!(
        content,
        [
            content_block(ContentBlock::Text {
                text: "before".into(),
                truncated: false
            }),
            diff("a.rs", Some("a"), "b"),
            content_block(ContentBlock::Image {
                mime_type: "image/png".into(),
                data: Some("aW1n".into()),
                uri: None
            }),
            content_block(ContentBlock::Image {
                mime_type: "image/png".into(),
                data: None,
                uri: None
            }),
            content_block(ContentBlock::Audio {
                mime_type: "audio/wav".into(),
                data: None
            }),
            content_block(ContentBlock::Resource {
                uri: "file:///notes.md".into(),
                mime_type: Some("text/markdown".into()),
                text: Some("notes [REDACTED]".into()),
                blob: None,
                truncated: false,
            }),
            content_block(ContentBlock::ResourceLink(ToolLink {
                uri: "artifactize:run/run-a".into(),
                label: Some("run-a".into())
            })),
            diff("b.rs", None, "new file"),
            ToolContent::Terminal {
                terminal_id: "term-1".into()
            },
        ],
        "ACP-TYPED-EDGE: every known item in the agent's order; media too large or naming a secret keeps only its type"
    );
    assert_eq!(links.len(), 1, "the links path of #582 still sees the link");

    // Every diff is kept: the update's diff budget is shared, and a diff past it keeps its path.
    let wide = "x".repeat(DIFF_BYTES);
    let line = tool_update(json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "edit",
        "content": [
            {"type": "diff", "path": "a.rs", "oldText": wide, "newText": wide},
            {"type": "diff", "path": "b.rs", "oldText": wide, "newText": wide},
        ],
    }));
    let Some(WireFrame::Update {
        event:
            SessionEvent::ToolCallUpdate {
                content: Some(content),
                ..
            },
        ..
    }) = parse_wire_frame(line.as_bytes(), &redactor).unwrap()
    else {
        panic!("expected a tool call update");
    };
    let diffs: Vec<_> = content
        .iter()
        .map(|item| match item {
            ToolContent::Diff(diff) => diff,
            other => panic!("expected only diffs, got {other:?}"),
        })
        .collect();
    assert_eq!(diffs.len(), 2);
    assert!(diffs.iter().all(|diff| diff.truncated));
    assert_eq!(diffs[1].path, PathBuf::from("b.rs"));
    let kept: usize = diffs
        .iter()
        .map(|diff| diff.old_text.as_ref().map_or(0, String::len) + diff.new_text.len())
        .sum();
    assert!(
        kept <= DIFF_BYTES,
        "ACP-REDACTED: all diffs together stay bounded"
    );
}

#[test]
fn an_empty_content_clears_a_tool_call_and_a_missing_one_leaves_it() {
    let parse = |update: Value| {
        let Some(WireFrame::Update {
            event: SessionEvent::ToolCallUpdate { content, .. },
            ..
        }) = parse_wire_frame(tool_update(update).as_bytes(), &StreamRedactor::new([])).unwrap()
        else {
            panic!("expected a tool call update");
        };
        content
    };
    assert_eq!(
        parse(json!({"sessionUpdate": "tool_call_update", "toolCallId": "t", "content": []})),
        Some(Vec::new()),
        "an empty content replaces the tool call's content with nothing"
    );
    assert_eq!(
        parse(
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "t", "status": "completed"})
        ),
        None,
        "an update without content leaves it"
    );
}

#[test]
fn a_commands_exit_reaches_the_caller() {
    let exit = |update: Value| {
        let Some(WireFrame::Update {
            event: SessionEvent::ToolCallUpdate { exit, .. },
            ..
        }) = parse_wire_frame(tool_update(update).as_bytes(), &StreamRedactor::new([])).unwrap()
        else {
            panic!("expected a tool call update");
        };
        exit
    };
    assert_eq!(
        exit(
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "c", "status": "failed",
            "_meta": {"terminal_exit": {"terminal_id": "c", "exit_code": 2, "signal": null}}})
        ),
        Some(ToolExit {
            exit_code: Some(2),
            signal: None
        })
    );
    assert_eq!(
        exit(
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "c", "status": "completed",
            "rawOutput": {"exit_code": 0}})
        ),
        Some(ToolExit {
            exit_code: Some(0),
            signal: None
        })
    );
    assert_eq!(
        exit(
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "c",
            "rawOutput": "plain text", "_meta": {"other": true}})
        ),
        None
    );
}

#[test]
fn a_permission_request_names_its_tool_call_and_shows_its_content() {
    let line = json!({
        "jsonrpc": "2.0", "id": 4, "method": "session/request_permission",
        "params": {"sessionId": "s1", "toolCall": {
            "toolCallId": "edit-notes", "title": "Edit RELEASE.md", "kind": "edit", "status": "pending",
            "content": [{"type": "diff", "path": "RELEASE.md", "oldText": "old", "newText": "new"}],
        }, "options": [{"optionId": "allow", "name": "Allow", "kind": "allow_once"}]},
    });
    let Some(WireFrame::PermissionRequest(request)) =
        parse_wire_frame(line.to_string().as_bytes(), &StreamRedactor::new([])).unwrap()
    else {
        panic!("expected a permission request");
    };
    assert_eq!(request.call_id.as_deref(), Some("edit-notes"));
    assert_eq!(request.status, Some(ToolStatus::Pending));
    assert!(matches!(
        request.content.as_slice(),
        [ToolContent::Diff(ToolDiff { new_text, .. })] if new_text == "new"
    ));
    assert_eq!(
        request.options.len(),
        1,
        "the decision stays the agent's options"
    );
}

#[test]
fn an_option_id_shared_with_an_unknown_option_kind_is_ambiguous() {
    let line = json!({
        "jsonrpc":"2.0", "id":4, "method":"session/request_permission",
        "params":{"sessionId":"s1", "options":[
            {"optionId":"duplicate", "name":"Allow once", "kind":"allow_once"},
            {"optionId":"duplicate", "name":"Unknown", "kind":"new_kind"},
            {"optionId":"reject", "name":"Reject", "kind":"reject_once"},
        ]},
    });
    let Some(WireFrame::PermissionRequest(request)) =
        parse_wire_frame(line.to_string().as_bytes(), &StreamRedactor::new([])).unwrap()
    else {
        panic!("expected a permission request with the unambiguous reject option");
    };
    assert_eq!(
        request
            .options
            .iter()
            .map(|option| option.option_id.as_str())
            .collect::<Vec<_>>(),
        ["reject"]
    );
}

#[tokio::test]
async fn a_duplicate_permission_invalidates_selection_before_the_client_dequeues_it() {
    let line = json!({
        "jsonrpc":"2.0", "id":4, "method":"session/request_permission",
        "params":{"sessionId":"s1", "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"}]},
    });
    let (tx, mut rx) = mpsc::channel(4);
    let signals = Arc::new(ReaderSignals::default());
    signals.active_prompt_id.store(1, Ordering::SeqCst);
    let lines = format!("{line}\n{line}\n").into_bytes();
    stdout_reader_loop(
        std::io::Cursor::new(lines),
        tx,
        StreamRedactor::new([]),
        signals.clone(),
    )
    .await;
    assert!(signals.prompt_end_queued.load(Ordering::SeqCst));
    assert!(matches!(
        rx.recv().await,
        Some(WireFrame::PermissionRequest(_))
    ));
    assert!(
        matches!(rx.recv().await, Some(WireFrame::ProtocolError(message)) if message.contains("reused"))
    );
}

/// Frames the reader loop sends for `lines`, with `secret` declared.
async fn read_frames(lines: &[Value], secret: &str) -> Vec<WireFrame> {
    let stdout: Vec<u8> = lines
        .iter()
        .flat_map(|line| format!("{line}\n").into_bytes())
        .collect();
    let (tx, mut rx) = mpsc::channel(64);
    stdout_reader_loop(
        std::io::Cursor::new(stdout),
        tx,
        StreamRedactor::new([secret.to_owned()]),
        Arc::new(ReaderSignals::default()),
    )
    .await;
    let mut frames = Vec::new();
    while let Some(frame) = rx.recv().await {
        frames.push(frame);
    }
    frames
}

#[tokio::test]
async fn a_running_commands_output_streams_redacted_before_its_calls_next_update() {
    let secret = "sk-terminal-secret-token";
    let (left, right) = secret.split_at(10);
    let notification = |update: Value| json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s1", "update": update}});
    let chunk = |key: &str, data: &str| {
        notification(
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "cmd",
            "_meta": {key: {"terminal_id": "cmd", "data": data}}}),
        )
    };
    let frames = read_frames(
        &[
            notification(json!({"sessionUpdate": "tool_call", "toolCallId": "cmd", "title": "cargo test",
                "kind": "execute", "status": "in_progress", "content": [{"type": "terminal", "terminalId": "cmd"}]})),
            chunk("terminal_output_delta", &format!("compiling {left}")),
            notification(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "waiting"}})),
            chunk("terminal_output", &format!("{right} done\n")),
            notification(json!({"sessionUpdate": "tool_call_update", "toolCallId": "cmd", "status": "completed",
                "_meta": {"terminal_exit": {"terminal_id": "cmd", "exit_code": 0, "signal": null}}})),
        ],
        secret,
    )
    .await;
    let mut output = String::new();
    let mut order = Vec::new();
    for frame in frames {
        let WireFrame::Update { event, .. } = frame else {
            continue;
        };
        assert!(
            !format!("{event:?}").contains(secret),
            "ACP-REDACTED: {event:?}"
        );
        match event {
            SessionEvent::ToolCall { .. } => order.push("call"),
            SessionEvent::TerminalOutput {
                call_id,
                terminal_id,
                text,
                truncated,
            } => {
                assert_eq!((call_id.as_str(), terminal_id.as_str()), ("cmd", "cmd"));
                assert!(!truncated);
                output.push_str(&text);
                order.push("output");
            }
            SessionEvent::ToolCallUpdate { exit, .. } => {
                assert_eq!(exit.and_then(|exit| exit.exit_code), Some(0));
                order.push("end");
            }
            SessionEvent::AgentMessageChunk { .. } => order.push("text"),
            other => panic!("unexpected {other:?}"),
        }
    }
    assert!(
        output.starts_with("compiling ") && output.ends_with(" done\n"),
        "the output reads as written, its secret replaced: {output:?}"
    );
    assert!(
        !output.contains(secret),
        "ACP-REDACTED: a secret split across chunks"
    );
    assert_eq!(
        order.last(),
        Some(&"end"),
        "ACP-ORDER: the output comes before the update that ends the call: {order:?}"
    );
    assert_eq!(order.first(), Some(&"call"));
}

/// A text resource reaches an agent without embedded context as the same text under its URI,
/// redacted alike; data it cannot read is still refused, and an agent that reads embedded
/// context gets the resource itself.
#[test]
fn a_text_resource_goes_as_text_to_an_agent_without_embedded_context() {
    let redactor = StreamRedactor::new(["sk-mention-secret-value-123".to_owned()]);
    let text = |text: &str| ContentBlock::Resource {
        uri: "artifactize:run/run-7".into(),
        mime_type: Some("text/plain".into()),
        text: Some(text.into()),
        blob: None,
        truncated: false,
    };
    let plain = PromptCapabilities {
        image: false,
        audio: false,
        embedded_context: false,
    };
    let blocks = prompt_attachments(
        &[text("Run run-7: RED, key sk-mention-secret-value-123")],
        plain,
        "Agent",
        &redactor,
    )
    .unwrap();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0]["type"], "text");
    let said = blocks[0]["text"].as_str().unwrap();
    assert!(said.starts_with("<context ref=\"artifactize:run/run-7\">\nRun run-7: RED"));
    assert!(said.ends_with("\n</context>"));
    assert!(!said.contains("sk-mention-secret-value-123"));
    let data = ContentBlock::Resource {
        uri: "report.pdf".into(),
        mime_type: Some("application/pdf".into()),
        text: None,
        blob: Some("cGRm".into()),
        truncated: false,
    };
    assert_eq!(
        prompt_attachments(&[data], plain, "Agent", &redactor),
        Err("Agent does not accept attached files in a message.".into())
    );
    let embedded = PromptCapabilities {
        embedded_context: true,
        ..plain
    };
    let blocks =
        prompt_attachments(&[text("Run run-7: RED")], embedded, "Agent", &redactor).unwrap();
    assert_eq!(
        blocks,
        [json!({"type": "resource", "resource": {
            "uri": "artifactize:run/run-7", "mimeType": "text/plain", "text": "Run run-7: RED"
        }})]
    );
}
