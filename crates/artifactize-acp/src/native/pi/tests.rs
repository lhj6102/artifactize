use std::{io::Write, path::Path};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, duplex, split};

use super::*;

#[tokio::test]
async fn rpc_correlates_replies_and_declines_dialogs_outside_a_turn() {
    let (client, pi) = duplex(4096);
    let (stdout, stdin) = split(client);
    let mut rpc = Rpc::new(stdin, stdout);
    let native = async move {
        let (commands, mut events) = split(pi);
        let mut commands = BufReader::new(commands).lines();
        let request: Value =
            serde_json::from_str(&commands.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(request["type"], "get_state");
        let id = &request["id"];
        events.write_all(b"Pi startup notice\r\n").await.unwrap();
        send_line(
            &mut events,
            json!({"type":"response", "id":"elsewhere", "command":"get_state", "success":false}),
        )
        .await;
        send_line(&mut events, json!({"type":"extension_ui_request", "id":"ui", "method":"confirm", "title":"Enable tool?"})).await;
        let response: Value =
            serde_json::from_str(&commands.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(
            response,
            json!({"type":"extension_ui_response","id":"ui","cancelled":true})
        );
        send_line(&mut events, json!({"type":"response", "id":id, "command":"get_state", "success":true,"data":{"sessionId":"session","thinkingLevel":"off"}})).await;
    };
    let adapter = async {
        let state: State = rpc.request(Command::GetState, json!({})).await.unwrap();
        assert_eq!(state.session_id, "session");
        assert!(rpc.read().await.is_err());
    };
    tokio::join!(native, adapter);
}

#[tokio::test]
async fn interrupting_a_read_to_issue_abort_preserves_the_partial_pi_frame() {
    let (client, mut pi) = duplex(1024);
    let (stdout, stdin) = split(client);
    let mut rpc = Rpc::new(stdin, stdout);
    pi.write_all(br#"{"type":"agent_"#).await.unwrap();
    tokio::select! {
        biased;
        _ = rpc.read() => panic!("Pi has not sent a complete frame"),
        () = std::future::ready(()) => {}
    }
    pi.write_all(b"settled\",\"aborted\":true}\n")
        .await
        .unwrap();
    assert!(matches!(
        rpc.read().await.unwrap(),
        Frame::Event(Event::AgentSettled { aborted: true })
    ));
}

async fn send_line(to: &mut (impl tokio::io::AsyncWrite + Unpin), message: Value) {
    to.write_all(format!("{message}\n").as_bytes())
        .await
        .unwrap();
}

#[tokio::test]
async fn advertises_native_provider_models_and_current_model_thinking_levels() {
    let (client, pi) = duplex(4096);
    let (stdout, stdin) = split(client);
    let mut rpc = Rpc::new(stdin, stdout);
    let native = async move {
        let (commands, mut events) = split(pi);
        let mut commands = BufReader::new(commands).lines();
        let models = json!({
            "models":[
                {"provider":"router", "id":"org/model", "name":"Routed model"},
                {"provider":"elsewhere", "id":"org/model"},
            ]
        });
        for (command, data) in [
            ("get_available_models", models),
            (
                "get_available_thinking_levels",
                json!({"levels":["off", "medium", "high"]}),
            ),
        ] {
            let request: Value =
                serde_json::from_str(&commands.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(request["type"], command);
            send_line(&mut events, json!({"type":"response", "id":request["id"], "command":command, "success":true, "data":data})).await;
        }
    };
    let adapter = async {
        let state = serde_json::from_value(json!({"sessionId":"session","thinkingLevel":"medium","model":{"provider":"router", "id":"org/model"}})).unwrap();
        let settings = Settings::read(&mut rpc, state).await.unwrap();
        let options = settings.as_config();
        assert_eq!(options[0]["currentValue"], "router/org/model");
        assert_eq!(options[0]["options"][0]["name"], "router/Routed model");
        assert_eq!(options[1]["currentValue"], "medium");
        assert_eq!(options[1]["options"][2]["value"], "high");
        assert_eq!(settings.model("router/org/model").unwrap().id, "org/model");
        assert!(settings.model("org/model").is_none());
        assert!(!settings.supports_level("low"));
    };
    tokio::join!(native, adapter);
}

#[test]
fn maps_text_thinking_and_tool_lifecycle_in_wire_order() {
    let cwd = std::env::current_dir().unwrap();
    let mut conversation = Conversation::default();
    let frames = [
        json!({"type":"message_update", "assistantMessageEvent":{"type":"thinking_delta", "delta":"considering"}}),
        json!({"type":"message_update", "assistantMessageEvent":{"type":"toolcall_start", "contentIndex":0, "partial":{"content":[{"type":"toolCall", "id":"tool-1", "name":"bash", "arguments":{"command":"printf hello"}}]}}}),
        json!({"type":"tool_execution_start", "toolCallId":"tool-1", "toolName":"bash", "args":{"command":"printf hello"}}),
        json!({"type":"message_update", "assistantMessageEvent":{"type":"toolcall_end", "toolCall":{"id":"tool-1", "name":"bash", "arguments":{"command":"printf hello"}}}}),
        json!({"type":"tool_execution_update", "toolCallId":"tool-1", "toolName":"bash", "partialResult":{"content":[{"type":"text", "text":"hell"}]}}),
        json!({"type":"tool_execution_end", "toolCallId":"tool-1", "toolName":"bash", "isError":true, "result":{"content":[], "details":{"stderr":"bad command", "exitCode":1}}}),
        json!({"type":"message_update", "assistantMessageEvent":{"type":"text_delta", "delta":"done"}}),
    ];
    let updates: Vec<_> = frames
        .into_iter()
        .filter_map(|frame| conversation.event(serde_json::from_value(frame).unwrap(), &cwd))
        .collect();
    assert_eq!(
        updates
            .iter()
            .map(|event| event["sessionUpdate"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "agent_thought_chunk",
            "tool_call",
            "tool_call_update",
            "tool_call_update",
            "tool_call_update",
            "agent_message_chunk"
        ]
    );
    assert_eq!(updates[0]["content"]["text"], "considering");
    assert_eq!(updates[1]["kind"], "execute");
    assert_eq!(updates[1]["title"], "Run command: printf hello");
    assert_eq!(updates[1]["status"], "pending");
    assert_eq!(updates[2]["status"], "in_progress");
    assert_eq!(updates[3]["content"][0]["content"]["text"], "hell");
    assert_eq!(updates[4]["status"], "failed");
    assert_eq!(
        updates[4]["content"][0]["content"]["text"],
        "stderr:\nbad command"
    );
    assert_eq!(
        updates[4]["_meta"],
        json!({"terminal_exit": {"terminal_id": "tool-1", "exit_code": 1, "signal": null}}),
        "the exit code is the command's, not text"
    );
    assert_eq!(updates[5]["content"]["text"], "done");
}

#[test]
fn pi_names_qualified_tools_even_when_only_their_result_arrives() {
    let cwd = crate::test_os::tempdir();
    let mut conversation = Conversation::default();
    for (frame, title, kind, status) in [
        (
            json!({"type":"tool_execution_start", "toolCallId":"search", "toolName":"tool_search", "args":{}}),
            "Find tools",
            "search",
            "in_progress",
        ),
        (
            json!({"type":"tool_execution_start", "toolCallId":"verify", "toolName":"mcp__artifactize__verify", "args":{}}),
            "Artifactize · verify",
            "other",
            "in_progress",
        ),
        (
            json!({"type":"tool_execution_end", "toolCallId":"read-doc", "toolName":"mcp__team_docs__read", "isError":false, "result":{"content":[]}}),
            "Team Docs · read",
            "other",
            "completed",
        ),
    ] {
        let start = conversation
            .event(serde_json::from_value(frame).unwrap(), cwd.path())
            .unwrap();
        assert_eq!(start["sessionUpdate"], "tool_call");
        assert_eq!(start["title"], title);
        assert_eq!(start["kind"], kind);
        assert_eq!(start["status"], status);
    }
}

#[test]
fn session_discovery_checks_the_native_header_and_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let foreign = tempfile::tempdir().unwrap();
    let path = dir.path().join("record_foo.jsonl");
    let roots = [dir.path().to_owned()];
    write_header(&path, "foo", foreign.path());
    assert!(store::resume_from(&roots, workspace.path(), "foo").is_err());
    write_header(&path, "bar", workspace.path());
    assert!(store::resume_from(&roots, workspace.path(), "foo").is_err());
    write_header(&path, "foo", workspace.path());
    assert_eq!(
        store::resume_from(&roots, workspace.path(), "foo").unwrap(),
        path
    );
}

fn write_header(path: &Path, id: &str, cwd: &Path) {
    let mut file = std::fs::File::create(path).unwrap();
    writeln!(
        file,
        "{}",
        json!({"type":"session", "id":id, "cwd":crate::platform::path_text(cwd)})
    )
    .unwrap();
}

#[test]
fn extension_decisions_require_an_exact_selected_option() {
    let confirmation: PermissionRequest = serde_json::from_value(json!({
        "id":"confirm", "method":"confirm", "title":"Run formatter?", "message":"Changes files"
    }))
    .unwrap();
    let (call, options) = confirmation.card().unwrap();
    assert_eq!(call["rawInput"]["description"], "Changes files");
    assert_eq!(options[1]["kind"], "reject_once");
    assert_eq!(
        confirmation.response(Some("yes")).unwrap()["confirmed"],
        true
    );
    assert_eq!(
        confirmation.response(Some("no")).unwrap()["confirmed"],
        false
    );
    assert_eq!(
        confirmation.response(Some("bogus")).unwrap()["cancelled"],
        true
    );
    assert_eq!(confirmation.cancel().unwrap()["cancelled"], true);

    let selection: PermissionRequest = serde_json::from_value(json!({
        "id":"select", "method":"select", "title":"Choose target", "options":["one", "two"]
    }))
    .unwrap();
    assert_eq!(
        selection.response(Some("choice-1")).unwrap()["value"],
        "two"
    );
    assert_eq!(
        selection.response(Some("choice-01")).unwrap()["cancelled"],
        true
    );
}

#[test]
fn prompt_waits_for_settled_and_cancel_waits_for_native_abort() {
    let mut exchange = Exchange {
        ack: Some(Ok(None)),
        stop: Some(Ok("max_tokens")),
        ..Exchange::default()
    };
    assert!(exchange.result().is_none());
    exchange.settled = Some(false);
    assert_eq!(exchange.result(), Some(Ok("max_tokens")));
    exchange.abort = Some(Abort {
        id: "abort".into(),
        after_ack: false,
        finished: true,
    });
    assert!(exchange.result().is_none());
    exchange.abort.as_mut().unwrap().after_ack = true;
    exchange.settled = None;
    assert!(exchange.result().is_none());
    exchange.settled = Some(true);
    assert_eq!(exchange.result(), Some(Ok("cancelled")));
}

#[test]
fn an_edits_diff_reaches_acp_as_diffs_of_its_file() {
    let cwd = std::env::current_dir().unwrap();
    let path = crate::platform::path_text(&cwd.join("notes.md"));
    let edit = |details: Value| {
        let mut conversation = Conversation::default();
        let frames = [
            json!({"type":"tool_execution_start", "toolCallId":"edit", "toolName":"edit", "args":{"path":"notes.md"}}),
            json!({"type":"tool_execution_end", "toolCallId":"edit", "toolName":"edit", "isError":false,
                "result":{"content":[{"type":"text", "text":"Successfully replaced 2 block(s) in notes.md."}], "details":details}}),
        ];
        frames
            .into_iter()
            .filter_map(|frame| conversation.event(serde_json::from_value(frame).unwrap(), &cwd))
            .last()
            .unwrap()["content"]
            .clone()
    };
    let expected = json!([
        {"type":"diff", "path":path, "oldText":"one\nold\n", "newText":"one\nnew\n"},
        {"type":"diff", "path":path, "oldText":"old2\n", "newText":"new2\n"},
        {"type":"content", "content":{"type":"text", "text":"Successfully replaced 2 block(s) in notes.md."}},
    ]);
    // Newer pi versions keep the unified patch beside the display diff.
    assert_eq!(
        edit(
            json!({"diff":"ignored", "patch":"--- notes.md\n+++ notes.md\n@@ -1,2 +1,2 @@\n one\n-old\n+new\n@@ -40 +40 @@\n-old2\n+new2\n"})
        ),
        expected
    );
    assert_eq!(
        edit(
            json!({"diff":"  1 one\n- 2 old\n+ 2 new\n    ...\n-40 old2\n+40 new2", "firstChangedLine":2})
        ),
        expected,
        "the display diff of older versions"
    );
    assert_eq!(
        edit(json!({"diff":"not a diff"}))[0]["content"]["text"],
        "not a diff",
        "anything else stays text"
    );
}

const FAKE_PI_SCENARIO: &str = "ARTIFACTIZE_PI_RPC_TEST_SCENARIO";
const SESSION_ID: &str = "fixture/id?";
const SESSION_FILE: &str = "native-session.jsonl";

#[tokio::test]
async fn advertises_and_handles_bridge_commands_over_acp() {
    let mut acp = FakePi::open("commands").await;
    assert_eq!(
        acp.update().await,
        json!({"sessionUpdate":"available_commands_update", "availableCommands":[
            {"name":"fix-tests", "description":"Fix failing tests"},
            {"name":"skill:review", "description":"(skill:project)"},
            {"name":"compact", "description":"Manually compact the session context", "input":{"hint":"optional custom instructions"}},
            {"name":"autocompact", "description":"Toggle automatic context compaction", "input":{"hint":"on|off|toggle"}},
            {"name":"export", "description":"Export session to an HTML file in the session cwd"},
            {"name":"session", "description":"Show session stats (messages, tokens, cost, session file)"},
            {"name":"name", "description":"Set session display name", "input":{"hint":"<name>"}}
        ]})
    );
    assert_eq!(acp.update().await, usage(40));
    assert_eq!(acp.update().await, title("Original title"));

    // The first text block, not the resource or the concatenated text, is the command.
    let updates = acp
        .prompt(json!([
            {"type":"resource_link", "uri":"file:///context"},
            {"type":"text", "text":"  /name 'My  session'  "},
            {"type":"text", "text":"not part of the name"}
        ]))
        .await;
    assert_eq!(
        updates,
        [
            title("My  session"),
            answer("Session name set: My  session")
        ]
    );
    assert_eq!(acp.text("/name").await, [answer("Usage: /name <name>")]);
    assert_eq!(
        acp.text("/session").await,
        [answer(
            "Session: fixture/id?\nSession file: native-session.jsonl\nMessages: 3\nCost: 0.25\nTokens: in 4, out 3, cache read 2, cache write 1, total 10"
        )]
    );
    send_line(&mut acp.requests, json!({"jsonrpc":"2.0", "id":3, "method":"session/prompt", "params":{"sessionId":SESSION_ID, "prompt":[
        {"type":"text", "text":"/compact"},
        {"type":"resource_link", "uri":"https://example.com/spec", "name":"Spec"},
    ]}})).await;
    let refused = acp.frame().await;
    assert_eq!(refused["id"], 3);
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("command cannot take attachments")
    );
    assert_eq!(
        acp.text("/compact").await,
        [answer("/compact failed: Nothing to compact")]
    );
    assert_eq!(
        acp.text("/compact 'keep  tests' only").await,
        [
            answer(
                "Compaction completed. (custom instructions applied)\nTokens before: 40\n\nKept the tests."
            ),
            usage(9)
        ]
    );
    assert_eq!(
        acp.text("/autocompact OFF").await,
        [answer("Auto-compaction disabled.")]
    );
    assert_eq!(
        acp.text("/autocompact off").await,
        [answer("Auto-compaction disabled.")]
    );
    assert_eq!(
        acp.text("/autocompact").await,
        [answer("Auto-compaction enabled.")]
    );

    assert_eq!(
        acp.text("/export").await,
        [answer(
            "Nothing to export yet (no session messages). Send a prompt first."
        )]
    );
    let session_file = acp.cwd.path().join(SESSION_FILE);
    std::fs::write(&session_file, " \n").unwrap();
    assert_eq!(
        acp.text("/export").await,
        [answer(
            "Nothing to export yet (no session messages). Send a prompt first."
        )]
    );
    write_header(&session_file, SESSION_ID, acp.cwd.path());
    let output = acp.cwd.path().join("pi-session-fixture_id_.html");
    assert_eq!(
        acp.text("/export").await,
        [answer(format!(
            "Session exported: {}",
            crate::platform::path_text(&output)
        ))]
    );
    assert!(output.is_file());
    acp.close().await;
}

#[tokio::test]
async fn passes_native_prompts_through_and_reports_settled_usage_and_live_title() {
    let mut acp = FakePi::open("commands").await;
    let _ = acp.update().await;
    assert_eq!(acp.update().await, usage(40));
    assert_eq!(acp.update().await, title("Original title"));
    for (prompt, tokens) in [
        (" \t/foo  'keep spaces' \n", 41),
        ("/fix-tests  'keep spaces'", 42),
        ("/skill:review", 43),
        ("/Name Case sensitive", 44),
    ] {
        assert_eq!(
            acp.text(prompt).await,
            [title("Renamed by Pi"), answer(prompt), usage(tokens)]
        );
    }
    assert_eq!(
        acp.prompt(json!([
            {"type":"text", "text":"/name with image"},
            {"type":"image", "mimeType":"image/png", "data":"aW1hZ2U="}
        ]))
        .await,
        [
            title("Renamed by Pi"),
            answer("/name with image"),
            usage(45)
        ]
    );
    acp.close().await;
}

#[tokio::test]
async fn failed_discovery_and_unknown_usage_do_not_prevent_turns() {
    let mut acp = FakePi::open("unknown").await;
    let update = acp.update().await;
    assert_eq!(update["sessionUpdate"], "available_commands_update");
    assert_eq!(
        update["availableCommands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["compact", "autocompact", "export", "session", "name"]
    );
    // No title is sent for a missing name, and unknown usage does not produce an update.
    assert_eq!(acp.text("/name").await, [answer("Usage: /name <name>")]);
    assert_eq!(
        acp.text("ordinary prompt").await,
        [title("Renamed by Pi"), answer("ordinary prompt")]
    );
    acp.close().await;
}

fn title(title: &str) -> Value {
    json!({"sessionUpdate":"session_info_update", "title":title})
}

fn usage(tokens: u64) -> Value {
    json!({"sessionUpdate":"usage_update", "used":tokens, "size":1000})
}

fn answer(text: impl AsRef<str>) -> Value {
    json!({"sessionUpdate":"agent_message_chunk", "content":{"type":"text", "text":text.as_ref()}})
}

struct FakePi {
    client: super::super::Input,
    requests: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    bridge: tokio::task::JoinHandle<()>,
    child: tokio::process::Child,
    cwd: tempfile::TempDir,
}

impl FakePi {
    async fn open(scenario: &str) -> Self {
        use super::super::{CliIo, Input, Kind, Link, start};
        use std::process::Stdio;

        let cwd = crate::test_os::tempdir();
        let mut child = tokio::process::Command::new(crate::test_os::current_executable())
            .args([
                "--ignored",
                "--exact",
                "native::pi::tests::pi_rpc_fixture",
                "--nocapture",
                "--format",
                "terse",
            ])
            .env(FAKE_PI_SCENARIO, scenario)
            .current_dir(cwd.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut io = Some(CliIo {
            stdin: crate::process::AdmittedStdin::fixture(child.stdin.take().unwrap()),
            stdout: child.stdout.take().unwrap(),
        });
        let (reader, requests, bridge) = start(
            Kind::Pi,
            cwd.path().to_owned(),
            move |_| std::future::ready(Ok(Link::Stdio(io.take().unwrap()))),
            None,
        );
        let mut acp = Self {
            client: Input {
                reader: BufReader::new(reader),
                partial: Vec::new(),
            },
            requests,
            bridge,
            child,
            cwd,
        };
        send_line(&mut acp.requests, json!({"jsonrpc":"2.0", "id":1, "method":"session/new", "params":{"cwd":acp.cwd.path(), "mcpServers":[]}})).await;
        let frame = acp.frame().await;
        assert_eq!(frame["id"], 1, "open reply precedes session updates");
        assert_eq!(frame["result"]["sessionId"], SESSION_ID, "{frame}");
        acp
    }

    async fn frame(&mut self) -> Value {
        // Bound a broken fixture, without using the clock to assert product behavior.
        tokio::time::timeout(std::time::Duration::from_secs(10), self.client.next())
            .await
            .expect("ACP frame timed out")
            .expect("ACP pipe closed")
    }

    async fn update(&mut self) -> Value {
        update_from(self.frame().await)
    }

    async fn text(&mut self, text: &str) -> Vec<Value> {
        self.prompt(json!([{"type":"text", "text":text}])).await
    }

    async fn prompt(&mut self, blocks: Value) -> Vec<Value> {
        send_line(&mut self.requests, json!({"jsonrpc":"2.0", "id":2, "method":"session/prompt", "params":{"sessionId":SESSION_ID, "prompt":blocks}})).await;
        let mut updates = Vec::new();
        loop {
            let frame = self.frame().await;
            if frame["id"] == 2 {
                assert_eq!(frame["result"], json!({"stopReason":"end_turn"}), "{frame}");
                return updates;
            }
            updates.push(update_from(frame));
        }
    }

    async fn close(mut self) {
        self.requests.shutdown().await.unwrap();
        self.bridge.await.unwrap();
        assert!(self.child.wait().await.unwrap().success());
    }
}

fn update_from(mut frame: Value) -> Value {
    assert_eq!(frame["method"], "session/update", "{frame}");
    assert_eq!(frame["params"]["sessionId"], SESSION_ID);
    frame["params"]["update"].take()
}

/// The fixture executable is this test binary, not an installed Pi or platform shell script.
#[test]
#[ignore = "spawned by bridge tests with native RPC pipes"]
fn pi_rpc_fixture() {
    use std::io::{BufRead, stdout};

    let scenario = std::env::var(FAKE_PI_SCENARIO).unwrap();
    let send = |frame: Value| {
        let mut out = stdout().lock();
        writeln!(out, "{frame}").unwrap();
        out.flush().unwrap();
    };
    let model = json!({"provider":"fixture", "id":"model"});
    let discover = scenario == "commands";
    let mut title = discover.then(|| "Original title".to_owned());
    let mut auto = true;
    let mut tokens = 40;
    for line in std::io::stdin().lock().lines() {
        let req: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let command = req["type"].as_str().unwrap();
        let mut reply =
            json!({"type":"response", "id":req["id"], "command":command, "success":true});
        let data = match command {
            "get_state" => {
                let message_count = if std::fs::read_to_string(SESSION_FILE)
                    .is_ok_and(|text| !text.trim().is_empty())
                {
                    3
                } else {
                    0
                };
                json!({"model":model, "thinkingLevel":"off", "sessionId":SESSION_ID, "sessionName":title, "sessionFile":SESSION_FILE, "messageCount":message_count, "autoCompactionEnabled":auto})
            }
            "get_available_models" => json!({"models":[model]}),
            "get_available_thinking_levels" => json!({"levels":["off"]}),
            "get_commands" if discover => json!({"commands":[
                {"name":" fix-tests ", "description":" Fix failing tests ", "source":"prompt"},
                {"name":"skill:review", "description":"  ", "source":"skill", "location":"project"},
                {"name":"invisible-extension", "description":"Not advertised", "source":"extension"}
            ]}),
            "get_commands" => {
                reply["success"] = json!(false);
                reply["error"] = json!("Unsupported RPC");
                Value::Null
            }
            "get_session_stats" => json!({"sessionId":SESSION_ID, "sessionFile":SESSION_FILE,
                "totalMessages":3, "cost":0.25, "tokens":{"input":4, "output":3, "cacheRead":2, "cacheWrite":1, "total":10},
                "contextUsage":{"tokens":discover.then_some(tokens), "contextWindow":1000}}),
            "set_session_name" => {
                assert_eq!(req["name"], "My  session");
                title = Some(req["name"].as_str().unwrap().into());
                send(json!({"type":"session_info_changed", "name":title}));
                Value::Null
            }
            "compact" if req.get("customInstructions").is_none() => {
                reply["success"] = json!(false);
                reply["error"] = json!("Nothing to compact");
                Value::Null
            }
            "compact" => {
                assert_eq!(req["customInstructions"], "keep  tests only");
                tokens = 9;
                json!({"tokensBefore":40, "summary":"Kept the tests."})
            }
            "set_auto_compaction" => {
                auto = req["enabled"].as_bool().unwrap();
                Value::Null
            }
            "export_html" => {
                assert!(
                    std::fs::read_to_string(SESSION_FILE)
                        .unwrap()
                        .contains(SESSION_ID)
                );
                let output = Path::new(req["outputPath"].as_str().unwrap());
                assert_eq!(output.file_name().unwrap(), "pi-session-fixture_id_.html");
                assert_eq!(
                    crate::platform::canonicalize(output.parent().unwrap()).unwrap(),
                    crate::platform::canonicalize(&std::env::current_dir().unwrap()).unwrap()
                );
                std::fs::write(output, "<html></html>").unwrap();
                json!({"path":output})
            }
            "prompt" => json!({"disposition":"started"}),
            _ => panic!("Unexpected native request: {req}"),
        };
        reply["data"] = data;
        send(reply);
        if command == "prompt" {
            if req["message"] == "/name with image" {
                assert_eq!(
                    req["images"],
                    json!([{"type":"image", "mimeType":"image/png", "data":"aW1hZ2U="}])
                );
            }
            send(json!({"type":"session_info_changed", "name":"Renamed by Pi"}));
            send(json!({"type":"session_info_changed"}));
            send(
                json!({"type":"message_update", "assistantMessageEvent":{"type":"text_delta", "delta":req["message"]}}),
            );
            tokens += 1;
            send(json!({"type":"agent_settled"}));
        }
    }
    // The bridge has closed its pipes; do not write libtest's final report to stdout.
    std::process::exit(0);
}

/// What Chat sends with an image, a text file and a link reaches Pi as its message and images.
#[test]
fn a_chat_prompts_attachments_reach_pi_as_its_message_and_images() {
    assert_eq!(
        conversation::prompt(super::super::tests::chat_prompt()).unwrap(),
        json!({
            "message": "Compare these\n[Embedded Context] notes.txt (text/plain)\none\ntwo\n[Context] https://example.com/spec",
            "images": [{"type": "image", "mimeType": "image/png", "data": "aW1n"}],
        })
    );
}
