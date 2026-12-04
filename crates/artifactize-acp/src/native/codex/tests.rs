use super::*;
use std::{
    sync::{Arc, atomic::AtomicU64},
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, duplex, split},
    sync::{Semaphore, mpsc},
};
use tokio_tungstenite::{WebSocketStream, accept_async, tungstenite::Message};
use tokio_util::sync::CancellationToken;

// A paired stream is the app-server's newline protocol without a shell or installed fixture.
const PIPE: usize = 16 * 1024;
const UPDATES: usize = 16;

type Frames = mpsc::Receiver<super::super::Frame>;

async fn acp(frames: &mut Frames) -> Value {
    serde_json::from_slice(&frames.recv().await.unwrap().bytes).unwrap()
}

fn turn() -> (Turn, Frames) {
    let (output, incoming) = mpsc::channel(UPDATES);
    (
        Turn {
            session_id: "thread".into(),
            output: super::super::Output {
                tx: output,
                memory: Arc::new(Semaphore::new(PIPE)),
            },
            cancel: CancellationToken::new(),
            next_permission: Arc::new(AtomicU64::new(1)),
            permission: Default::default(),
            config: Default::default(),
        },
        incoming,
    )
}

async fn write(writer: &mut (impl AsyncWrite + Unpin), frame: Value) {
    let mut line = serde_json::to_vec(&frame).unwrap();
    line.push(b'\n');
    writer.write_all(&line).await.unwrap();
}

async fn read(reader: &mut BufReader<impl AsyncRead + Unpin>) -> Value {
    let mut line = String::new();
    assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
    serde_json::from_str(&line).unwrap()
}

fn event(method: &str, turn_id: &str, fields: Value) -> Value {
    let mut fields = fields.as_object().unwrap().clone();
    fields.insert("threadId".into(), json!("thread"));
    fields.insert("turnId".into(), json!(turn_id));
    json!({"method": method, "params": fields})
}

fn turn_start(read: &Value) -> Value {
    assert_eq!(read["method"], "turn/start");
    json!({"id": read["id"], "result": {"turn": {"id": "live"}}})
}

fn request(id: &str, turn: &str, decisions: Value) -> Value {
    json!({"id": id, "method": "item/commandExecution/requestApproval", "params": {
        "threadId": "thread", "turnId": turn, "itemId": "item", "command": "inspect artifact",
        "reason": "requires workspace access", "availableDecisions": decisions,
    }})
}

#[tokio::test]
async fn translates_ordered_updates_and_grants_only_the_selected_live_request() {
    let (adapter, server) = duplex(PIPE);
    let (incoming, outgoing) = split(adapter);
    let mut rpc = Rpc::new(incoming, outgoing);
    let (read_end, mut write_end) = split(server);
    let mut server = BufReader::new(read_end);
    let (turn, mut updates) = turn();
    let app_server =
        async {
            let start = turn_start(&read(&mut server).await);
            write(
                &mut write_end,
                event(
                    "item/agentMessage/delta",
                    "live",
                    json!({"itemId": "answer", "delta": "Before"}),
                ),
            )
            .await;
            write(&mut write_end, start).await;
            let choices = json!(["accept", "decline", "cancel"]);
            write(&mut write_end, request("stale", "prior", choices.clone())).await;
            assert_eq!(
                read(&mut server).await["result"],
                json!({"decision":"cancel"})
            );
            write(&mut write_end, request("current", "live", choices)).await;
            let reply = read(&mut server).await;
            assert_eq!(reply["id"], "current");
            assert_eq!(reply["result"], json!({"decision":"accept"}));
            write(&mut write_end, event("item/completed", "live", json!({
            "item": {"id": "answer", "type": "agentMessage", "text": "Before and after"},
        }))).await;
            write(
                &mut write_end,
                event(
                    "turn/completed",
                    "live",
                    json!({
                        "turn": {"id": "live", "status": "completed", "items": []},
                    }),
                ),
            )
            .await;
        };
    let acp_client = async {
        assert_eq!(
            acp(&mut updates).await["params"]["update"]["content"]["text"],
            "Before"
        );
        let prompt = acp(&mut updates).await;
        assert_eq!(prompt["method"], "session/request_permission");
        assert_eq!(prompt["params"]["options"][0]["optionId"], "allow_once");
        turn.receive_permission(
            &prompt["id"],
            json!({"outcome":{"outcome":"selected", "optionId":"allow_once"}}),
        );
        assert_eq!(
            acp(&mut updates).await["params"]["update"]["content"]["text"],
            " and after"
        );
    };
    let (outcome, (), ()) = tokio::join!(
        run(&mut rpc, "thread", json!({}), &turn),
        app_server,
        acp_client
    );
    assert_eq!(outcome.unwrap(), "end_turn");
    assert!(updates.try_recv().is_err());
}

