//! Native fixture process. It talks only standard ACP, MCP, or an SSH stand-in's argument vector.
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn main() -> Result<()> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    match arguments.first().and_then(|argument| argument.to_str()) {
        Some("agent") => agent(),
        Some("__serve") => launch_daemon(PathBuf::from(&arguments[1])),
        Some("mcp") => plugin(PathBuf::from(&arguments[1]), PathBuf::from(&arguments[2])),
        Some("-T") => ssh(&arguments),
        _ => Err("Unknown fixture mode".into()),
    }
}
fn send(out: &mut impl Write, value: Value) -> Result<()> {
    writeln!(out, "{value}")?;
    out.flush()?;
    Ok(())
}
fn receive(reader: &mut impl BufRead) -> Result<Option<Value>> {
    let mut bytes = String::new();
    if reader.read_line(&mut bytes)? == 0 {
        return Ok(None);
    }
    Ok(Some(serde_json::from_str(&bytes)?))
}
fn answer(out: &mut impl Write, request: &Value, result: Value) -> Result<()> {
    send(
        out,
        json!({"jsonrpc":"2.0", "id":request["id"], "result":result}),
    )
}
fn chunk(out: &mut impl Write, text: &str) -> Result<()> {
    send(
        out,
        json!({"jsonrpc":"2.0", "method":"session/update", "params": {"sessionId":"fixture", "update":{"sessionUpdate":"agent_message_chunk", "content":{"type":"text", "text":text}}}}),
    )
}
fn agent() -> Result<()> {
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    let mut servers = Vec::new();
    let cwd = std::env::current_dir()?;
    let observations =
        PathBuf::from(std::env::var_os("MOCK_OBSERVATIONS").ok_or("Missing observations")?);
    let mut observations = std::fs::File::options()
        .append(true)
        .create(true)
        .open(observations)?;
    writeln!(
        observations,
        "{}",
        json!({"role":"agent", "pid":std::process::id(), "cwd":cwd})
    )?;
    while let Some(request) = receive(&mut input)? {
        match request["method"].as_str() {
            Some("initialize") => answer(
                &mut output,
                &request,
                json!({"protocolVersion":1,"agentCapabilities":{"loadSession":true}}),
            )?,
            Some("session/new" | "session/load") => {
                servers = request["params"]["mcpServers"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                answer(&mut output, &request, json!({"sessionId":"fixture"}))?;
            }
            Some("session/prompt") => {
                let prompt = request["params"]["prompt"][0]["text"]
                    .as_str()
                    .unwrap_or_default();
                writeln!(
                    observations,
                    "{}",
                    json!({"role":"prompt", "text":prompt, "cwd":cwd})
                )?;
                chunk(&mut output, "begin. ")?;
                if prompt.ends_with("permission fixture") {
                    send(
                        &mut output,
                        json!({"jsonrpc":"2.0","id":"consent","method":"session/request_permission","params":{"sessionId":"fixture","toolCall":{"toolCallId":"change","title":"Change file","kind":"edit"},"options":[{"optionId":"yes","name":"Allow","kind":"allow_once"},{"optionId":"no","name":"Reject","kind":"reject_once"}]}}),
                    )?;
                    while let Some(response) = receive(&mut input)? {
                        if response["id"] == "consent" {
                            chunk(
                                &mut output,
                                response["result"]["outcome"]["outcome"]
                                    .as_str()
                                    .unwrap_or("unknown"),
                            )?;
                            break;
                        }
                        if response["method"] == "session/cancel" {
                            answer(&mut output, &request, json!({"stopReason":"cancelled"}))?;
                            continue;
                        }
                    }
                }
                if prompt.ends_with("plugin fixture") {
                    let server = servers.first().ok_or("MCP server descriptor missing")?;
                    let tool = call_plugin(server)?;
                    chunk(&mut output, &tool)?;
                }
                if let Some(secret) = std::env::var_os("FIXTURE_EXPLICIT") {
                    chunk(&mut output, &secret.to_string_lossy())?;
                }
                if std::env::var_os("OPENAI_API_KEY").is_some() {
                    chunk(&mut output, "UNEXPECTED_CREDENTIAL")?;
                }
                chunk(&mut output, "finish.")?;
                answer(&mut output, &request, json!({"stopReason":"end_turn"}))?;
            }
            _ => {}
        }
    }
    Ok(())
}
struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn call_plugin(server: &Value) -> Result<String> {
    let command = server["command"].as_str().ok_or("Missing executable")?;
    let args = server["args"]
        .as_array()
        .ok_or("Missing arguments")?
        .iter()
        .map(|part| part.as_str().expect("argument is text"));
    let mut child = Process(
        Command::new(command)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let mut out = child.0.stdin.take().unwrap();
    let mut input = BufReader::new(child.0.stdout.take().unwrap());
    send(
        &mut out,
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","clientInfo":{"name":"test-acp","version":"1"},"capabilities":{}}}),
    )?;
    if receive(&mut input)?
        .and_then(|reply| {
            reply["result"]["protocolVersion"]
                .as_str()
                .map(str::to_owned)
        })
        .is_none()
    {
        return Err("MCP initialize failed".into());
    }
    send(
        &mut out,
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    )?;
    send(
        &mut out,
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
    )?;
    let listed = receive(&mut input)?.ok_or("MCP list EOF")?;
    if listed["result"]["tools"][0]["name"] != "fixture_tool" {
        return Err("MCP list missing fixture tool".into());
    }
    send(
        &mut out,
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"fixture_tool","arguments":{}}}),
    )?;
    let reply = receive(&mut input)?.ok_or("MCP call EOF")?;
    Ok(reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or("missing tool result")
        .to_owned())
}
fn plugin(gate: PathBuf, observations: PathBuf) -> Result<()> {
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    let mut observations = std::fs::File::options()
        .append(true)
        .create(true)
        .open(observations)?;
    writeln!(
        observations,
        "{}",
        json!({"role":"plugin", "pid":std::process::id(), "cwd":std::env::current_dir()?, "leak":std::env::var_os("OPENAI_API_KEY").is_some()})
    )?;
    while let Some(request) = receive(&mut input)? {
        match request["method"].as_str() {
            Some("initialize") => {
                writeln!(
                    observations,
                    "{}",
                    json!({"role":"extension", "tasks":request["params"]["capabilities"]["extensions"]["io.modelcontextprotocol/tasks"].is_object()})
                )?;
                answer(
                    &mut output,
                    &request,
                    json!({"protocolVersion":"2025-11-25","serverInfo":{"name":"unrelated-test-plugin","version":"1"},"capabilities":{"tools":{},"extensions":{"io.modelcontextprotocol/tasks":{}}}}),
                )?;
            }
            Some("tools/list") => answer(
                &mut output,
                &request,
                json!({"tools":[{"name":"fixture_tool","description":"Fixture Task","inputSchema":{"type":"object"}}]}),
            )?,
            Some("tools/call") => {
                writeln!(observations, "{}", json!({"role":"admitted-task"}))?;
                answer(
                    &mut output,
                    &request,
                    json!({"resultType":"task","taskId":"durable-fixture","status":"working","createdAt":"2026-07-28T00:00:00Z","lastUpdatedAt":"2026-07-28T00:00:00Z","ttlMs":null,"pollIntervalMs":100,"_meta":{"links":[{"uri":"opaque:original/%2F?case=Yes#Here","label":"Open fixture"}]}}),
                )?;
            }
            Some("tasks/get") => {
                if request["params"]["taskId"] != "durable-fixture" {
                    return Err("MCP caller did not recover the original id".into());
                }
                let mut task = json!({"resultType":"complete","taskId":"durable-fixture","status":"working","createdAt":"2026-07-28T00:00:00Z","lastUpdatedAt":"2026-07-28T00:00:00Z","ttlMs":null,"pollIntervalMs":100});
                if gate.exists() {
                    task["status"] = json!("completed");
                    task["result"] = json!({"content":[{"type":"text","text":"durable tool result"},{"type":"resource_link","uri":"uninterpreted:final/%2f","name":"Result"}]});
                }
                answer(&mut output, &request, task)?;
            }
            _ => {}
        }
    }
    Ok(())
}
fn ssh(arguments: &[std::ffi::OsString]) -> Result<()> {
    let split = arguments
        .iter()
        .position(|argument| argument == "--")
        .ok_or("SSH options must end before the host")?;
    if arguments[split + 1..]
        != [
            "fixture-user@fixture-host",
            "artifactize-chat-daemon",
            "__relay",
        ]
    {
        return Err("Unexpected SSH destination or remote command".into());
    }
    let daemon = std::env::var_os("CHAT_FIXTURE_DAEMON").ok_or("Missing SSH fixture daemon")?;
    let exit = Command::new(daemon).arg("__relay").status()?;
    if exit.success() {
        Ok(())
    } else {
        Err("Remote relay failed".into())
    }
}

/// Own the actual daemon started automatically by a test client. Removing the fixture lease,
/// including on unwind, tears down both this process and its child.
fn launch_daemon(state: PathBuf) -> Result<()> {
    let executable = std::env::var_os("CHAT_FIXTURE_DAEMON").ok_or("Missing fixture daemon")?;
    let lease =
        PathBuf::from(std::env::var_os("CHAT_FIXTURE_LEASE").ok_or("Missing fixture lease")?);
    let mut child = Process(Command::new(executable).arg("__serve").arg(state).spawn()?);
    const CHECK: std::time::Duration = std::time::Duration::from_millis(20);
    while lease.is_file() {
        if let Some(status) = child.0.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err("Autostarted daemon failed".into())
            };
        }
        std::thread::sleep(CHECK);
    }
    Ok(())
}
