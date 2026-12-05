//! Native wire fixtures: neither CLI implements ACP, so the bridge must translate.

use std::{
    io::{BufRead, Write},
    path::PathBuf,
    process::Command,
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

// Unix mode bits are checked while the CLI has the file. Windows uses DACLs, not mode bits.
#[cfg(unix)]
fn assert_private_extension(path: &std::path::Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    for path in [path, path.parent().ok_or("the extension has no directory")?] {
        if path.metadata()?.permissions().mode() & 0o077 != 0 {
            return Err("Pi's extension is accessible to other OS users".into());
        }
    }
    Ok(())
}

#[cfg(windows)]
fn assert_private_extension(path: &std::path::Path) -> Result<()> {
    let root = PathBuf::from(std::env::var_os("SystemRoot").ok_or("missing system path")?);
    let executable = root.join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let script = r#"
        $ErrorActionPreference = 'Stop'
        $entry = Get-Item -LiteralPath $env:CONTRACT_CHECK_ACL
        foreach ($path in @($entry.FullName, $entry.DirectoryName)) {
            $acl = Get-Acl -LiteralPath $path
            $owner = $acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value
            $allowed = @($acl.GetAccessRules($true, $true, [System.Security.Principal.SecurityIdentifier]) | Where-Object { $_.AccessControlType -eq 'Allow' })
            if ($allowed.Count -eq 0 -or ($allowed | Where-Object { $_.IdentityReference.Value -ne $owner })) {
                throw 'The file or directory is accessible to an account other than its owner'
            }
        }
    "#;
    let output = Command::new(executable)
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("CONTRACT_CHECK_ACL", path)
        .output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
    }
    Ok(())
}

/// Execute the staged extension against the native registration interface, instead of
/// inferring a registration from string fragments in the file.
fn load_pi_extension(path: &std::path::Path) -> Result<Value> {
    let node = std::env::var_os("CONTRACT_FIXTURE_NODE").ok_or("missing Node fixture runtime")?;
    let fixture = r#"
        import {pathToFileURL} from 'node:url';
        const registrations = [];
        const {default: extension} = await import(pathToFileURL(process.argv[1]));
        extension({registerMcpServer(...fields) { registrations.push(fields); }, on() {}});
        console.log(JSON.stringify(registrations));
    "#;
    let output = Command::new(node)
        .args(["--input-type=module", "-e", fixture, "--"])
        .arg(path)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "could not load Pi's extension: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(serde_json::from_slice(&output.stdout)?)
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
        assert_private_extension(&path)?;
        let registrations = load_pi_extension(&path)?;
        let [registration] = registrations
            .as_array()
            .ok_or("invalid server list")?
            .as_slice()
        else {
            return Err("expected exactly one MCP registration".into());
        };
        let expected = std::env::current_dir()?
            .parent()
            .ok_or("workspace has no parent")?
            .join("tools")
            .join(format!("fixture-relay{}", std::env::consts::EXE_SUFFIX))
            .canonicalize()?;
        let command = registration[1]["command"]
            .as_str()
            .ok_or("missing MCP command")?;
        let args = &registration[1]["args"];
        let name = registration[0].as_str().ok_or("missing MCP server name")?;
        if !name.starts_with("workspace_tools_")
            || PathBuf::from(command).canonicalize()? != expected
            || args[0] != "fixture-relay-argument"
            || registration[1]["env"]["FIXTURE_RELAY_MARKER"] != "registered"
        {
            return Err("Pi got the wrong registration for the admitted MCP server".into());
        }
        observe("pi-mcp-extension", json!(path))?;
        if args[1] != "fixture-relay-without-builtin-mcp" {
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