#[tokio::test]
async fn mcp_completion_carries_resource_links_beside_text_on_the_acp_stream() {
    let (adapter, server) = duplex(PIPE);
    let (incoming, outgoing) = split(adapter);
    let mut rpc = Rpc::new(incoming, outgoing);
    let (read_end, mut write_end) = split(server);
    let mut server = BufReader::new(read_end);
    let (turn, mut updates) = turn();
    let link = json!({"type":"resource_link", "uri":"notes:guide%2Fstart", "name":"guide", "title":"Start here"});
    let fallback_link =
        json!({"type":"resource_link", "uri":"notes:reference", "name":"reference"});
    let app_server = async {
        let start = turn_start(&read(&mut server).await);
        write(&mut write_end, start).await;
        let result = json!({
            "content":[
                {"type":"text", "text":"See the guide."},
                {"type":"resource_link", "uri":123},
                link,
            ],
            "structuredContent":{"uri":"notes:just-data"}, "_meta":null,
        });
        let completed = json!({"type":"mcpToolCall", "id":"lookup", "server":"handbook",
            "tool":"find", "status":"completed", "result":result, "error":null});
        let mut started = completed.clone();
        started["status"] = json!("inProgress");
        started["result"] = Value::Null;
        write(
            &mut write_end,
            event("item/started", "live", json!({"item":started})),
        )
        .await;
        write(
            &mut write_end,
            event("item/completed", "live", json!({"item":completed})),
        )
        .await;

        // A completed turn can also supply results missing from the notifications.
        let fallback = json!({"type":"mcpToolCall", "id":"reference", "server":"handbook",
            "tool":"find", "status":"completed", "result":{"content":[fallback_link]}, "error":null});
        write(
            &mut write_end,
            event(
                "turn/completed",
                "live",
                json!({
                    "turn":{"id":"live", "status":"completed", "items":[completed, fallback]},
                }),
            ),
        )
        .await;
    };
    let acp_client = async {
        let started = &acp(&mut updates).await["params"]["update"];
        assert_eq!(started["sessionUpdate"], "tool_call");
        assert_eq!(started["toolCallId"], "lookup");
        assert_eq!(started["content"], json!([]));
        let completed = &acp(&mut updates).await["params"]["update"];
        assert_eq!(completed["sessionUpdate"], "tool_call_update");
        assert_eq!(completed["toolCallId"], "lookup");
        assert_eq!(
            completed["content"],
            json!([
                {"type":"content", "content":{"type":"text", "text":"See the guide."}},
                {"type":"content", "content":link},
            ])
        );
        let fallback = &acp(&mut updates).await["params"]["update"];
        assert_eq!(fallback["sessionUpdate"], "tool_call");
        assert_eq!(fallback["toolCallId"], "reference");
        assert_eq!(
            fallback["content"],
            json!([{"type":"content", "content":fallback_link}])
        );
    };
    let (outcome, (), ()) = tokio::join!(
        run(&mut rpc, "thread", json!({}), &turn),
        app_server,
        acp_client
    );
    assert_eq!(outcome.unwrap(), "end_turn");
    assert!(updates.try_recv().is_err());
}

#[tokio::test]
async fn stop_interrupts_the_native_turn_instead_of_granting_an_open_request() {
    let (adapter, server) = duplex(PIPE);
    let (incoming, outgoing) = split(adapter);
    let mut rpc = Rpc::new(incoming, outgoing);
    let (read_end, mut write_end) = split(server);
    let mut server = BufReader::new(read_end);
    let (turn, mut updates) = turn();
    let app_server = async {
        let start = turn_start(&read(&mut server).await);
        write(&mut write_end, start).await;
        write(
            &mut write_end,
            request("awaiting", "live", json!(["accept", "cancel"])),
        )
        .await;
        let interrupt = read(&mut server).await;
        assert_eq!(interrupt["method"], "turn/interrupt");
        assert_eq!(
            interrupt["params"],
            json!({"threadId":"thread", "turnId":"live"})
        );
        let cancelled = read(&mut server).await;
        assert_eq!(
            cancelled,
            json!({"jsonrpc":"2.0", "id":"awaiting", "result":{"decision":"cancel"}})
        );
        write(&mut write_end, json!({"id": interrupt["id"], "result":{}})).await;
        write(
            &mut write_end,
            event(
                "turn/completed",
                "live",
                json!({
                    "turn": {"id":"live", "status":"interrupted", "items": []},
                }),
            ),
        )
        .await;
    };
    let acp_client = async {
        let prompt = acp(&mut updates).await;
        assert_eq!(prompt["method"], "session/request_permission");
        turn.cancel.cancel();
        turn.receive_permission(
            &prompt["id"],
            json!({"outcome":{"outcome":"selected", "optionId":"allow_once"}}),
        );
    };
    let (outcome, (), ()) = tokio::join!(
        run(&mut rpc, "thread", json!({}), &turn),
        app_server,
        acp_client
    );
    assert_eq!(outcome.unwrap(), "cancelled");
}

