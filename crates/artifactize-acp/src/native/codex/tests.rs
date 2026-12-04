use super::*;
use std::sync::{Arc, atomic::AtomicU64};

use futures_util::{SinkExt, StreamExt};
use tokio::{
    io::{
        AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, DuplexStream, ReadHalf,
        WriteHalf, duplex, split,
    },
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

async fn ordinary<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    rpc: &mut Rpc<R, W>,
    turn: &Turn,
) -> Result<&'static str> {
    run(
        rpc,
        "thread",
        &mut State::default(),
        Start::Prompt(json!({})),
        turn,
    )
    .await?
    .stop_reason()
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
    let (outcome, (), ()) = tokio::join!(ordinary(&mut rpc, &turn), app_server, acp_client);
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
    let (outcome, (), ()) = tokio::join!(ordinary(&mut rpc, &turn), app_server, acp_client);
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
    let (outcome, (), ()) = tokio::join!(ordinary(&mut rpc, &turn), app_server, acp_client);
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
    let (outcome, ()) = tokio::join!(ordinary(&mut rpc, &turn), app_server);
    assert!(outcome.unwrap_err().contains("closed its output"));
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
        let mut session = Session::open(&mut rpc, &context, Some("thread"))
            .await
            .unwrap();
        let (turn, _updates) = turn();
        assert_eq!(
            session.ensure_idle(&mut rpc, &turn).await.unwrap_err(),
            "Codex is already running a turn in this session."
        );
    };
    tokio::join!(app_server, adapter);
}

// Exercise the same driver prompt/opened path as the dispatcher without starting Codex.
type TestRpc = Rpc<ReadHalf<DuplexStream>, WriteHalf<DuplexStream>>;
type TestBridge = Codex<ReadHalf<DuplexStream>, WriteHalf<DuplexStream>>;

struct FakeServer {
    reader: BufReader<ReadHalf<DuplexStream>>,
    writer: WriteHalf<DuplexStream>,
}

fn fake_server() -> (TestRpc, FakeServer, Context) {
    let (client, server) = duplex(PIPE);
    let (incoming, outgoing) = split(client);
    let (reader, writer) = split(server);
    (
        Rpc::new(incoming, outgoing),
        FakeServer {
            reader: BufReader::new(reader),
            writer,
        },
        Context {
            cwd: std::env::current_dir().unwrap(),
            options: Default::default(),
            io: Default::default(),
            session_id: None,
            codex: Default::default(),
        },
    )
}

impl FakeServer {
    async fn request(&mut self, method: &str) -> Value {
        let request = read(&mut self.reader).await;
        assert_eq!(request["method"], method);
        request
    }

    async fn respond(&mut self, request: &Value, result: Value) {
        write(
            &mut self.writer,
            json!({"id": request["id"], "result": result}),
        )
        .await;
    }

    async fn notify(&mut self, notice: Value) {
        write(&mut self.writer, notice).await;
    }

    async fn open(&mut self, cwd: &Path, saved_name: Option<&str>) {
        let method = if let Some(name) = saved_name {
            let read = self.request("thread/read").await;
            self.respond(
                &read,
                json!({"thread": {"id": "thread", "cwd": cwd, "name": name}}),
            )
            .await;
            "thread/resume"
        } else {
            "thread/start"
        };
        let profiles = self.request("permissionProfile/list").await;
        self.respond(&profiles, json!({"data": []})).await;
        let open = self.request(method).await;
        self.respond(
            &open,
            json!({"thread": {"id": "thread"}, "model": "fixture-model"}),
        )
        .await;
        let catalog = self.request("model/list").await;
        self.respond(&catalog, json!({"data": []})).await;
    }

    async fn finish(&mut self, id: &str) {
        self.notify(event(
            "turn/completed",
            id,
            json!({"turn": {"id": id, "status": "completed", "items": []}}),
        ))
        .await;
    }
}

async fn bridge(mut rpc: TestRpc, context: &Context, resume: Option<&str>) -> TestBridge {
    let session = Session::open(&mut rpc, context, resume).await.unwrap();
    Codex {
        rpc: Some(rpc),
        session,
    }
}

fn text_blocks(text: &str) -> Vec<Value> {
    vec![json!({"type": "text", "text": text})]
}

async fn update(frames: &mut Frames) -> Value {
    let reply = acp(frames).await;
    assert_eq!(reply["method"], "session/update");
    assert_eq!(reply["params"]["sessionId"], "thread");
    reply["params"]["update"].clone()
}

