use std::{
    io::{BufRead, Write},
    process::Stdio,
    time::Duration,
};

use artifactize_foundation::platform::process::resolved_command;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf},
    process::Child,
    task::JoinHandle,
    time::timeout,
};

use super::{Config, Updates, prompt, stop, wire};
use crate::{
    native::{self, CliIo, Kind, Link},
    test_os,
};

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
    assert_eq!(
        reply["error"]["message"],
        "Sign in with `claude auth login` and try again."
    );
}

/// What Chat sends with an image, a text file and a link reaches Claude Code as human input.
#[test]
fn a_chat_prompts_attachments_reach_claude_as_human_input() {
    let blocks = prompt::convert(super::super::tests::chat_prompt()).unwrap();
    assert_eq!(
        wire::human_message("one", blocks.content)["message"]["content"],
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
    let message = wire::human_message("one", blocks.content);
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
    assert_eq!(sent[0]["title"], "Artifactize · verify");
    assert_eq!(sent[0]["name"], "mcp__artifactize__verify");
    assert_eq!(sent[0]["kind"], "other");
    assert_eq!(
        sent[1]["content"],
        json!([
            {"type": "content", "content": {"type": "text", "text": format!("{{\"run\":\"run-live\"}}\n[Resource link: run-live] {run}")}},
            {"type": "content", "content": {"type": "resource_link", "uri": run, "name": "run-live", "title": "Run run-live"}},
        ])
    );
}

#[test]
fn tool_search_and_plan_entry_have_distinct_labels_and_kinds() {
    let cwd = test_os::tempdir();
    let sent = bridged(
        vec![json!({"type":"assistant", "message":{"content":[
            {"type":"tool_use", "id":"search", "name":"ToolSearch", "input":{"query":"workspace tools"}},
            {"type":"tool_use", "id":"plan", "name":"EnterPlanMode", "input":{}},
            {"type":"tool_use", "id":"todo", "name":"TodoWrite", "input":{"todos":[{"content":"Write a test", "status":"in_progress"}]}},
        ]}})],
        cwd.path(),
    );
    assert_eq!(sent[0]["title"], "Find tools: workspace tools");
    assert_eq!(sent[0]["name"], "ToolSearch");
    assert_eq!(sent[0]["kind"], "search");
    assert_eq!(sent[1]["title"], "Enter plan mode");
    assert_eq!(sent[1]["kind"], "think");
    assert_eq!(sent[2]["sessionUpdate"], "plan");
    assert_eq!(sent[2]["entries"][0]["content"], "Write a test");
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

#[tokio::test]
async fn exit_plan_mode_asks_the_acp_client_and_returns_its_decision_to_claude() {
    let plan = "# Proposed changes\n\n- Edit guide.txt.\n";
    let content = json!([{"type":"content", "content":{"type":"text", "text":plan}}]);
    let input = json!({"plan":plan});
    let request = json!({"type":"control_request", "request_id":"plan-request", "request":{
        "subtype":"can_use_tool", "tool_name":"ExitPlanMode", "tool_use_id":"leave-plan", "input":input,
        "permission_suggestions":[{"type":"setMode", "mode":"acceptEdits"}],
    }});
    for (choice, settled, response) in [
        (
            "allow_once",
            "completed",
            json!({
                "behavior":"allow", "toolUseID":"leave-plan", "updatedInput":input, "decisionClassification":"user_temporary"
            }),
        ),
        (
            "reject_once",
            "failed",
            json!({
                "behavior":"deny", "toolUseID":"leave-plan", "message":"Permission denied by the ACP client.", "decisionClassification":"user_reject"
            }),
        ),
    ] {
        let reply = json!({"type":"control_response", "response":{
            "subtype":"success", "request_id":"plan-request", "response":response,
        }});
        let mut client = FakeCli::open(
            json!([]),
            &[(
                &["Propose a plan"],
                &[
                    request.clone(),
                    json!({"expect_reply":reply}),
                    json!({"type":"assistant", "message":{"content":[
                        {"type":"tool_use", "id":"leave-plan", "name":"ExitPlanMode", "input":input},
                    ]}}),
                    json!({"type":"user", "message":{"content":[
                        {"type":"tool_result", "tool_use_id":"leave-plan", "content":"Plan decision", "is_error":settled == "failed"},
                    ]}}),
                    json!({"type":"result", "subtype":"success"}),
                ],
            )],
            json!([]),
        ).await;
        client
            .send(
                "session/prompt",
                json!({"sessionId":client.session, "prompt":[
                    {"type":"text", "text":"Propose a plan"},
                ]}),
            )
            .await;
        let started_frame = client.recv().await;
        let started = client.update(started_frame);
        assert_eq!(started["sessionUpdate"], "tool_call");
        assert_eq!(started["toolCallId"], "leave-plan");
        assert_eq!(started["kind"], "switch_mode");
        assert_eq!(started["status"], "pending");
        let permission = client.recv().await;
        assert_eq!(permission["method"], "session/request_permission");
        assert_eq!(permission["params"]["sessionId"], client.session);
        let call = &permission["params"]["toolCall"];
        assert_eq!(call["toolCallId"], "leave-plan");
        assert_eq!(call["title"], "Leave plan mode");
        assert_eq!(call["kind"], "switch_mode");
        assert_eq!(call["status"], "pending");
        assert_eq!(call["content"], content);
        assert_eq!(call["rawInput"], json!({}));
        assert_eq!(
            permission["params"]["options"],
            json!([
                {"optionId":"allow_once", "name":"Approve plan", "kind":"allow_once"},
                {"optionId":"reject_once", "name":"Reject plan", "kind":"reject_once"},
            ])
        );
        client
            .write(json!({"jsonrpc":"2.0", "id":permission["id"], "result":{
                "outcome":{"outcome":"selected", "optionId":choice},
            }}))
            .await;
        let progress = client.recv().await;
        assert_eq!(client.update(progress)["status"], "in_progress");
        let completion = client.recv().await;
        assert_eq!(client.update(completion)["status"], settled);
        assert_eq!(
            client.recv().await["result"],
            json!({"stopReason":"end_turn"})
        );
        client.close().await;
    }
}

#[tokio::test]
async fn advertises_commands_after_open_and_passes_mcp_prompt_to_cli() {
    let commands = json!([
        {"name":"clear"}, {"name":"cost"}, {"name":"keybindings-help"},
        {"name":"login"}, {"name":"logout"}, {"name":"output-style:new"},
        {"name":"release-notes"}, {"name":"todos"}, {"name":"two words"},
        {"name":"/compact", "description":"Trim context", "argumentHint":"[instructions]", "builtin":true},
        {"name":"compact", "description":"Duplicate"},
        {"name":"display", "argumentHint":""},
        {"name":"sample:describe (MCP)", "argumentHint":["<topic>", "[format]"]}
    ]);
    let compact =
        json!({"name":"compact", "description":"Trim context", "input":{"hint":"[instructions]"}});
    let mcp = json!({"name":"mcp:sample:describe", "description":"", "input":{"hint":"<topic> [format]"}});
    let mut client = FakeCli::open(
        commands,
        &[(
            &["/sample:describe (MCP) topic\nwith details", "/mcp:sample:unchanged"],
            &[
                json!({"type":"system", "subtype":"init", "slash_commands":["compact", "display", "sample:describe (MCP)"], "terminal_slash_commands":["display", "login"]}),
                json!({"type":"result", "subtype":"success", "result":"Description from the command", "total_cost_usd":0.0}),
            ],
        )],
        json!([compact, {"name":"display", "description":"", "input":null}, mcp]),
    )
    .await;

    assert_eq!(
        client
            .prompt(&[
                "/mcp:sample:describe topic\nwith details",
                "/mcp:sample:unchanged"
            ])
            .await,
        [
            json!({"sessionUpdate":"available_commands_update", "availableCommands":[compact, mcp]}),
            answer("Description from the command"),
        ]
    );
    client.close().await;
}

#[tokio::test]
async fn reports_context_usage_and_finishes_compaction_without_an_echo() {
    let mut client = FakeCli::open(
        json!([]),
        &[
            (
                &["/review"],
                &[
                    json!({"type":"system", "subtype":"init", "model":"claude-fixture"}),
                    json!({"type":"assistant", "message":{"model":"claude-fixture", "usage":{"input_tokens":900}}}),
                    json!({"type":"assistant", "message":{"model":"claude-fixture", "usage":{
                        "input_tokens":3, "output_tokens":5, "cache_read_input_tokens":11, "cache_creation_input_tokens":7
                    }, "content":[{"type":"text", "text":"Review complete."}]}}),
                    json!({"type":"assistant", "parent_tool_use_id":"subagent", "message":{"model":"claude-helper", "usage":{"input_tokens":8000}}}),
                    json!({"type":"assistant", "message":{"model":"<synthetic>", "usage":{"input_tokens":0}}}),
                    json!({"type":"result", "subtype":"success", "result":"Review complete.", "total_cost_usd":0.125,
                        "modelUsage":{"claude-helper":{"contextWindow":200000}, "claude-fixture[1m]":{"contextWindow":1000000}}}),
                ],
            ),
            (
                &["/compact"],
                &[
                    json!({"type":"system", "subtype":"compact_boundary", "compact_metadata":{"trigger":"manual", "pre_tokens":26, "post_tokens":9}}),
                    json!({"type":"result", "subtype":"success", "modelUsage":{"claude-fixture":{"contextWindow":-1}}}),
                ],
            ),
            (
                &["/compact keep the review"],
                &[
                    json!({"type":"system", "subtype":"compact_boundary", "compact_metadata":{"trigger":"manual", "pre_tokens":9}}),
                    json!({"type":"result", "subtype":"success", "result":"Custom compaction summary.",
                        "modelUsage":{"claude-helper":{"contextWindow":200000}}}),
                ],
            ),
        ],
        json!([]),
    )
    .await;

    assert_eq!(
        client.prompt(&["/review"]).await,
        [
            answer("Review complete."),
            json!({"sessionUpdate":"usage_update", "used":26, "size":1000000,
                "cost":{"amount":0.125, "currency":"USD"}}),
        ]
    );
    let retained = json!({"sessionUpdate":"usage_update", "used":9, "size":1000000});
    assert_eq!(
        client.prompt(&["/compact"]).await,
        [
            retained.clone(),
            answer("Context compacted."),
            retained.clone()
        ]
    );
    assert_eq!(
        client.prompt(&["/compact keep the review"]).await,
        [answer("Custom compaction summary."), retained]
    );
    client.close().await;
}

fn answer(text: &str) -> Value {
    json!({"sessionUpdate":"agent_message_chunk", "content":{"type":"text", "text":text}})
}

const CLI_SCRIPT: &str = "ARTIFACTIZE_TEST_CLAUDE_STREAM";
const CLI_READY: &str = "fake Claude ready";
/// Bound waits for fixture frames so a wire regression fails rather than hanging the suite.
const FIXTURE_TIMEOUT: Duration = Duration::from_secs(30);

struct FakeCli {
    child: Child,
    bridge: JoinHandle<()>,
    _cwd: tempfile::TempDir,
    rx: BufReader<ReadHalf<DuplexStream>>,
    tx: WriteHalf<DuplexStream>,
    session: Value,
}

impl FakeCli {
    async fn open(commands: Value, exchanges: &[(&[&str], &[Value])], expected: Value) -> Self {
        let cwd = test_os::tempdir();
        let mut command = resolved_command(
            &test_os::current_executable(),
            [
                "--exact",
                "native::claude::tests::fake_cli_process",
                "--ignored",
                "--nocapture",
            ],
        )
        .unwrap();
        command
            .current_dir(cwd.path())
            .env(
                CLI_SCRIPT,
                json!({"commands":commands, "exchanges":exchanges}).to_string(),
            )
            .kill_on_drop(true)
            .hide_console_window()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        // Discard the test harness banner. The fixture won't write again until
        // the bridge sends its first request, so there's no buffered CLI data.
        timeout(FIXTURE_TIMEOUT, async {
            while lines.next_line().await.unwrap().unwrap() != CLI_READY {}
        })
        .await
        .unwrap();
        let mut io = Some(CliIo {
            stdout: lines.into_inner().into_inner(),
            stdin: crate::process::AdmittedStdin::fixture(child.stdin.take().unwrap()),
        });
        let params = json!({"cwd":cwd.path(), "mcpServers":[]});
        let (rx, tx, bridge) = native::start(
            Kind::Claude,
            cwd.path().to_owned(),
            move |_| std::future::ready(Ok(Link::Stdio(io.take().unwrap()))),
            None,
        );
        let mut client = Self {
            child,
            bridge,
            _cwd: cwd,
            rx: BufReader::new(rx),
            tx,
            session: Value::Null,
        };
        client.send("session/new", params).await;
        let opened = client.recv().await;
        assert_eq!(opened["id"], 1, "reply before advertisement: {opened}");
        assert!(opened["result"]["sessionId"].is_string(), "{opened}");
        client.session = opened["result"]["sessionId"].clone();
        let commands = client.recv().await;
        assert_eq!(
            client.update(commands),
            json!({"sessionUpdate":"available_commands_update", "availableCommands":expected})
        );
        client
    }

    async fn prompt(&mut self, texts: &[&str]) -> Vec<Value> {
        let prompt: Vec<_> = texts
            .iter()
            .map(|text| json!({"type":"text", "text":text}))
            .collect();
        self.send(
            "session/prompt",
            json!({"sessionId":self.session, "prompt":prompt}),
        )
        .await;
        let mut updates = Vec::new();
        loop {
            let frame = self.recv().await;
            if frame["id"] == 1 {
                assert_eq!(frame["result"], json!({"stopReason":"end_turn"}), "{frame}");
                return updates;
            }
            updates.push(self.update(frame));
        }
    }

    fn update(&self, frame: Value) -> Value {
        assert_eq!(frame["method"], "session/update", "{frame}");
        assert_eq!(frame["params"]["sessionId"], self.session);
        frame["params"]["update"].clone()
    }

    async fn send(&mut self, method: &str, params: Value) {
        self.write(json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params}))
            .await;
    }

    async fn write(&mut self, frame: Value) {
        self.tx
            .write_all(format!("{frame}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn recv(&mut self) -> Value {
        let mut line = String::new();
        timeout(FIXTURE_TIMEOUT, self.rx.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        serde_json::from_str(&line).unwrap()
    }

    async fn close(self) {
        let Self {
            mut child,
            bridge,
            rx,
            tx,
            ..
        } = self;
        drop((rx, tx));
        timeout(FIXTURE_TIMEOUT, bridge).await.unwrap().unwrap();
        assert!(
            timeout(FIXTURE_TIMEOUT, child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    }
}

#[test]
#[ignore = "run in a subprocess with fixture input"]
fn fake_cli_process() {
    let Ok(script) = std::env::var(CLI_SCRIPT) else {
        return;
    };
    let script: Value = serde_json::from_str(&script).unwrap();
    let mut input = std::io::stdin().lock().lines();
    let mut output = std::io::stdout().lock();
    writeln!(output, "\n{CLI_READY}").unwrap();
    output.flush().unwrap();
    let mut next = || -> Value { serde_json::from_str(&input.next().unwrap().unwrap()).unwrap() };
    let mut emit = |frame: &Value| {
        writeln!(output, "{frame}").unwrap();
        output.flush().unwrap();
    };
    for (method, response) in [
        ("initialize", json!({"commands":script["commands"]})),
        ("get_settings", json!({})),
    ] {
        let request = next();
        assert_eq!(request["type"], "control_request");
        assert_eq!(request["request"]["subtype"], method);
        emit(&json!({"type":"control_response", "response":{
            "request_id":request["request_id"], "subtype":"success", "response":response
        }}));
    }
    for exchange in script["exchanges"].as_array().unwrap() {
        let request = next();
        assert_eq!(request["type"], "user");
        assert_eq!(request["message"]["role"], "user");
        let expected: Vec<_> = exchange[0]
            .as_array()
            .unwrap()
            .iter()
            .map(|text| json!({"type":"text", "text":text}))
            .collect();
        assert_eq!(request["message"]["content"], json!(expected));
        for frame in exchange[1].as_array().unwrap() {
            if let Some(reply) = frame.get("expect_reply") {
                assert_eq!(&next(), reply);
            } else {
                emit(frame);
            }
        }
    }
    assert!(input.next().is_none(), "unexpected extra CLI request");
    // The bridge has closed its read end, so do not print a test harness summary.
    std::process::exit(0);
}