#[tokio::test]
async fn app_server_loss_is_not_reported_as_an_end_turn() {
    let (adapter, server) = duplex(PIPE);
    let (incoming, outgoing) = split(adapter);
    let mut rpc = Rpc::new(incoming, outgoing);
    let (read_end, mut write_end) = split(server);
    let mut server = BufReader::new(read_end);
    let (turn, _) = turn();
    let app_server = async move {
        let start = turn_start(&read(&mut server).await);
        write(&mut write_end, start).await;
    };
    let (outcome, ()) = tokio::join!(run(&mut rpc, "thread", json!({}), &turn), app_server);
    assert!(
        outcome
            .unwrap_err()
            .to_string()
            .contains("closed its output")
    );
}

#[tokio::test]
async fn codex_terminal_error_keeps_native_kind_and_diagnostic() {
    let (adapter, server) = duplex(PIPE);
    let (incoming, outgoing) = split(adapter);
    let mut rpc = Rpc::new(incoming, outgoing);
    let (read_end, mut write_end) = split(server);
    let mut server = BufReader::new(read_end);
    let (turn, _) = turn();
    let app_server = async move {
        let start = turn_start(&read(&mut server).await);
        write(&mut write_end, start).await;
        write(&mut write_end, json!({"method":"turn/completed", "params":{"threadId":"thread", "turn":{
            "id":"live", "status":"failed", "error":{"message":"Request rejected", "codexErrorInfo":"unauthorized", "additionalDetails":"The API key expired."}
        }}})).await;
    };
    let (outcome, ()) = tokio::join!(run(&mut rpc, "thread", json!({}), &turn), app_server);
    let reply = outcome.unwrap_err().frame(&json!(1));
    assert_eq!(reply["error"]["code"], -32000);
    assert_eq!(reply["error"]["data"]["codexErrorInfo"], "unauthorized");
    assert_eq!(
        reply["error"]["data"]["additionalDetails"],
        "The API key expired."
    );
}

#[test]
fn maps_native_prompt_content_and_file_edit_hunks() {
    let inputs = session::inputs(vec![
        json!({"type":"text", "text":"Describe the image"}),
        json!({"type":"image", "mimeType":"image/png", "data":"QkM="}),
        json!({"type":"resource_link", "name":"guide", "uri":"file:///guide"}),
    ])
    .unwrap();
    assert_eq!(
        json!(inputs),
        json!([
            {"type":"text", "text":"Describe the image", "text_elements":[]},
            {"type":"image", "url":"data:image/png;base64,QkM="},
            {"type":"text", "text":"[@guide](file:///guide)", "text_elements":[]},
        ])
    );
    let mut events = Events::default();
    let changes = json!({"item": {"id":"file", "type":"fileChange", "status":"completed",
        "changes":[{"path":"guide.txt", "kind":{"type":"update"}, "diff":"@@ -1,2 +1,2 @@\n same\n-old\n+new\n"}],
    }});
    let update = events
        .notification(
            "item/completed",
            event("item/completed", "live", changes)["params"].clone(),
            "thread",
            "live",
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        update["content"][0],
        json!({"type":"diff", "path":"guide.txt", "oldText":"same\nold\n", "newText":"same\nnew\n"})
    );
}

