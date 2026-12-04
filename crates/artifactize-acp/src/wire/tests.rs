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
        event:
            SessionEvent::ToolCall {
                output: Some(output),
                output_truncated,
                ..
            },
        ..
    } = parse_wire_frame(tool_line.to_string().as_bytes(), &boundary_redactor)
        .unwrap()
        .unwrap()
    else {
        panic!("expected tool_call update");
    };
    assert!(output_truncated);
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
        event:
            SessionEvent::ToolCall {
                locations,
                diff: Some(diff),
                ..
            },
        ..
    }) = frame.unwrap()
    else {
        panic!("expected tool diff and location");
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
                output: Some(output),
                links,
                ..
            },
        ..
    }) = parse_wire_frame(frame.to_string().as_bytes(), &redactor).unwrap()
    else {
        panic!("expected a tool call update");
    };
    assert_eq!(output, "{\"run\":\"run-a\"}", "links are not text output");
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
