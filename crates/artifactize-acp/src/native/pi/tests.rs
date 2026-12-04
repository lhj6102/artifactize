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
    assert_eq!(updates[1]["title"], "printf hello");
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
fn session_discovery_checks_the_native_header_and_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let foreign = tempfile::tempdir().unwrap();
    let path = dir.path().join("record_foo.jsonl");
    let current = dir.path().join("record_new.jsonl");
    let current = current.to_str().unwrap();
    write_header(&path, "foo", foreign.path());
    assert!(store::find_session(current, "foo", workspace.path()).is_err());
    write_header(&path, "bar", workspace.path());
    assert!(store::find_session(current, "foo", workspace.path()).is_err());
    write_header(&path, "foo", workspace.path());
    assert_eq!(
        store::find_session(current, "foo", workspace.path()).unwrap(),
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