#[tokio::test]
async fn cold_resume_restores_and_reconfigures_the_native_turn() {
    let (adapter, server) = duplex(PIPE);
    let (incoming, outgoing) = split(adapter);
    let mut rpc = Rpc::new(incoming, outgoing);
    let (read_end, mut write_end) = split(server);
    let mut server = BufReader::new(read_end);
    let cwd = std::env::current_dir().unwrap();
    let relay = cwd.join("mcp-fixture");
    let context = Context {
        cwd: cwd.clone(),
        options: super::super::OpenOptions {
            mcp_servers: vec![json!({ "name":"workspace tools", "command": relay,
                "args":["relay-argument"], "env":[{"name":"FIXTURE", "value":"set"}],
            })],
            system_append: Some("Use the workspace tools.".into()),
        },
        io: Default::default(),
        session_id: None,
        codex: Default::default(),
    };
    let app_server = async {
        let metadata = read(&mut server).await;
        assert_eq!(metadata["method"], "thread/read");
        assert_eq!(
            metadata["params"],
            json!({"threadId":"thread", "includeTurns":false})
        );
        write(
            &mut write_end,
            json!({"id":metadata["id"], "result":{"thread":{"id":"thread", "cwd":cwd}}}),
        )
        .await;
        let profiles = read(&mut server).await;
        assert_eq!(profiles["method"], "permissionProfile/list");
        write(
            &mut write_end,
            json!({"id":profiles["id"], "error":{
                "code": -32600, "message": "Invalid request: unknown variant `permissionProfile/list`, expected `thread/start`",
            }}),
        )
        .await;
        let config = read(&mut server).await;
        assert_eq!(config["method"], "config/read");
        write(
            &mut write_end,
            json!({"id":config["id"], "result":{"config":{
                "developer_instructions":"Keep the original instructions.", "mcp_servers":null,
            }}}),
        )
        .await;
        let resume = read(&mut server).await;
        assert_eq!(resume["method"], "thread/resume");
        assert_eq!(resume["params"]["threadId"], "thread");
        assert_eq!(resume["params"]["excludeTurns"], true);
        assert_eq!(resume["params"]["cwd"], json!(cwd));
        assert_eq!(resume["params"]["approvalPolicy"], "on-request");
        assert_eq!(resume["params"]["approvalsReviewer"], "auto_review");
        assert_eq!(resume["params"]["sandbox"], "workspace-write");
        assert_eq!(
            resume["params"]["developerInstructions"],
            "Keep the original instructions.\n\nUse the workspace tools."
        );
        assert_eq!(
            resume["params"]["config"]["mcp_servers"]["workspace_tools"],
            json!({
                "command": relay, "args":["relay-argument"], "env":{"FIXTURE":"set"},
            })
        );
        write(
            &mut write_end,
            json!({"id":resume["id"], "result":{
                "thread":{"id":"thread"}, "model":"fixture-a", "reasoningEffort":"high",
            }}),
        )
        .await;
        let list = read(&mut server).await;
        assert_eq!(list["method"], "model/list");
        write(&mut write_end, json!({"id":list["id"], "result":{"data":[
            {"id":"fixture-a", "model":"fixture-a", "displayName":"Fixture A", "description":"First",
             "defaultReasoningEffort":"high", "supportedReasoningEfforts":[{"reasoningEffort":"high", "description":"More"}]},
            {"id":"fixture-b", "model":"fixture-b", "displayName":"Fixture B", "description":"Second",
             "defaultReasoningEffort":"low", "supportedReasoningEfforts":[{"reasoningEffort":"low", "description":"Less"}]},
        ]}})).await;
    };
    let (opened, ()) = tokio::join!(
        Session::open(&mut rpc, &context, Some("thread")),
        app_server
    );
    let mut session = opened.unwrap();
    let config = session.set("model", "fixture-b").unwrap();
    assert!(
        config
            .iter()
            .any(|option| option["category"] == "thought_level" && option["currentValue"] == "low")
    );
    assert!(session.set("reasoning_effort", "high").is_err());
    session.set("mode", "read-only").unwrap();
    let params = session
        .turn_params(session::inputs(vec![json!({"type":"text", "text":"New turn"})]).unwrap())
        .unwrap();
    assert_eq!(params["model"], "fixture-b");
    assert_eq!(params["effort"], "low");
    assert_eq!(
        params["sandboxPolicy"],
        json!({"type":"readOnly", "networkAccess":false})
    );
    assert_eq!(params["approvalPolicy"], "on-request");
    assert_eq!(params["approvalsReviewer"], "user");
}

async fn socket_read(socket: &mut WebSocketStream<tokio::io::DuplexStream>) -> Value {
    let Message::Text(text) = socket.next().await.unwrap().unwrap() else {
        panic!("expected a Codex JSON message");
    };
    serde_json::from_str(&text).unwrap()
}

async fn socket_write(socket: &mut WebSocketStream<tokio::io::DuplexStream>, value: Value) {
    socket
        .send(Message::Text(value.to_string().into()))
        .await
        .unwrap();
}

