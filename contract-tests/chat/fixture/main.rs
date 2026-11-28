//! Native fixture process. It talks only standard ACP, MCP, or an SSH stand-in's argument vector.
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn main() -> Result<()> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    match arguments.first().and_then(|argument| argument.to_str()) {
        Some("agent") => agent(),
        Some("__serve") => launch_daemon(PathBuf::from(&arguments[1])),
        Some("mcp") => plugin(
            PathBuf::from(&arguments[1]),
            PathBuf::from(&arguments[2]),
            arguments[3].to_str().ok_or("Missing plugin label")?,
        ),
        Some("self-probe") => platform::self_probe(&PathBuf::from(&arguments[1])),
        Some("peer") => platform::probe(&PathBuf::from(&arguments[1])),
        _ => ssh(&arguments),
    }
}
mod platform;

fn record(file: &mut std::fs::File, data: Value) -> Result<()> {
    file.write_all(format!("{data}\n").as_bytes())?;
    Ok(())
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
    record(
        &mut observations,
        json!({
            "role":"agent", "pid":std::process::id(), "cwd":cwd,
            "authorized":std::env::var_os("FIXTURE_EXPLICIT").is_some(),
            "ambient":std::env::var_os("OPENAI_API_KEY").is_some(),
            "plugin_only":std::env::var_os("ANTHROPIC_API_KEY").is_some(),
            "direct_only":std::env::var_os("GEMINI_API_KEY").is_some(),
            "grantsMatch":grants_match("FIXTURE_EXPLICIT", Some("contract-agent-only-af7832bd")),
        }),
    )?;
    'requests: while let Some(request) = receive(&mut input)? {
        // Also observe replies which arrive after the first response settled the prompt.
        if permission_reply(&request, &mut observations)? {
            continue;
        }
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
                record(
                    &mut observations,
                    json!({"role":"prompt", "text":prompt, "cwd":cwd}),
                )?;
                if prompt.ends_with("fail fixture") {
                    send(
                        &mut output,
                        json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32603,"message":"intentional fixture failure"}}),
                    )?;
                    continue;
                }
                chunk(&mut output, "begin. ")?;
                if prompt.ends_with("permission fixture") {
                    send(
                        &mut output,
                        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":{"sessionUpdate":"plan","entries":[{"content":"Fixture plan step","priority":"medium","status":"pending"}]}}}),
                    )?;
                    send(
                        &mut output,
                        json!({"jsonrpc":"2.0","id":"consent","method":"session/request_permission","params":{"sessionId":"fixture","toolCall":{"toolCallId":"change","title":"Change file","kind":"edit"},"options":[{"optionId":"yes","name":"Allow","kind":"allow_once"},{"optionId":"no","name":"Reject","kind":"reject_once"}]}}),
                    )?;
                    while let Some(response) = receive(&mut input)? {
                        if permission_reply(&response, &mut observations)? {
                            let outcome = &response["result"]["outcome"];
                            if let Some(option) = outcome["optionId"].as_str() {
                                chunk(&mut output, &format!("chosen {option}. "))?;
                                let text = std::fs::read_to_string(cwd.join("workspace-marker"))
                                    .unwrap_or_default();
                                record(
                                    &mut observations,
                                    json!({"role":"workspace-action","text":text}),
                                )?;
                            }
                            if outcome["outcome"] == "cancelled" {
                                answer(&mut output, &request, json!({"stopReason":"cancelled"}))?;
                                continue 'requests;
                            }
                            break;
                        }
                        if response["method"] == "session/cancel" {
                            record(&mut observations, json!({"role":"cancel"}))?;
                            answer(&mut output, &request, json!({"stopReason":"cancelled"}))?;
                        }
                    }
                }
                if prompt.ends_with("plugin fixture") {
                    if servers.is_empty() {
                        return Err("MCP server descriptor missing".into());
                    }
                    if let Some(loader) = servers
                        .iter()
                        .find(|server| server["name"] == "chat-skills")
                    {
                        for plugin in servers
                            .iter()
                            .filter_map(|server| server["name"].as_str())
                            .filter(|name| *name != "chat-skills")
                        {
                            let skill = format!("{plugin}-skill");
                            let loaded = call_plugin(
                                loader,
                                "load_skill",
                                json!({"plugin":plugin,"skill":skill}),
                            )?;
                            record(
                                &mut observations,
                                json!({"role":"skill-result","plugin":plugin,"body":loaded}),
                            )?;
                        }
                    }
                    for server in servers
                        .iter()
                        .filter(|server| server["name"] != "chat-skills")
                    {
                        let tool = match call_plugin(server, "fixture_tool", json!({})) {
                            Ok(tool) => tool,
                            Err(error) => {
                                record(
                                    &mut observations,
                                    json!({"role":"plugin-error", "name":server["name"], "error":error.to_string()}),
                                )?;
                                return Err(error);
                            }
                        };
                        record(
                            &mut observations,
                            json!({"role":"plugin-result", "has_result":tool.contains("durable tool result")}),
                        )?;
                        chunk(&mut output, &tool)?;
                    }
                }
                if prompt.ends_with("disconnected fixture") {
                    let gate = PathBuf::from(std::env::var_os("MOCK_GATE").ok_or("Missing gate")?);
                    record(&mut observations, json!({"role":"waiting-for-gate"}))?;
                    while !gate.exists() && gate.parent().is_some_and(|dir| dir.is_dir()) {
                        std::thread::sleep(CONTROL_CHECK);
                    }
                    chunk(&mut output, "progress after every client disconnected")?;
                    record(&mut observations, json!({"role":"finished-detached"}))?;
                }
                if prompt.ends_with("backpressure fixture") {
                    // Larger than a native local stream's defaults; it makes an unread replay
                    // overlap the following burst without relying on thread scheduling sleeps.
                    let body = "padding ".repeat(6_000);
                    for index in 0..128 {
                        tool_block(&mut output, "padding", index, &body)?;
                    }
                }
                if prompt.ends_with("ordered fixture") {
                    let gate = PathBuf::from(std::env::var_os("MOCK_GATE").ok_or("Missing gate")?);
                    tool_block(&mut output, "order", 0, "")?;
                    wait_for_file(&gate);
                    for index in 1..32 {
                        tool_block(&mut output, "order", index, "")?;
                    }
                    wait_for_file(&gate.with_extension("finish"));
                    tool_block(&mut output, "order", 32, "")?;
                }
                if let Some(secret) = std::env::var_os("FIXTURE_EXPLICIT") {
                    // Exercise both streaming disclosure and the agent stderr path.
                    eprintln!("fixture agent stderr: {}", secret.to_string_lossy());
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
    // A stubborn agent does not exit just because the daemon's transport closes. The lease is
    // owned by the test, so an implementation bug still cannot leave it around after teardown.
    if let Some(path) = std::env::var_os("MOCK_LEASE") {
        while std::path::Path::new(&path).is_file() {
            std::thread::sleep(CONTROL_CHECK);
        }
    }
    Ok(())
}
fn grants_match(authorized: &str, expected: Option<&str>) -> bool {
    const MARKERS: [&str; 4] = [
        "contract-ungranted-b6c88a7f",
        "contract-agent-only-af7832bd",
        "contract-plugin-only-b4bfda25",
        "gemini-contract-secret",
    ];
    std::env::var(authorized).ok().as_deref() == expected
        && std::env::vars_os().all(|(key, value)| {
            (key == authorized && expected.is_some())
                || MARKERS
                    .iter()
                    .all(|secret| !value.to_string_lossy().contains(secret))
        })
        && std::env::args_os().all(|arg| {
            MARKERS
                .iter()
                .all(|secret| !arg.to_string_lossy().contains(secret))
        })
}

