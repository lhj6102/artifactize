//! A native Pi RPC peer that loads the supplied extension entry and uses real stdio MCP.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use serde_json::{Value, json};

use super::{PluginPeer, Result, exit_with_fixture, receive, record, send, skill_loader};

pub fn rpc(args: &[OsString], paths: OsString) -> Result<()> {
    let observations = PathBuf::from(paths);
    let mut observations_file = fs::File::options()
        .append(true)
        .create(true)
        .open(&observations)?;
    exit_with_fixture(&observations);
    let config = PathBuf::from(std::env::var_os("PI_CODING_AGENT_DIR").ok_or("Missing Pi config")?);
    let (servers, notifications) = match args {
        [mode, rpc] if mode == "--mode" && rpc == "rpc" => (Vec::new(), Vec::new()),
        [mode, rpc, extension, path]
            if mode == "--mode" && rpc == "rpc" && extension == "--extension" =>
        {
            let node = std::env::var_os("CHAT_FIXTURE_NODE")
                .ok_or("Missing JavaScript engine for Pi extension")?;
            let host = config.join("pi_extension.mjs");
            let mcp = if config.join("old-pi-fixture").is_file() {
                "unavailable"
            } else {
                "available"
            };
            let result = Command::new(node).arg(host).arg(path).arg(mcp).output()?;
            if !result.status.success() {
                return Err(format!(
                    "Pi's extension host could not load the JavaScript: {}",
                    String::from_utf8_lossy(&result.stderr)
                )
                .into());
            }
            let outcome: Value = serde_json::from_slice(&result.stdout)?;
            (
                serde_json::from_value::<Vec<(String, Value)>>(outcome["servers"].clone())?,
                serde_json::from_value::<Vec<String>>(outcome["notifications"].clone())?,
            )
        }
        _ => return Err("Expected Pi RPC, with at most one ephemeral extension".into()),
    };
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    for message in notifications {
        send(
            &mut output,
            json!({"type":"extension_ui_request", "id":"mcp-fixture",
            "method":"notify", "message":message}),
        )?;
    }
    let model = json!({"provider":"fixture", "id":"local-model"});
    while let Some(request) = receive(&mut input)? {
        let command = request["type"].as_str().ok_or("Expected native Pi RPC")?;
        let data = match command {
            "get_state" => json!({"sessionId":"fixture-pi", "model":model, "thinkingLevel":"off"}),
            "get_available_models" => json!({"models":[model]}),
            "get_available_thinking_levels" => json!({"levels":["off"]}),
            "get_commands" => json!({"commands":[]}),
            "get_session_stats" => json!({}),
            "prompt" => Value::Null,
            _ => return Err(format!("Unexpected Pi RPC command: {command}").into()),
        };
        send(
            &mut output,
            json!({"type":"response", "command":command, "id":request["id"],
            "success":true, "data":data}),
        )?;
        if command == "prompt" {
            record(&mut observations_file, json!({"role":"pi-prompt"}))?;
            let mut task_result = None;
            let mut skill_result = None;
            for (name, config) in servers
                .iter()
                .filter(|(_, config)| config["exposure"] == "direct")
            {
                let (mut peer, tools) = PluginPeer::discover(config)?;
                for tool in &tools {
                    if tool["description"] == "Fixture Task" {
                        let result = peer.call(&tool["name"], json!({}))?;
                        fs::write(
                            observations.with_extension("pi-relay"),
                            serde_json::to_vec(config)?,
                        )?;
                        record(
                            &mut observations_file,
                            json!({"role":"pi-plugin-result", "server":name, "text":result}),
                        )?;
                        task_result = Some(result);
                    } else if skill_loader(&tool["inputSchema"]) {
                        let result = peer.call(
                            &tool["name"],
                            json!({"plugin":"fixture", "skill":"pi-checkout"}),
                        )?;
                        record(
                            &mut observations_file,
                            json!({"role":"pi-skill-result", "server":name, "text":result}),
                        )?;
                        skill_result = Some(result);
                    }
                }
            }
            let result = format!(
                "{}; {}",
                task_result.ok_or("Pi did not discover its configured tool")?,
                skill_result.ok_or("Pi did not discover its configured skill reader")?
            );
            send(
                &mut output,
                json!({"type":"message_update", "assistantMessageEvent":{
                "type":"text_delta", "delta":result}}),
            )?;
            send(
                &mut output,
                json!({"type":"agent_end", "messages":[{"role":"assistant",
                "content":[{"type":"text", "text":result}], "stopReason":"stop"}]}),
            )?;
            send(&mut output, json!({"type":"agent_settled"}))?;
        }
    }
    Ok(())
}

pub fn assert_retired(registration: &Path) -> Result<()> {
    let config = serde_json::from_slice(&fs::read(registration)?)?;
    if PluginPeer::discover(&config).is_ok() {
        return Err(
            "MCP Initialize and List Tools still work on the completed turn's relay".into(),
        );
    }
    Ok(())
}