#[tokio::test]
async fn proxy_lists_workspace_sessions_using_the_native_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    let other = cwd.join("another-workspace");
    std::fs::create_dir(&other).unwrap();
    let (adapter, server) = duplex(PIPE);
    let (incoming, outgoing) = split(adapter);
    let app_server = async {
        let mut server = accept_async(server).await.unwrap();
        let initialize = socket_read(&mut server).await;
        assert_eq!(initialize["method"], "initialize");
        socket_write(&mut server, json!({"id":initialize["id"], "result":{}})).await;
        assert_eq!(socket_read(&mut server).await["method"], "initialized");
        let first = socket_read(&mut server).await;
        assert_eq!(first["method"], "thread/list");
        assert_eq!(first["params"]["cwd"], json!(cwd));
        assert_eq!(first["params"]["cursor"], Value::Null);
        assert_eq!(first["params"]["sortKey"], "updated_at");
        assert_eq!(first["params"]["useStateDbOnly"], true);
        socket_write(&mut server, json!({"id":first["id"], "result":{
            "data":[
                {"id":"first", "cwd":cwd, "name":"Renamed session", "preview":"First prompt", "updatedAt":1_700_000_000},
                {"id":"other", "cwd":other, "name":"Not in this workspace"},
            ], "nextCursor":"native-token",
        }})).await;
        let second = socket_read(&mut server).await;
        assert_eq!(second["params"]["cursor"], "native-token");
        socket_write(
            &mut server,
            json!({"id":second["id"], "result":{
                "data":[{"id":"second", "cwd":cwd, "name":null, "preview":"Another prompt"}],
                "nextCursor":null,
            }}),
        )
        .await;
    };
    let adapter = async {
        let mut rpc = Rpc::proxy(incoming, outgoing).await.unwrap();
        rpc.initialize().await.unwrap();
        let (rows, cursor) = session::list(cwd, &mut rpc, None).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "first");
        assert_eq!(rows[0].title.as_deref(), Some("Renamed session"));
        assert_eq!(rows[0].updated_at.as_deref(), Some("2023-11-14T22:13:20Z"));
        assert_eq!(cursor.as_deref(), Some("native-token"));
        let (rows, cursor) = session::list(cwd, &mut rpc, cursor.as_deref())
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "second");
        assert_eq!(rows[0].title.as_deref(), Some("Another prompt"));
        assert_eq!(cursor, None);
    };
    tokio::join!(app_server, adapter);
}

#[tokio::test]
async fn proxy_replay_pins_the_durable_head_and_reports_truncation() {
    let (adapter, server) = duplex(PIPE);
    let (incoming, outgoing) = split(adapter);
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    let app_server = async {
        let mut server = accept_async(server).await.unwrap();
        let read = socket_read(&mut server).await;
        assert_eq!(read["method"], "thread/read");
        assert_eq!(read["params"]["includeTurns"], false);
        socket_write(
            &mut server,
            json!({"id":read["id"], "result":{"thread":{
                "id":"thread", "cwd":cwd, "historyMode":"paginated", "status":{"type":"active"}
            }}}),
        )
        .await;
        for (cursor, next, text) in [
            (None, "before-newer", "Newer"),
            (Some("before-newer"), "before-older", "Older"),
            (Some("before-older"), "before-older", "Older"),
        ] {
            let page = socket_read(&mut server).await;
            assert_eq!(page["method"], "thread/items/list");
            assert_eq!(page["params"]["sortDirection"], "desc");
            assert_eq!(page["params"]["cursor"], json!(cursor));
            if cursor.is_none() {
                assert_eq!(page["params"]["limit"], 1);
            }
            // A live turn can notify between pages; it is not part of the saved snapshot.
            socket_write(&mut server, json!({"method":"item/completed", "params":{"threadId":"thread", "item":{"type":"agentMessage", "id":"live", "text":"After the boundary"}}})).await;
            socket_write(
                &mut server,
                request("terminal", "existing", json!(["accept", "cancel"])),
            )
            .await;
            socket_write(&mut server, json!({"id":page["id"], "result":{
                "data":[{"item":{"type":"agentMessage", "id":text, "text":text}}], "nextCursor":next,
            }})).await;
        }
    };
    let adapter = async {
        let mut rpc = Rpc::proxy(incoming, outgoing).await.unwrap();
        session::replay(&mut rpc, "thread", cwd).await.unwrap()
    };
    let ((), history) = tokio::join!(app_server, adapter);
    assert!(
        history.truncated,
        "the non-advancing history page must be reported"
    );
    let updates: Vec<_> = history
        .events
        .iter()
        .map(|update| update["content"]["text"].as_str().unwrap())
        .collect();
    assert_eq!(updates, ["Older", "Newer"]);
}