async fn answer(frames: &mut Frames) -> String {
    let reply = update(frames).await;
    assert_eq!(reply["sessionUpdate"], "agent_message_chunk");
    assert_eq!(reply["content"]["type"], "text");
    reply["content"]["text"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn advertises_commands_and_first_skill_after_open_with_saved_title() {
    for skills_available in [true, false] {
        let (rpc, mut server, context) = fake_server();
        let (turn, mut frames) = turn();
        let notifier = Notifier {
            session_id: "thread".into(),
            output: turn.output.clone(),
        };
        let app = async {
            server.open(context.cwd(), Some("Saved\n  title")).await;
            let skills = server.request("skills/list").await;
            assert_eq!(skills["params"], json!({"cwds": [context.cwd()]}));
            if skills_available {
                server.respond(&skills, json!({"data": [
                    {"skills": [
                        {"name": "build", "description": "Full", "shortDescription": "Short"},
                        {"name": "plain"},
                    ]},
                    {"skills": [{"name": "build", "description": "Ignored duplicate"}]},
                ]})).await;
            } else {
                server.notify(json!({"id": skills["id"], "error": {"code": -32601, "message": "not found"}})).await;
            }
        };
        let adapter = async {
            let mut driver = bridge(rpc, &context, Some("thread")).await;
            driver.notify_opened(&notifier).await.unwrap();
        };
        tokio::join!(app, adapter);
        let advertised = update(&mut frames).await;
        assert_eq!(advertised["sessionUpdate"], "available_commands_update");
        let commands = advertised["availableCommands"].as_array().unwrap();
        let names: Vec<_> = commands
            .iter()
            .map(|cmd| cmd["name"].as_str().unwrap())
            .collect();
        let mut expected = vec![
            "mcp",
            "skills",
            "status",
            "review",
            "review-branch",
            "review-commit",
            "compact",
            "rename",
        ];
        if skills_available {
            expected.extend(["$build", "$plain"]);
            assert_eq!(
                commands[8],
                json!({"name": "$build", "description": "Short", "input": null})
            );
            assert_eq!(
                commands[9],
                json!({"name": "$plain", "description": "plain", "input": null})
            );
        }
        assert_eq!(names, expected);
        assert_eq!(commands[4]["input"], json!({"hint": "branch name"}));
        assert_eq!(commands[6]["input"], Value::Null);
        assert_eq!(
            update(&mut frames).await,
            json!({"sessionUpdate": "session_info_update", "title": "Saved title"})
        );
    }
}

fn usage_notice(thread: &str, used: usize, total: usize, size: i64) -> Value {
    json!({"method": "thread/tokenUsage/updated", "params": {
        "threadId": thread, "tokenUsage": {"last": {"totalTokens": used},
            "total": {"totalTokens": total}, "modelContextWindow": size},
    }})
}

fn name_notice(thread: &str, name: Option<&str>) -> Value {
    json!({"method": "thread/name/updated", "params": {"threadId": thread, "threadName": name}})
}

#[tokio::test]
async fn unknown_slashes_pass_through_and_status_reads_session_metadata() {
    let (rpc, mut server, context) = fake_server();
    let (turn, mut frames) = turn();
    let long_title = format!("   A\n\t  Second {}   ", "界".repeat(300));
    let app = async {
        server.open(context.cwd(), None).await;
        for text in ["  /foo leave  as is  ", "/", "/$build", "$build"] {
            let start = server.request("turn/start").await;
            assert_eq!(
                start["params"]["input"],
                json!([{"type": "text", "text": text, "text_elements": []}])
            );
            if text.contains("foo") {
                server.notify(usage_notice("unrelated", 5, 12, 15)).await;
                server.notify(usage_notice("thread", 5, 12, 0)).await;
                server.notify(usage_notice("thread", 25, 52, 100)).await;
                server.notify(name_notice("unrelated", Some("Wrong"))).await;
                server.notify(name_notice("thread", None)).await;
                server
                    .notify(name_notice("thread", Some(&long_title)))
                    .await;
            }
            server
                .respond(&start, json!({"turn": {"id": "live"}}))
                .await;
            server.finish("live").await;
        }
        let account = server.request("account/read").await;
        assert_eq!(account["params"], json!({"refreshToken": false}));
        server
            .respond(&account, json!({"account": {"type": "apiKey"}}))
            .await;
        let limits = server.request("account/rateLimits/read").await;
        server
            .respond(
                &limits,
                json!({"rateLimits": {"primary": {"usedPercent": 25, "windowDurationMins": 300}}}),
            )
            .await;
    };
    let adapter = async {
        let mut driver = bridge(rpc, &context, None).await;
        for text in ["  /foo leave  as is  ", "/", "/$build", "$build"] {
            assert_eq!(
                driver.dispatch(text_blocks(text), &turn).await.unwrap(),
                "end_turn"
            );
        }
        assert_eq!(
            driver
                .dispatch(text_blocks(" \t/StAtUs\n"), &turn)
                .await
                .unwrap(),
            "end_turn"
        );
    };
    tokio::join!(app, adapter);
    assert_eq!(
        update(&mut frames).await,
        json!({"sessionUpdate": "usage_update", "used": 25, "size": 100})
    );
    let name = update(&mut frames).await;
    assert_eq!(name["sessionUpdate"], "session_info_update");
    assert_eq!(name["title"], format!("A Second {}…", "界".repeat(246)));
    let text = answer(&mut frames).await;
    for line in [
        "**Model:** fixture-model",
        "**Approval:** on-request",
        "**Sandbox:** workspace-write",
        "**Account:** API key configured",
        "**Session:** `thread`",
        "**Token usage:** 52 total",
        "**Context window:** 25% used (25 used / 100)",
        "**codex 5h limit:** 75% left",
    ] {
        assert!(text.contains(line), "{line} missing from {text}");
    }
    assert!(text.contains(&format!(
        "**Directory:** {}",
        crate::platform::path_text(context.cwd())
    )));
    assert!(frames.try_recv().is_err());
}

#[tokio::test]
async fn renames_the_thread_and_confirms_with_or_without_a_name_echo() {
    let (rpc, mut server, context) = fake_server();
    let (turn, mut frames) = turn();
    let app = async {
        server.open(context.cwd(), None).await;
        for (name, echo) in [("New   name", false), ("Another name", true)] {
            let rename = server.request("thread/name/set").await;
            assert_eq!(
                rename["params"],
                json!({"threadId": "thread", "name": name})
            );
            if echo {
                server.notify(name_notice("thread", Some(name))).await;
                // Non-turn RPC waits must route usage and title notifications too.
                server.notify(usage_notice("thread", 18, 100, 500)).await;
            }
            server.respond(&rename, json!({})).await;
        }
    };
    let adapter = async {
        let mut driver = bridge(rpc, &context, None).await;
        for text in [
            "/ReNaMe New   name ",
            "/rename Another name",
            "/review-branch  ",
        ] {
            assert_eq!(
                driver.dispatch(text_blocks(text), &turn).await.unwrap(),
                "end_turn"
            );
        }
    };
    tokio::join!(app, adapter);
    assert_eq!(
        update(&mut frames).await,
        json!({"sessionUpdate": "session_info_update", "title": "New name"})
    );
    assert_eq!(answer(&mut frames).await, "Session renamed to New name.");
    assert_eq!(
        update(&mut frames).await,
        json!({"sessionUpdate": "session_info_update", "title": "Another name"})
    );
    assert_eq!(
        update(&mut frames).await,
        json!({"sessionUpdate": "usage_update", "used": 18, "size": 500})
    );
    assert_eq!(
        answer(&mut frames).await,
        "Session renamed to Another name."
    );
    assert_eq!(
        answer(&mut frames).await,
        r#"Command "/review-branch" requires branch name."#
    );
    assert!(frames.try_recv().is_err());
}

#[tokio::test]
async fn compact_streams_progress_and_waits_for_its_own_completed_turn() {
    let (rpc, mut server, context) = fake_server();
    let (turn, mut frames) = turn();
    let (verified, wait_for_progress) = tokio::sync::oneshot::channel();
    let app = async {
        server.open(context.cwd(), None).await;
        let compact = server.request("thread/compact/start").await;
        assert_eq!(compact["params"], json!({"threadId": "thread"}));
        server.finish("stale").await;
        server
            .notify(event(
                "turn/started",
                "compact",
                json!({"turn": {"id": "compact"}}),
            ))
            .await;
        let item = json!({"item": {"id": "compact-item", "type": "contextCompaction"}});
        server
            .notify(event("item/started", "compact", item.clone()))
            .await;
        server.respond(&compact, json!({})).await;
        server
            .notify(event("item/completed", "compact", item))
            .await;
        server.finish("other").await;
        server.notify(usage_notice("thread", 10, 350, 400)).await;
        wait_for_progress.await.unwrap();
        server.finish("compact").await;
    };
    let adapter = async {
        let mut driver = bridge(rpc, &context, None).await;
        let mut prompt = std::pin::pin!(driver.dispatch(text_blocks("/compact"), &turn));
        let progress = async {
            let started = update(&mut frames).await;
            assert_eq!(started["sessionUpdate"], "tool_call");
            assert_eq!(started["status"], "in_progress");
            let completed = update(&mut frames).await;
            assert_eq!(completed["sessionUpdate"], "tool_call_update");
            assert_eq!(completed["status"], "completed");
            assert_eq!(update(&mut frames).await["sessionUpdate"], "usage_update");
        };
        tokio::select! {
            result = &mut prompt => panic!("Compaction finished before its turn/completed: {result:?}"),
            () = progress => {},
        }
        verified.send(()).unwrap();
        assert_eq!(prompt.await.unwrap(), "end_turn");
    };
    tokio::join!(app, adapter);
    assert_eq!(answer(&mut frames).await, "Context compacted.");
}

#[tokio::test]
async fn review_targets_start_inline_and_publish_the_same_streamed_answer_as_a_turn() {
    let (rpc, mut server, context) = fake_server();
    let (turn, mut frames) = turn();
    let app = async {
        server.open(context.cwd(), None).await;
        for (target, streaming) in [
            (json!({"type": "uncommittedChanges"}), true),
            (
                json!({"type": "custom", "instructions": "Check line 2"}),
                false,
            ),
            (json!({"type": "baseBranch", "branch": "main"}), false),
            (
                json!({"type": "commit", "sha": "abc123", "title": null}),
                false,
            ),
        ] {
            let review = server.request("review/start").await;
            assert_eq!(
                review["params"],
                json!({"threadId": "thread", "delivery": "inline", "target": target})
            );
            if streaming {
                server
                    .notify(event(
                        "item/agentMessage/delta",
                        "review",
                        json!({"itemId": "answer", "delta": "Review "}),
                    ))
                    .await;
            }
            server
                .respond(
                    &review,
                    json!({"turn": {"id": "review"}, "reviewThreadId": "thread"}),
                )
                .await;
            if streaming {
                server
                    .notify(event(
                        "item/completed",
                        "review",
                        json!({"item": {
                            "id": "answer", "type": "agentMessage", "text": "Review result",
                        }}),
                    ))
                    .await;
            }
            server.finish("review").await;
        }
    };
    let adapter = async {
        let mut driver = bridge(rpc, &context, None).await;
        for command in [
            "/review",
            "/review Check line 2",
            "/review-branch main",
            "/review-commit abc123",
        ] {
            assert_eq!(
                driver.dispatch(text_blocks(command), &turn).await.unwrap(),
                "end_turn"
            );
        }
    };
    tokio::join!(app, adapter);
    assert_eq!(answer(&mut frames).await, "Review ");
    assert_eq!(answer(&mut frames).await, "result");
    for _ in 0..3 {
        assert_eq!(answer(&mut frames).await, "Review completed.");
    }
    assert!(frames.try_recv().is_err());
}

#[tokio::test]
async fn skills_and_mcp_are_local_read_only_commands_with_paged_status() {
    let (rpc, mut server, context) = fake_server();
    let (turn, mut frames) = turn();
    let app = async {
        server.open(context.cwd(), None).await;
        let list = server.request("skills/list").await;
        assert_eq!(list["params"], json!({"cwds": [context.cwd()]}));
        server.respond(&list, json!({"data": [{"skills": [{"name": "build", "description": "Build the project"}]}]})).await;
        let mcp = server.request("mcpServerStatus/list").await;
        assert_eq!(mcp["params"]["threadId"], "thread");
        assert_eq!(mcp["params"]["cursor"], Value::Null);
        server.respond(&mcp, json!({"data": [{"name": "tools", "runtimeStatus": "connected", "tools": {"read": {}}}], "nextCursor": "next"})).await;
        let mcp = server.request("mcpServerStatus/list").await;
        assert_eq!(mcp["params"]["cursor"], "next");
        server.respond(&mcp, json!({"data": [{"name": "other", "runtimeStatus": "authenticationRequired"}], "nextCursor": null})).await;
    };
    let adapter = async {
        let mut driver = bridge(rpc, &context, None).await;
        for command in ["/skills", "/mcp", "/mcp reconnect"] {
            assert_eq!(
                driver.dispatch(text_blocks(command), &turn).await.unwrap(),
                "end_turn"
            );
        }
    };
    tokio::join!(app, adapter);
    assert_eq!(
        answer(&mut frames).await,
        "Available skills:\n- build: Build the project"
    );
    let text = answer(&mut frames).await;
    assert!(text.contains("**MCP servers:** 2"));
    assert!(text.contains("- `tools`: 1 tool"));
    assert!(text.contains("- `other`: not signed in"));
    assert_eq!(
        answer(&mut frames).await,
        "Reconnecting MCP servers is not available here."
    );
}
