//! A native Pi RPC peer that loads the supplied extension entry and uses real stdio MCP.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use super::{PluginPeer, Result, receive, record, send};

pub fn rpc(args: &[OsString], paths: OsString) -> Result<()> {
    let observations = PathBuf::from(paths);
    let mut observations_file = fs::File::options()
        .append(true)
        .create(true)
        .open(&observations)?;
    let workspace = std::env::current_dir()?;
    let config = PathBuf::from(std::env::var_os("PI_CODING_AGENT_DIR").ok_or("Missing Pi config")?);
    let servers: Vec<(String, Value)> = match args {
        [mode, rpc] if mode == "--mode" && rpc == "rpc" => Vec::new(),
        [mode, rpc, extension, path]
            if mode == "--mode" && rpc == "rpc" && extension == "--extension" =>
        {
            let path = PathBuf::from(path).canonicalize()?;
            if path.starts_with(workspace.canonicalize()?)
                || path.starts_with(config.canonicalize()?)
            {
                return Err(
                    "Pi received extension code from the workspace or its own configuration".into(),
                );
            }
            record(
                &mut observations_file,
                json!({"role":"pi-extension", "path":path}),
            )?;
            let source = fs::read_to_string(path)?;
            let literal = source
                .lines()
                .find_map(|line| line.split_once("JSON.parse(")?.1.strip_suffix(");"))
                .ok_or("No extension entries")?;
            serde_json::from_str(&serde_json::from_str::<String>(literal)?)?
        }
        _ => return Err("Expected Pi RPC, with at most one ephemeral extension".into()),
    };
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    if !servers.is_empty() && !config.join("old-pi-fixture").exists() {
        send(
            &mut output,
            json!({"type":"extension_ui_request", "id":"mcp-fixture",
            "method":"notify", "message":"Artifactize Chat MCP relays registered"}),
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
            let (name, config) = servers
                .iter()
                .find(|(_, config)| config["exposure"] == "direct")
                .ok_or("Pi has no directly exposed Chat plugins")?;
            let (mut peer, tools) = PluginPeer::discover(config)?;
            let tool = tools
                .iter()
                .find(|tool| tool["description"] == "Fixture Task")
                .ok_or("Pi did not discover the fixture tool")?;
            let result = peer.call(&tool["name"], json!({}))?;
            // Preserve the actual registration used for a successful call. The parent reuses
            // it over standard MCP stdio after the turn, with no knowledge of relay internals.
            fs::write(
                observations.with_extension("pi-relay"),
                serde_json::to_vec(config)?,
            )?;
            record(
                &mut observations_file,
                json!({"role":"pi-plugin-result", "server":name, "text":result}),
            )?;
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