#[tokio::test]
async fn legacy_replay_reads_a_single_snapshot_without_resuming() {
    let (adapter, server) = duplex(PIPE);
    let (incoming, outgoing) = split(adapter);
    let mut rpc = Rpc::new(incoming, outgoing);
    let (read_end, mut write_end) = split(server);
    let mut server = BufReader::new(read_end);
    let cwd = tempfile::tempdir().unwrap();
    let app_server = async {
        for include in [false, true] {
            let call = read(&mut server).await;
            assert_eq!(call["method"], "thread/read");
            assert_eq!(call["params"]["includeTurns"], include);
            let mut thread = json!({"id":"thread", "cwd":cwd.path()});
            if include {
                thread["turns"] = json!([{"items":[
                    {"type":"userMessage", "content":[{"type":"text", "text":"First turn"}]},
                    {"type":"mcpToolCall", "id":"saved-lookup", "server":"handbook", "tool":"find",
                     "status":"completed", "result":{"content":[
                        {"type":"resource_link", "uri":"notes:legacy", "name":"Legacy notes"}
                     ]}, "error":null},
                    {"type":"agentMessage", "id":"answer", "text":"Saved reply"}
                ]}]);
            }
            write(
                &mut write_end,
                json!({"id":call["id"], "result":{"thread":thread}}),
            )
            .await;
        }
    };
    let (history, ()) = tokio::join!(session::replay(&mut rpc, "thread", cwd.path()), app_server);
    let history = history.unwrap();
    assert!(!history.truncated);
    assert_eq!(
        history.events,
        vec![
            json!({"sessionUpdate":"user_message_chunk", "content":{"type":"text", "text":"First turn"}}),
            json!({"sessionUpdate":"tool_call", "toolCallId":"saved-lookup", "title":"handbook: find",
            "kind":"other", "status":"completed", "locations":[], "content":[
                {"type":"content", "content":{"type":"resource_link", "uri":"notes:legacy", "name":"Legacy notes"}},
            ]}),
            json!({"sessionUpdate":"agent_message_chunk", "content":{"type":"text", "text":"Saved reply"}}),
        ]
    );
}

#[tokio::test]
async fn shared_resume_leaves_an_active_terminal_turn_alone() {
    let (adapter, server) = duplex(PIPE);
    let (incoming, outgoing) = split(adapter);
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    let context = Context {
        cwd: cwd.to_owned(),
        options: Default::default(),
        io: Default::default(),
        session_id: None,
        codex: Default::default(),
    };
    let app_server = async {
        let mut server = accept_async(server).await.unwrap();
        let thread = json!({"id":"thread", "cwd":cwd, "historyMode":"paginated", "status":{"type":"active"}});
        for (method, result) in [
            ("thread/read", json!({"thread":thread})),
            ("permissionProfile/list", json!({"data":[]})),
            (
                "thread/resume",
                json!({"thread":thread, "model":"fixture-a"}),
            ),
            ("model/list", json!({"data":[]})),
            ("thread/read", json!({"thread":thread})),
        ] {
            let call = socket_read(&mut server).await;
            assert_eq!(call["method"], method);
            if method == "thread/resume" {
                assert_eq!(call["params"]["excludeTurns"], true);
                assert!(call["params"].get("sandbox").is_none());
                assert!(call["params"].get("approvalPolicy").is_none());
                socket_write(
                    &mut server,
                    request("terminal", "existing", json!(["accept", "cancel"])),
                )
                .await;
            }
            socket_write(&mut server, json!({"id":call["id"], "result":result})).await;
        }
    };
    let adapter = async {
        let mut rpc = Rpc::proxy(incoming, outgoing).await.unwrap();
        let session = Session::open(&mut rpc, &context, Some("thread"))
            .await
            .unwrap();
        assert_eq!(
            session.ensure_idle(&mut rpc).await.unwrap_err().to_string(),
            "Codex is already running a turn in this session."
        );
    };
    tokio::join!(app_server, adapter);
}

#[test]
fn a_running_command_streams_its_output_and_ends_with_its_exit_code() {
    let mut events = Events::default();
    let mut notify = |method: &str, fields: Value| {
        events
            .notification(
                method,
                event(method, "live", fields)["params"].clone(),
                "thread",
                "live",
            )
            .unwrap()
    };
    let command = |status: &str, output: Value, exit: Value| {
        json!({"item": {"id": "cmd", "type": "commandExecution", "command": "cargo test",
            "status": status, "aggregatedOutput": output, "exitCode": exit}})
    };
    let started = notify(
        "item/started",
        command("inProgress", Value::Null, Value::Null),
    )
    .unwrap();
    assert_eq!(started["sessionUpdate"], "tool_call");
    assert_eq!(
        started["content"],
        json!([{"type": "terminal", "terminalId": "cmd"}]),
        "the command's output goes to its terminal"
    );
    let delta = notify(
        "item/commandExecution/outputDelta",
        json!({"itemId": "cmd", "delta": "running 3 tests\n"}),
    )
    .unwrap();
    assert_eq!(
        delta,
        json!({"sessionUpdate": "tool_call_update", "toolCallId": "cmd",
            "_meta": {"terminal_output_delta": {"terminal_id": "cmd", "data": "running 3 tests\n"}}})
    );
    assert!(
        notify(
            "item/commandExecution/outputDelta",
            json!({"itemId": "other", "delta": "not ours"}),
        )
        .is_none(),
        "output of an item the turn never started is not shown"
    );
    let completed = notify(
        "item/completed",
        command("failed", json!("running 3 tests\n1 failed\n"), json!(101)),
    )
    .unwrap();
    assert_eq!(completed["sessionUpdate"], "tool_call_update");
    assert_eq!(completed["status"], "failed");
    assert_eq!(
        completed["_meta"],
        json!({"terminal_exit": {"terminal_id": "cmd", "exit_code": 101, "signal": null}})
    );
    assert_eq!(
        completed["content"][0]["content"]["text"], "running 3 tests\n1 failed\n",
        "the whole output replaces the live one"
    );
    // A replayed thread has only the completed item: the same end, with its exit code.
    let replayed = events::Item::history(
        serde_json::from_value(command("completed", json!("ok\n"), json!(0))["item"].clone())
            .unwrap(),
    );
    assert_eq!(replayed[0]["sessionUpdate"], "tool_call");
    assert_eq!(replayed[0]["_meta"]["terminal_exit"]["exit_code"], 0);
}

