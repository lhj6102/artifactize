//! Native wire fixtures: neither CLI implements ACP, so the bridge must translate.

use std::{
    io::{BufRead, Write},
    path::PathBuf,
};

use serde_json::{Value, json};

use super::observe;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub fn dispatch(args: &[String]) -> Option<Result<()>> {
    match std::env::var("CONTRACT_SAVED_AGENT").ok()?.as_str() {
        "claude" if args.iter().any(|arg| arg == "stream-json") => Some(claude(args)),
        "pi" if args.starts_with(&["--mode".into(), "rpc".into()]) => Some(pi(&args[2..])),
        _ => None,
    }
}

fn claude(args: &[String]) -> Result<()> {
    let value = |flag| {
        args.windows(2)
            .find_map(|pair| (pair[0] == flag).then_some(&pair[1]))
    };
    let from = value("--resume").ok_or("Claude never received its native resume flag")?;
    let selected = value("--session-id");
    let fork = args.iter().any(|arg| arg == "--fork-session");
    observe(
        "native-claude",
        json!({"from":from, "selected":selected, "fork":fork}),
    )?;
    for line in std::io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line?)?;
        match request["type"].as_str() {
            Some("control_request") => send(json!({"type":"control_response", "response":{
                "subtype":"success", "request_id":request["request_id"], "response":{
                    "models":[{"value":"fixture-model", "displayName":"Fixture model"}],
                    "model":"fixture-model"}
            }}))?,
            Some("user") => {
                observe(
                    "claude-native-prompt",
                    json!({"session":request["session_id"], "prompt":request["message"]["content"]}),
                )?;
                let id = selected.unwrap_or(from);
                send(
                    json!({"type":"assistant", "session_id":id, "message":{"content":[
                        {"type":"text", "text":"Answer from native Claude"}
                    ]}}),
                )?;
                send(
                    json!({"type":"result", "subtype":"success", "session_id":id,
                    "result":"Answer from native Claude", "is_error":false}),
                )?;
            }
            _ => return Err("expected native Claude wire, not ACP".into()),
        }
    }
    Ok(())
}

fn pi(args: &[String]) -> Result<()> {
    if let [flag, path] = args {
        if flag != "--extension" {
            return Err("Pi expected a native extension argument".into());
        }
        let path = PathBuf::from(path).canonicalize()?;
        if path.starts_with(std::env::current_dir()?.canonicalize()?) {
            return Err("Pi got executable extension code from the workspace".into());
        }
        let source = std::fs::read_to_string(&path)?;
        if !source.contains("pi.registerMcpServer") || !source.contains("fixture-relay-argument") {
            return Err("Pi got no native MCP registration for the admitted server".into());
        }
        observe("pi-mcp-extension", json!(path))?;
        if !source.contains("fixture-relay-without-builtin-mcp") {
            send(
                json!({"type":"extension_ui_request", "id":"pi-mcp-fixture", "method":"notify",
                "message":"Artifactize Chat MCP relays registered"}),
            )?;
        }
    } else if !args.is_empty() {
        return Err("Unexpected Pi native arguments".into());
    }
    let directory =
        PathBuf::from(std::env::var_os("CONTRACT_SAVED_STORE").ok_or("missing Pi store")?);
    let mut session_file = directory.join("2025-01-01T01-00-00-000Z_fresh.jsonl");
    let mut session_id = String::from("fresh");
    let model = json!({"provider":"fixture", "id":"saved-model", "name":"Fixture"});
    observe("native-pi", json!({"mode":"rpc"}))?;
    for line in std::io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line?)?;
        let command = request["type"]
            .as_str()
            .ok_or("expected native Pi RPC, not ACP")?;
        let data = match command {
            "get_state" => json!({"sessionFile":session_file, "sessionId":session_id,
                "model":model, "thinkingLevel":"off"}),
            "get_available_models" => json!({"models":[model]}),
            "get_available_thinking_levels" => json!({"levels":["off", "low"]}),
            "get_commands" => json!({"commands":[]}),
            "get_session_stats" => json!({}),
            "switch_session" => {
                let file =
                    PathBuf::from(request["sessionPath"].as_str().ok_or("no Pi sessionPath")?);
                // The installed CLI, not the bridge, switches sessions and serves their messages.
                let file = std::fs::File::open(&file)?;
                let mut lines = std::io::BufReader::new(file).lines();
                let header: Value = serde_json::from_str(&lines.next().ok_or("no Pi header")??)?;
                session_file = PathBuf::from(request["sessionPath"].as_str().unwrap());
                session_id = header["id"].as_str().ok_or("no Pi session id")?.to_owned();
                observe("pi-switch", json!({"path":session_file,"id":session_id}))?;
                json!({"cancelled":false})
            }
            "get_messages" => {
                observe("pi-get-messages", json!(session_id))?;
                let file = std::fs::File::open(&session_file)?;
                let messages = std::io::BufReader::new(file)
                    .lines()
                    .skip(1)
                    .map(|line| -> Result<_> { Ok(serde_json::from_str::<Value>(&line?)?) })
                    .filter_map(|entry| match entry {
                        Ok(entry) if entry["type"] == "message" => {
                            Some(Ok(entry["message"].clone()))
                        }
                        Ok(_) => None,
                        Err(error) => Some(Err(error)),
                    })
                    .collect::<Result<Vec<_>>>()?;
                json!({"messages":messages})
            }
            "prompt" => Value::Null,
            _ => return Err(format!("unexpected Pi native request: {request}").into()),
        };
        send(
            json!({"type":"response", "command":command,"id":request["id"],"success":true,"data":data}),
        )?;
        if command == "prompt" {
            observe(
                "pi-native-prompt",
                json!({"session":session_id,"prompt":request["message"],"images":request["images"]}),
            )?;
            send(json!({"type":"message_update", "assistantMessageEvent":{
                "type":"text_delta", "delta":"Answer from saved Pi"
            }}))?;
            send(json!({"type":"agent_end", "messages":[
                {"role":"assistant", "content":[{"type":"text", "text":"Answer from saved Pi"}], "stopReason":"stop"}
            ]}))?;
            send(json!({"type":"agent_settled"}))?;
        }
    }
    Ok(())
}

fn send(value: Value) -> Result<()> {
    println!("{value}");
    std::io::stdout().flush()?;
    Ok(())
}