fn permission_reply(response: &Value, observations: &mut std::fs::File) -> Result<bool> {
    if response["id"] != "consent" || response.get("method").is_some() {
        return Ok(false);
    }
    record(
        observations,
        json!({"role":"permission-response","outcome":response["result"]["outcome"]}),
    )?;
    Ok(true)
}

fn tool_block(out: &mut impl Write, prefix: &str, index: usize, text: &str) -> Result<()> {
    let id = format!("{prefix}-{index}");
    send(
        out,
        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":{
            "sessionUpdate":"tool_call","toolCallId":id,"title":id,"kind":"other","status":"completed",
            "content":[{"type":"content","content":{"type":"text","text":text}}]
        }}}),
    )
}

fn wait_for_file(path: &std::path::Path) {
    while !path.exists() && path.parent().is_some_and(|parent| parent.is_dir()) {
        std::thread::sleep(CONTROL_CHECK);
    }
}

const CONTROL_CHECK: std::time::Duration = std::time::Duration::from_millis(20);

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn call_plugin(server: &Value, tool: &str, arguments: Value) -> Result<String> {
    let command = server["command"].as_str().ok_or("Missing executable")?;
    let args = server["args"]
        .as_array()
        .ok_or("Missing arguments")?
        .iter()
        .map(|part| part.as_str().expect("argument is text"));
    let mut command = Command::new(command);
    command.args(args).env_clear();
    // ACP stdio descriptors, just like here, specify an environment; they do not magically
    // grant the agent's own configured secrets to the plugin.
    for pair in server["env"].as_array().into_iter().flatten() {
        command.env(
            pair["name"].as_str().ok_or("Missing environment name")?,
            pair["value"].as_str().ok_or("Missing environment value")?,
        );
    }
    platform::launch_environment(&mut command);
    let mut child = Process(
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?,
    );
    let mut out = child.0.stdin.take().unwrap();
    let mut input = BufReader::new(child.0.stdout.take().unwrap());
    send(
        &mut out,
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","clientInfo":{"name":"test-acp","version":"1"},"capabilities":{}}}),
    )?;
    let Some(initialized) = receive(&mut input)? else {
        let mut message = String::new();
        child
            .0
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut message)?;
        return Err(format!("MCP initialize EOF: {message}").into());
    };
    if initialized["result"]["protocolVersion"].as_str().is_none() {
        return Err(format!("MCP initialize failed: {initialized}").into());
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
    if listed["result"]["tools"][0]["name"] != tool {
        return Err("MCP list missing fixture tool".into());
    }
    send(
        &mut out,
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":tool,"arguments":arguments}}),
    )?;
    let reply = receive(&mut input)?.ok_or("MCP call EOF")?;
    Ok(reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or("missing tool result")
        .to_owned())
}
fn plugin(gate: PathBuf, observations: PathBuf, label: &str) -> Result<()> {
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    let mut observations = std::fs::File::options()
        .append(true)
        .create(true)
        .open(observations)?;
    record(
        &mut observations,
        json!({
            "role":"plugin", "label":label, "pid":std::process::id(), "cwd":std::env::current_dir()?,
            "ambient":std::env::var_os("OPENAI_API_KEY").is_some(),
            "agent_only":std::env::var_os("FIXTURE_EXPLICIT").is_some(),
            "direct_only":std::env::var_os("GEMINI_API_KEY").is_some(),
            "grantsMatch":grants_match("ANTHROPIC_API_KEY", (label == "authorized").then_some("contract-plugin-only-b4bfda25")),
            "authorized":std::env::var_os("ANTHROPIC_API_KEY").is_some(),
        }),
    )?;
    let credential = std::env::var("ANTHROPIC_API_KEY").unwrap_or_default();
    eprintln!("fixture plugin stderr: {credential}");
    while let Some(request) = receive(&mut input)? {
        match request["method"].as_str() {
            Some("initialize") => {
                if label == "authorized" {
                    let executable = platform::initialize_installed_plugin()?;
                    record(
                        &mut observations,
                        json!({"role":"installed-plugin", "executable":executable}),
                    )?;
                }
                record(
                    &mut observations,
                    json!({"role":"extension", "tasks":request["params"]["capabilities"]["extensions"]["io.modelcontextprotocol/tasks"].is_object()}),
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
                if label == "authorized" {
                    answer(
                        &mut output,
                        &request,
                        json!({"content":[{"type":"text","text":format!("ordinary result: {credential}")},{"type":"resource_link","uri":"opaque:ordinary/%2f?Label=YES#Here","name":"Ordinary link"}]}),
                    )?;
                    continue;
                }
                record(&mut observations, json!({"role":"admitted-task"}))?;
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
                    record(&mut observations, json!({"role":"task-polled-to-end"}))?;
                }
                answer(&mut output, &request, task)?;
            }
            _ => {}
        }
    }
    Ok(())
}
fn ssh(arguments: &[std::ffi::OsString]) -> Result<()> {
    let destination = arguments
        .iter()
        .position(|argument| argument == "fixture-user@fixture-host")
        .ok_or("SSH did not select the fixture account")?;
    let remote = arguments[destination + 1..].join(std::ffi::OsStr::new(" "));
    if remote != "artifactize-chat-daemon __relay" {
        return Err("Expected a relay without any Chat account or caller-selected state".into());
    }
    // The stand-in owns its endpoint on a simulated remote host. It tests that the client
    // sends one fixed command and uses the same application protocol after SSH handoff.
    let endpoint =
        PathBuf::from(std::env::var_os("CHAT_FIXTURE_SSH_PEER").ok_or("Missing fixture SSH peer")?);
    let version = std::env::var("CHAT_FIXTURE_VERSION").ok();
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    let hello = frame(&mut input)?;
    match version.as_deref() {
        Some("older") => send_frame(
            &mut output,
            &json!({"minimum":0,"maximum":0,"revision":null}),
        ),
        Some("newer") => send_frame(
            &mut output,
            &json!({"minimum":2,"maximum":2,"revision":null}),
        ),
        release => {
            let mut daemon = platform::connect(&endpoint)?;
            send_frame(&mut daemon, &hello)?;
            let mut welcome = frame(&mut daemon)?;
            if release == Some("compatible") {
                welcome["maximum"] = json!(2);
            }
            send_frame(&mut output, &welcome)?;
            send_frame(&mut daemon, &frame(&mut input)?)?;
            drop(input);
            std::thread::spawn(|| {
                let _ = std::io::stdin().lock().read(&mut [0]);
                std::process::exit(0);
            });
            // Binary frames are not newline-terminated; stdout's line buffering cannot
            // determine when a client must be able to see them.
            const COPY_BYTES: usize = 8192;
            let mut buffer = [0; COPY_BYTES];
            loop {
                let count = daemon.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                output.write_all(&buffer[..count])?;
                output.flush()?;
            }
            Ok(())
        }
    }
}