fn mcp_approval(id: &str) -> Value {
    json!({"id": id, "method": "mcpServer/elicitation/request", "params": {
        "threadId": "thread", "turnId": "live", "serverName": "workspace_tools",
        "mode": "form", "message": "Run inspect_file on the workspace tools?",
        "requestedSchema": {"type": "object", "properties": {}},
        "_meta": {"codex_approval_kind": "mcp_tool_call", "tool_name": "inspect_file"}
    }})
}

fn user_input(id: &str, extra: Value) -> Value {
    let mut params = json!({"threadId": "thread", "turnId": "live", "itemId": "input", "questions": [
        {"id": "scope", "header": "Scope", "question": "Which scope?", "isOther": true,
            "isSecret": false, "options": [{"label": "Local", "description": "This checkout"}]},
        {"id": "phrase", "header": "Phrase", "question": "Enter a phrase", "isOther": false, "isSecret": true, "options": null}
    ]});
    params
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    json!({"id": id, "method": "item/tool/requestUserInput", "params": params})
}

fn complete(status: &str) -> Value {
    event(
        "turn/completed",
        "live",
        json!({"turn": {"id": "live", "status": status, "items": []}}),
    )
}

#[tokio::test]
async fn user_review_can_allow_or_deny_mcp_tools_but_cannot_approve_a_form() {
    let (adapter, server) = duplex(PIPE);
    let (input, output) = split(adapter);
    let mut rpc = Rpc::new(input, output);
    let (read_end, mut writer) = split(server);
    let mut server = BufReader::new(read_end);
    let (turn, mut updates) = turn();
    let app_server = async {
        let request = read(&mut server).await;
        assert_eq!(request["params"]["approvalsReviewer"], "user");
        write(&mut writer, turn_start(&request)).await;
        let mut form = mcp_approval("form");
        form["params"]["requestedSchema"]["properties"]["field"] = json!({"type":"string"});
        write(&mut writer, form).await;
        assert_eq!(read(&mut server).await["result"]["action"], "cancel");
        for (id, action) in [("allow", "accept"), ("deny", "cancel")] {
            write(&mut writer, mcp_approval(id)).await;
            let reply = read(&mut server).await;
            assert_eq!(reply["id"], id);
            assert_eq!(reply["result"]["action"], action);
            if action == "cancel" {
                assert_eq!(
                    reply["result"]["_meta"]["codex_approval_cancellation_reason"],
                    "user"
                );
            }
        }
        write(&mut writer, complete("completed")).await;
    };
    let acp_client = async {
        for option in ["allow_once", "reject_once"] {
            let prompt = acp(&mut updates).await;
            assert_eq!(prompt["method"], "session/request_permission");
            assert_eq!(
                prompt["params"]["toolCall"]["title"],
                "Run MCP tool on workspace_tools"
            );
            turn.receive_permission(
                &prompt["id"],
                json!({"outcome": {"outcome": "selected", "optionId": option}}),
            );
        }
    };
    let (outcome, (), ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            run(
                &mut rpc,
                "thread",
                json!({"approvalPolicy":"on-request", "approvalsReviewer":"user"}),
                &turn
            ),
            app_server,
            acp_client
        )
    })
    .await
    .unwrap();
    assert_eq!(outcome.unwrap(), "end_turn");
    assert!(updates.try_recv().is_err());
}

