//! A fake Codex control socket, owned by the same executable the test admits as `codex`.
//! The terminal thread is not available from a second standalone app-server or ACP executable.

use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

use serde_json::{Value, json};
use socket2::{Domain, SockAddr, Socket, Type};
use tungstenite::{Message, WebSocket, accept};

use crate::observe::observe;

pub(super) fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let home = PathBuf::from(std::env::var_os("CODEX_HOME").ok_or("missing fake Codex home")?);
    let terminal: Value =
        serde_json::from_slice(&std::fs::read(home.join("terminal-session.json"))?)?;
    let address = SockAddr::unix(
        home.join("app-server-control")
            .join("app-server-control.sock"),
    )?;
    let listener = Socket::new(Domain::UNIX, Type::STREAM, None)?;
    listener.bind(&address)?;
    // The scenario has one client and connects sequentially.
    listener.listen(1)?;
    println!("ready");
    io::stdout().flush()?;
    loop {
        let (stream, _) = listener.accept()?;
        if let Ok(socket) = accept(stream) {
            respond(socket, &home, &terminal)?;
        }
    }
}

fn respond(
    mut socket: WebSocket<Socket>,
    home: &Path,
    terminal: &Value,
) -> Result<(), Box<dyn std::error::Error>> {
    let cwd = &terminal["cwd"];
    let thread = &terminal["id"];
    observe("codex-shared-connect", json!(thread))?;
    while let Ok(message) = socket.read() {
        let Message::Text(text) = message else {
            continue;
        };
        let request: Value = serde_json::from_str(&text)?;
        let params = &request["params"];
        let method = request["method"]
            .as_str()
            .ok_or("unexpected reply to the daemon")?;
        let result = match method {
            "initialize" => json!({ "userAgent": "codex_fixture/0.169.0", "codexHome": home }),
            "initialized" => continue,
            "thread/list" => {
                observe("codex-list", params.clone())?;
                let different = home.join("not-this-workspace");
                if params["cursor"] == "older-saved-page" {
                    json!({"data":[{"id":"another-saved-thread", "cwd":cwd, "name":"A different terminal session"}]})
                } else {
                    json!({"data":[
                        {"id":thread, "cwd":cwd, "name":terminal["title"], "updatedAt":1_700_000_000},
                        {"id":"outside", "cwd":different, "name":"Not in this workspace"},
                    ], "nextCursor":"older-saved-page"})
                }
            }
            "thread/read" | "thread/resume" => {
                if &params["threadId"] != thread {
                    return Err("Codex did not attach to the terminal's existing thread".into());
                }
                if method == "thread/resume" {
                    observe("codex-attach", params["threadId"].clone())?;
                }
                json!({"thread":{"id":thread, "cwd":cwd, "historyMode":"paginated", "status":{"type":"idle"}}, "model":"fixture-codex"})
            }
            "thread/items/list" => {
                observe("codex-history", params["threadId"].clone())?;
                json!({"data":[
                    {"item":{"type":"agentMessage", "id":"saved-reply", "text":terminal["reply"]}},
                    {"item":{"type":"userMessage", "content":[{"type":"text", "text":terminal["question"]}]}},
                ]})
            }
            "model/list" => json!({"data":[]}),
            "turn/start" => {
                if &params["threadId"] != thread {
                    return Err("turn/start must continue the terminal's existing thread".into());
                }
                observe("codex-turn", params["threadId"].clone())?;
                socket.send(Message::Text(
                    json!({"id":request["id"], "result":{"turn":{"id":"live"}}})
                        .to_string()
                        .into(),
                ))?;
                socket.send(Message::Text(json!({"method":"item/agentMessage/delta", "params":{
                    "threadId":thread, "turnId":"live", "itemId":"continued", "delta":terminal["continuation"],
                }}).to_string().into()))?;
                socket.send(Message::Text(
                    json!({"method":"turn/completed", "params":{
                        "threadId":thread, "turn":{"id":"live", "status":"completed", "items":[]},
                    }})
                    .to_string()
                    .into(),
                ))?;
                continue;
            }
            other => return Err(format!("unexpected Codex app-server request {other}").into()),
        };
        socket.send(Message::Text(
            json!({"id":request["id"], "result":result})
                .to_string()
                .into(),
        ))?;
    }
    Ok(())
}