fn frame(input: &mut impl Read) -> Result<Value> {
    let mut len = [0; 4];
    input.read_exact(&mut len)?;
    let mut data = vec![0; u32::from_be_bytes(len) as usize];
    input.read_exact(&mut data)?;
    Ok(serde_json::from_slice(&data)?)
}
fn send_frame(output: &mut impl Write, value: &Value) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    output.write_all(&u32::try_from(bytes.len())?.to_be_bytes())?;
    output.write_all(&bytes)?;
    output.flush()?;
    Ok(())
}

/// Own the actual daemon started automatically by a test client. Removing the fixture lease,
/// including on unwind, tears down both this process and its child.
fn launch_daemon(state: PathBuf) -> Result<()> {
    if let Some(canary) = std::env::var_os("CHAT_FIXTURE_BOOTSTRAP") {
        let profile = std::env::var_os("ARTIFACTIZE_STATE_HOME").map(PathBuf::from);
        std::fs::write(canary, json!({"profile":profile,"state":state}).to_string())?;
        return Ok(());
    }
    let executable = std::env::var_os("CHAT_FIXTURE_DAEMON").ok_or("Missing fixture daemon")?;
    let lease =
        PathBuf::from(std::env::var_os("CHAT_FIXTURE_LEASE").ok_or("Missing fixture lease")?);
    let log = lease.with_extension("log");
    let mut child = Process(
        Command::new(executable)
            .arg("__serve")
            .arg(state)
            .stderr(std::fs::File::create(&log)?)
            .spawn()?,
    );
    let result = loop {
        if !lease.is_file() {
            break Ok(());
        }
        if let Some(status) = child.0.try_wait()? {
            break if status.success() {
                Ok(())
            } else {
                Err("Autostarted daemon failed".into())
            };
        }
        std::thread::sleep(CONTROL_CHECK);
    };
    drop(child);
    if let Ok(data) = std::fs::read_to_string(log)
        && let Some(address) = data
            .lines()
            .find_map(|line| line.strip_prefix("Chat listening on "))
    {
        platform::retire_endpoint(std::path::Path::new(address));
    }
    std::fs::write(lease.with_extension("retired"), [])?;
    result
}