#[tokio::test]
async fn codex_review_and_full_access_never_fall_back_to_chat_mcp_approval() {
    for (policy, reviewer) in [("on-request", "auto_review"), ("never", "user")] {
        let (adapter, server) = duplex(PIPE);
        let (input, output) = split(adapter);
        let mut rpc = Rpc::new(input, output);
        let (read_end, mut writer) = split(server);
        let mut server = BufReader::new(read_end);
        let (turn, mut updates) = turn();
        let app_server = async {
            let request = read(&mut server).await;
            assert_eq!(request["params"]["approvalsReviewer"], reviewer);
            assert_eq!(request["params"]["approvalPolicy"], policy);
            write(&mut writer, turn_start(&request)).await;
            // Normally this native turn sends no MCP approval request to its client.
            // A fallback emitted after Codex could not review must never become a grant.
            write(&mut writer, mcp_approval("fallback")).await;
            let reply = read(&mut server).await;
            assert_eq!(reply["id"], "fallback");
            assert_eq!(reply["result"]["action"], "cancel");
            write(&mut writer, complete("completed")).await;
        };
        let (outcome, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                run(
                    &mut rpc,
                    "thread",
                    json!({"approvalPolicy":policy, "approvalsReviewer":reviewer}),
                    &turn
                ),
                app_server
            )
        })
        .await
        .unwrap();
        assert_eq!(outcome.unwrap(), "end_turn");
        assert!(updates.try_recv().is_err());
    }
}

#[tokio::test]
async fn codex_questions_round_trip_answers_and_cancel_on_stop_in_auto_review() {
    let (adapter, server) = duplex(PIPE);
    let (input, output) = split(adapter);
    let mut rpc = Rpc::new(input, output);
    let (read_end, mut writer) = split(server);
    let mut server = BufReader::new(read_end);
    let (turn, mut updates) = turn();
    let app_server = async {
        let request = read(&mut server).await;
        write(&mut writer, turn_start(&request)).await;
        write(&mut writer, user_input("question", json!({}))).await;
        assert_eq!(
            read(&mut server).await["result"],
            json!({"answers": {
                "scope": {"answers": ["None of the above", "user_note: The other checkout"]},
                "phrase": {"answers": ["a phrase"]},
            }})
        );
        write(&mut writer, user_input("stop", json!({}))).await;
        let interrupt = read(&mut server).await;
        assert_eq!(interrupt["method"], "turn/interrupt");
        let stopped = read(&mut server).await;
        assert_eq!(stopped["id"], "stop");
        assert_eq!(stopped["result"], json!({"answers": {}}));
        write(&mut writer, json!({"id": interrupt["id"], "result": {}})).await;
        write(&mut writer, complete("interrupted")).await;
    };
    let acp_client =
        async {
            let prompt = acp(&mut updates).await;
            assert_eq!(prompt["method"], "_artifactize/ask");
            assert_eq!(prompt["params"]["fields"][1]["secret"], true);
            turn.receive_permission(&prompt["id"], json!({"answers": [
            {"choices": [], "text": "The other checkout"}, {"choices": [], "text": "a phrase"}
        ]}));
            let pending = acp(&mut updates).await;
            assert_eq!(pending["method"], "_artifactize/ask");
            turn.cancel.cancel();
        };
    let (outcome, (), ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            run(
                &mut rpc,
                "thread",
                json!({"approvalsReviewer":"auto_review"}),
                &turn
            ),
            app_server,
            acp_client
        )
    })
    .await
    .unwrap();
    assert_eq!(outcome.unwrap(), "cancelled");
}

#[tokio::test]
async fn codex_reports_configured_mcp_name_collision_instead_of_opening_a_thread() {
    let (adapter, server) = duplex(PIPE);
    let (input, output) = split(adapter);
    let mut rpc = Rpc::new(input, output);
    let (read_end, mut writer) = split(server);
    let mut server = BufReader::new(read_end);
    let cwd = std::env::current_dir().unwrap();
    let context = Context {
        cwd: cwd.clone(),
        options: super::super::OpenOptions {
            mcp_servers: vec![json!({"name": "workspace tools", "command": cwd.join("fixture")})],
            system_append: None,
        },
        io: Default::default(),
        session_id: None,
        codex: Default::default(),
    };
    let app_server = async {
        let profiles = read(&mut server).await;
        assert_eq!(profiles["method"], "permissionProfile/list");
        write(
            &mut writer,
            json!({"id": profiles["id"], "result": {"data": []}}),
        )
        .await;
        let config = read(&mut server).await;
        assert_eq!(config["method"], "config/read");
        write(
            &mut writer,
            json!({"id": config["id"], "result": {"config": {
                "mcp_servers": {"workspace_tools": {"url": "https://example.test/mcp"}}
            }}}),
        )
        .await;
    };
    let (outcome, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(Session::open(&mut rpc, &context, None), app_server)
    })
    .await
    .unwrap();
    assert!(
        matches!(outcome, Err(error) if error.contains("'workspace_tools'") && error.contains("both Codex and Chat"))
    );
}
