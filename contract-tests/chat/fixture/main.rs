//! Native fixture process for standard ACP, MCP, SSH stand-in, and local test setup.
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn main() -> Result<()> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    match arguments.first().and_then(|argument| argument.to_str()) {
        Some("agent") => agent(),
        Some("pi-retired-relay") => pi::assert_retired(Path::new(&arguments[1])),
        Some("app-server") if std::env::var_os("CHAT_FIXTURE_CODEX_QUESTIONS").is_some() => {
            codex_questions::serve()
        }
        Some("--version") if std::env::var_os("CHAT_FIXTURE_CODEX_QUESTIONS").is_some() => {
            println!("codex-cli 0.169.0");
            Ok(())
        }
        Some("--mode") if std::env::var_os("CHAT_FIXTURE_PI").is_some() => {
            pi::rpc(&arguments, std::env::var_os("CHAT_FIXTURE_PI").unwrap())
        }
        Some("update" | "--version") if std::env::var_os("CHAT_FIXTURE_AGENT_UPDATE").is_some() => {
            cli_update(&arguments)
        }
        Some("auth") if std::env::var_os("CHAT_FIXTURE_CLAUDE_LOGIN").is_some() => {
            claude_auth(arguments.get(1).and_then(|arg| arg.to_str()))
        }
        Some("--version") if std::env::var_os("CHAT_FIXTURE_CLAUDE_LOGIN").is_some() => {
            println!("2.1.335 (Claude Code)");
            Ok(())
        }
        Some("-p") if std::env::var_os("CHAT_FIXTURE_CLAUDE_LOGIN").is_some() => claude_models(),
        Some("__serve") => launch_daemon(PathBuf::from(&arguments[1])),
        Some("mcp") => plugin(
            PathBuf::from(&arguments[1]),
            PathBuf::from(&arguments[2]),
            arguments[3].to_str().ok_or("Missing plugin label")?,
            arguments.get(4).and_then(|arg| arg.to_str()),
        ),
        Some("peer") => platform::probe(&PathBuf::from(&arguments[1])),
        Some("copy-executable") => {
            std::fs::copy(&arguments[1], &arguments[2])?;
            Ok(())
        }
        _ => ssh(&arguments),
    }
}
fn cli_update(args: &[std::ffi::OsString]) -> Result<()> {
    let root = PathBuf::from(
        std::env::var_os("CHAT_FIXTURE_AGENT_UPDATE").ok_or("Missing update directory")?,
    );
    let image = std::env::current_exe()?;
    if image.starts_with(root.join("worktree")) {
        std::fs::write(
            root.join("workspace-shadow-ran"),
            "workspace executable invoked",
        )?;
        return Err("the workspace shadow ran instead of the installed CLI".into());
    }
    let version = root.join("updated-version");
    match args {
        [argument] if argument == "--version" => println!(
            "{} (Claude Code)",
            std::fs::read_to_string(version).unwrap_or_else(|_| "2.1.335".into())
        ),
        [argument] if argument == "update" => {
            if root.join("fail-update").exists() {
                return Err("the fixture package manager refused the update".into());
            }
            if root.join("hold-update").is_file() {
                exit_with_fixture(&root.join("unused-observations"));
                std::fs::write(root.join("update-started"), "")?;
                if !root.join("first-turn-finished").is_file() {
                    return Err("updater started during the fixture's first Chat turn".into());
                }
                wait_for_file(&root.join("release-update"));
            }
            std::fs::write(version, "2.1.336")?;
            println!("Available release: 999.0.0");
        }
        _ => return Err("unexpected updater arguments".into()),
    }
    Ok(())
}

fn claude_auth(action: Option<&str>) -> Result<()> {
    let state =
        PathBuf::from(std::env::var_os("CHAT_FIXTURE_CLAUDE_LOGIN").ok_or("Missing login state")?);
    match action {
        Some("status") => println!(
            "{}",
            if state.is_file() {
                json!({"loggedIn":true,"email":"coder@example.test"})
            } else {
                json!({"loggedIn":false})
            }
        ),
        Some("login") => {
            println!("Visit https://claude.example.test/authorize?code=1");
            std::io::stdout().flush()?;
            let mut code = String::new();
            std::io::stdin().read_to_string(&mut code)?;
            if code.trim() != "fixture-authorization" {
                return Err("fixture rejected the code".into());
            }
            std::fs::write(state, "signed in")?;
        }
        Some("logout") => std::fs::remove_file(state)?,
        _ => return Err("unknown Claude auth command".into()),
    }
    Ok(())
}

fn claude_models() -> Result<()> {
    let activity = std::env::var_os("CHAT_FIXTURE_AGENT_UPDATE")
        .map(PathBuf::from)
        .filter(|root| root.join("hold-update").is_file());
    if let Some(root) = &activity {
        exit_with_fixture(&root.join("unused-observations"));
    }
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    let questions = std::env::var_os("CHAT_FIXTURE_CLAUDE_QUESTIONS").map(PathBuf::from);
    if let Some(root) = &questions {
        exit_with_fixture(&root.join("question-observations"));
    }
    while let Some(request) = receive(&mut input)? {
        if let Some(root) = &questions
            && request["type"] == "user"
        {
            claude_questions::ask(&request, &mut input, &mut output, root)?;
            continue;
        }
        if request["type"] == "user"
            && let Some(root) = &activity
        {
            let text = request["message"]["content"].to_string();
            if text.contains("First update contract turn") {
                std::fs::write(root.join("first-turn-started"), "")?;
                wait_for_file(&root.join("release-first-turn"));
                std::fs::write(root.join("first-turn-finished"), "")?;
            } else if text.contains("Later update contract turn") {
                std::fs::write(root.join("later-turn-started"), "")?;
                if !root.join("updated-version").is_file() {
                    return Err(
                        "a later turn reached the CLI before its update had finished".into(),
                    );
                }
            } else {
                return Err("unexpected update fixture prompt".into());
            }
            send(
                &mut output,
                json!({"type":"stream_event", "session_id":request["session_id"], "event":{
                    "type":"content_block_delta", "index":0, "delta":{"type":"text_delta","text":"Finished the update contract turn"}
                }}),
            )?;
            send(
                &mut output,
                json!({"type":"result", "subtype":"success", "session_id":request["session_id"],
                "result":"Finished the update contract turn", "is_error":false}),
            )?;
            continue;
        }
        if let Some(root) = &questions
            && request["type"] == "control_response"
            && request["response"]["request_id"]
                .as_str()
                .is_some_and(|id| matches!(id, "question-race" | "question-dismiss"))
        {
            // Also catch a duplicate that followed the in-turn native barrier.
            std::fs::write(root.join("unsolicited-question-response"), "duplicate")?;
            return Err("unsolicited native question response".into());
        }
        let body = match request["request"]["subtype"].as_str() {
            Some("initialize") => {
                json!({"models":[{"value":"fixture-claude", "displayName":"Fixture Claude"}]})
            }
            Some("get_settings" | "interrupt") => json!({}),
            _ => return Err("unexpected Claude control request".into()),
        };
        send(
            &mut output,
            json!({"type":"control_response", "response":{
                "subtype":"success", "request_id":request["request_id"], "response":body
            }}),
        )?;
    }
    Ok(())
}

mod announcement;
mod claude_questions;
mod codex_questions;
mod pi;
mod platform;
mod secrets;
use secrets::{AGENT_SECRET, PLUGIN_SECRET, contains_managed};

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
    let saved = cwd.join("native-sessions").is_file();
    let list_only = cwd.join("native-list-only").is_file();
    let text_only = cwd.join("native-text-only").is_file();
    let login = std::env::var_os("FIXTURE_ACP_LOGIN").map(PathBuf::from);
    let advertises_modes = cwd.join("native-modes").is_file();
    let reports_state = cwd.join("session-state").is_file();
    // Advertises `session/close` and records each session's lifecycle (CC-ARCHIVE).
    let lifecycle = cwd.join("session-lifecycle").is_file();
    let reports_idle_config = cwd.join("prepared-session").is_file();
    let hold_open = cwd.join("hold-agent-open").is_file();
    let try_prepare_tool = cwd.join("try-prepare-tool").is_file();
    let state = |update: Value| json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":update}});
    // More saved history than a replay may show.
    let long_history = cwd.join("native-long-history").is_file();
    let mut mode = "local-only";
    let mode_options = |mode| {
        json!([{"id":"mode", "name":"Mode", "category":"mode", "type":"select",
            "currentValue":mode, "options":[{"value":"local-only", "name":"Local only"},
                {"value":"permission-profile:team", "name":"Team profile"}],
        }])
    };
    let observations =
        PathBuf::from(std::env::var_os("MOCK_OBSERVATIONS").ok_or("Missing observations")?);
    exit_with_fixture(&observations);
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
            "grantsMatch":grants_match("FIXTURE_EXPLICIT", Some(AGENT_SECRET)),
        }),
    )?;
    'requests: while let Some(request) = receive_peer(&mut input, &mut observations, "acp")? {
        // Also observe replies which arrive after the first response settled the prompt.
        if permission_reply(&request, &mut observations)? {
            continue;
        }
        match request["method"].as_str() {
            Some("initialize") => {
                let mut capabilities = json!({"loadSession":!list_only,
                    "promptCapabilities":{"image":!text_only,"embeddedContext":!text_only}});
                if saved {
                    capabilities["sessionCapabilities"] = json!({"list":{},"resume":{}});
                }
                if lifecycle {
                    capabilities["sessionCapabilities"]["close"] = json!({});
                }
                let mut initialized = json!({"protocolVersion":1,"agentCapabilities":capabilities});
                if login.is_some() {
                    initialized["authMethods"] = json!([
                        {"id":"browser", "name":"Sign in with a browser"},
                        {"id":"device", "name":"Sign in with a device code"}
                    ]);
                }
                answer(&mut output, &request, initialized)?;
            }
            Some("authenticate") if let Some(login) = &login => {
                assert_eq!(request["params"]["methodId"], "device");
                std::fs::write(login, "device")?;
                answer(&mut output, &request, json!({}))?;
            }
            Some("session/new") if login.as_ref().is_some_and(|path| !path.is_file()) => {
                send(
                    &mut output,
                    json!({"jsonrpc":"2.0","id":request["id"],
                    "error":{"code":-32000,"message":"Sign in to the fixture first"}}),
                )?;
            }
            Some("session/list") if saved => {
                let requested = &request["params"];
                assert_eq!(
                    Path::new(requested["cwd"].as_str().unwrap()).canonicalize()?,
                    cwd.canonicalize()?
                );
                let page = if requested["cursor"] == "page-two" {
                    json!({"sessions":[{"sessionId":"fixture", "cwd":requested["cwd"], "title":"Terminal planning", "updatedAt":"2026-12-01T12:00:00Z"}]})
                } else {
                    json!({"sessions":[{"sessionId":"another-cwd", "cwd":cwd.join("another-cwd"), "title":"Not in this folder"}], "nextCursor":"page-two"})
                };
                answer(&mut output, &request, page)?;
            }
            Some(method @ ("session/new" | "session/load" | "session/resume")) => {
                if lifecycle {
                    record(
                        &mut observations,
                        json!({"role":"lifecycle", "method":method, "pid":std::process::id(),
                            "sessionId":request["params"]["sessionId"]}),
                    )?;
                }
                servers = request["params"]["mcpServers"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                if hold_open {
                    record(
                        &mut observations,
                        json!({"role":"agent-open-waiting", "pid":std::process::id()}),
                    )?;
                    wait_for_file(&cwd.join("release-agent-open"));
                }
                if saved && method != "session/new" {
                    assert_eq!(request["params"]["sessionId"], "fixture");
                    record(
                        &mut observations,
                        json!({"role":"native-session", "method":method}),
                    )?;
                    if method == "session/load" {
                        // A message with the image it carried, and two answers told apart.
                        let saved = |kind: &str, id: &str, content: Value| {
                            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture",
                                "update":{"sessionUpdate":kind, "messageId":id, "content":content}}})
                        };
                        for update in [
                            saved(
                                "user_message_chunk",
                                "u1",
                                json!({"type":"text","text":"From the terminal"}),
                            ),
                            saved(
                                "user_message_chunk",
                                "u1",
                                json!({"type":"image","mimeType":"image/png","data":"c2F2ZWQ="}),
                            ),
                            saved(
                                "agent_message_chunk",
                                "a1",
                                json!({"type":"text","text":"Terminal answer. "}),
                            ),
                            saved(
                                "agent_message_chunk",
                                "a1",
                                json!({"type":"text","text":AGENT_SECRET}),
                            ),
                            saved(
                                "agent_message_chunk",
                                "a2",
                                json!({"type":"text","text":"Second terminal message."}),
                            ),
                        ] {
                            send(&mut output, update)?;
                        }
                        for content in reported_content() {
                            send(&mut output, saved("agent_message_chunk", "a2", content))?;
                        }
                        for _ in 0..if long_history { 2_000 } else { 0 } {
                            chunk(&mut output, ".")?;
                        }
                        let (left, right) = AGENT_SECRET.split_at(AGENT_SECRET.len() / 2);
                        for update in tool_reports(left, right) {
                            send(
                                &mut output,
                                json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":update}}),
                            )?;
                        }
                    }
                    answer(&mut output, &request, json!({}))?;
                } else if saved {
                    // A newly created thread is not the conversation reported by discovery.
                    answer(&mut output, &request, json!({"sessionId":"new-in-chat"}))?;
                } else if advertises_modes {
                    answer(
                        &mut output,
                        &request,
                        json!({"sessionId":"fixture", "configOptions":mode_options(mode)}),
                    )?;
                } else if reports_state {
                    answer(
                        &mut output,
                        &request,
                        json!({"sessionId":"fixture","configOptions":[
                            {"type":"select","id":"model","name":"Model","category":"model","currentValue":"small","options":[
                                {"group":"fast","name":"Fast","options":[{"value":"small","name":"Small"}]},
                                {"group":"deep","name":"Deep","options":[{"value":"large","name":"Large"}]}
                            ]},
                            {"type":"boolean","id":"fast","name":"Fast mode","currentValue":true}
                        ]}),
                    )?;
                } else {
                    answer(&mut output, &request, json!({"sessionId":"fixture"}))?;
                }
                // Commands can be observed independently of the separately gated configuration update.
                if reports_state {
                    send(
                        &mut output,
                        state(
                            json!({"sessionUpdate":"available_commands_update","availableCommands":[
                                {"name":"compact","description":"Compact the conversation","input":{"hint":"[instructions]"}}
                            ]}),
                        ),
                    )?;
                }
                if try_prepare_tool {
                    let server = servers
                        .first()
                        .ok_or("prepared agent did not receive its fixture relay")?;
                    let (mut peer, tools) = PluginPeer::discover(server)?;
                    let tool = tools
                        .iter()
                        .find(|tool| tool["description"] == "Fixture Task")
                        .ok_or("fixture tool was not advertised to the prepared agent")?;
                    let reply = peer.call_reply(&tool["name"], json!({}))?;
                    record(
                        &mut observations,
                        json!({"role":"agent-prepare-tool-result", "denied":
                        reply.get("error").is_some() || reply["result"]["isError"] == true}),
                    )?;
                }
                if reports_idle_config {
                    wait_for_file(&cwd.join("release-prepared-catalogue"));
                    send(
                        &mut output,
                        state(
                            json!({"sessionUpdate":"config_option_update","configOptions":[
                                {"type":"select","id":"model","name":"Model","category":"model","currentValue":"large","options":[
                                    {"value":"large","name":"Large"},{"value":"review","name":"Review"}
                                ]}
                            ]}),
                        ),
                    )?;
                }
            }
            Some("session/close") if lifecycle => {
                assert_eq!(request["params"]["sessionId"], "fixture");
                record(
                    &mut observations,
                    json!({"role":"lifecycle", "method":"session/close", "pid":std::process::id(),
                        "sessionId":request["params"]["sessionId"]}),
                )?;
                answer(&mut output, &request, json!({}))?;
            }
            Some("session/set_config_option") if advertises_modes => {
                assert_eq!(request["params"]["configId"], "mode");
                assert_eq!(request["params"]["value"], "permission-profile:team");
                mode = "permission-profile:team";
                answer(
                    &mut output,
                    &request,
                    json!({"configOptions":mode_options(mode)}),
                )?;
            }
            Some("session/prompt") => {
                let prompt = request["params"]["prompt"][0]["text"]
                    .as_str()
                    .unwrap_or_default();
                record(
                    &mut observations,
                    json!({"role":"prompt", "text":prompt, "cwd":cwd,
                        "session":request["params"]["sessionId"]}),
                )?;
                if prompt.ends_with("fail fixture") {
                    send(
                        &mut output,
                        json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32603,"message":"intentional fixture failure"}}),
                    )?;
                    continue;
                }
                if prompt.ends_with("tool-only fixture") {
                    send(
                        &mut output,
                        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":{"sessionUpdate":"tool_call","toolCallId":"inspect","title":"Inspect workspace","kind":"read","status":"completed"}}}),
                    )?;
                    answer(&mut output, &request, json!({"stopReason":"end_turn"}))?;
                    continue;
                }
                if let Some(reason) = ["refusal", "max_tokens", "max_turn_requests"]
                    .into_iter()
                    .find(|reason| prompt.ends_with(&format!("{reason} fixture")))
                {
                    answer(&mut output, &request, json!({"stopReason":reason}))?;
                    continue;
                }
                chunk(&mut output, "begin. ")?;
                if prompt.ends_with("side fixture") {
                    // A side chat's message, with the summary its first one carries.
                    record(
                        &mut observations,
                        json!({"role":"prompt-blocks", "blocks":request["params"]["prompt"]}),
                    )?;
                }
                if prompt.ends_with("attachments fixture") {
                    // What arrived with the message, then two messages told apart by their IDs,
                    // the first carrying an image.
                    record(
                        &mut observations,
                        json!({"role":"prompt-blocks", "blocks":request["params"]["prompt"]}),
                    )?;
                    for (id, content) in [
                        ("m1", json!({"type":"text", "text":"First message. "})),
                        ("m1", reported_content()[0].clone()),
                        ("m2", json!({"type":"text", "text":"Second message. "})),
                        ("m2", reported_content()[1].clone()),
                        ("m2", reported_content()[2].clone()),
                    ] {
                        send(
                            &mut output,
                            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture",
                                "update":{"sessionUpdate":"agent_message_chunk", "messageId":id, "content":content}}}),
                        )?;
                    }
                }
                if advertises_modes {
                    chunk(&mut output, &format!("Active mode: {mode}"))?;
                }
                if prompt.ends_with("live cli fixture") {
                    chunk(&mut output, "live CLI assistant marker")?;
                }
                if prompt.ends_with("permission fixture") {
                    send(
                        &mut output,
                        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":{"sessionUpdate":"plan","entries":[{"content":"Fixture plan step","priority":"medium","status":"pending"}]}}}),
                    )?;
                    let requests: &[_] = if prompt.ends_with("multiple permission fixture") {
                        &[("consent", "change"), ("other-consent", "another-change")]
                    } else {
                        &[("consent", "change")]
                    };
                    let mut remaining = requests.len();
                    let mut cancelled = false;
                    for (id, call) in requests {
                        send(
                            &mut output,
                            json!({"jsonrpc":"2.0","id":id,"method":"session/request_permission","params":{"sessionId":"fixture","toolCall":{"toolCallId":call,"title":"Change file","kind":"edit"},"options":[{"optionId":"yes","name":"Allow","kind":"allow_once"},{"optionId":"no","name":"Reject","kind":"reject_once"}]}}),
                        )?;
                    }
                    while let Some(response) = receive_peer(&mut input, &mut observations, "acp")? {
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
                            cancelled |= outcome["outcome"] == "cancelled";
                            remaining -= 1;
                            if remaining == 0 {
                                if cancelled {
                                    if requests.len() == 2 {
                                        while let Some(frame) =
                                            receive_peer(&mut input, &mut observations, "acp")?
                                        {
                                            if frame["method"] == "session/cancel" {
                                                break;
                                            }
                                        }
                                        chunk(&mut output, "Final text from the agent. ")?;
                                        send(
                                            &mut output,
                                            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":{"sessionUpdate":"tool_call","toolCallId":"final","title":"Final tool update","kind":"read","status":"completed"}}}),
                                        )?;
                                        send(
                                            &mut output,
                                            json!({"jsonrpc":"2.0","id":"late-consent","method":"session/request_permission","params":{"sessionId":"fixture","toolCall":{"toolCallId":"late","title":"Late permission","kind":"edit"},"options":[{"optionId":"yes","name":"Allow","kind":"allow_once"}]}}),
                                        )?;
                                        // The late request must be answered without creating a user-facing card.
                                        while let Some(frame) =
                                            receive_peer(&mut input, &mut observations, "acp")?
                                        {
                                            if frame["id"] == "late-consent" {
                                                permission_reply(&frame, &mut observations)?;
                                                break;
                                            }
                                        }
                                    }
                                    answer(
                                        &mut output,
                                        &request,
                                        json!({"stopReason":"cancelled"}),
                                    )?;
                                    continue 'requests;
                                }
                                break;
                            }
                        }
                        if response["method"] == "session/cancel" {
                            record(&mut observations, json!({"role":"cancel"}))?;
                        }
                    }
                    if prompt.ends_with("gated permission fixture") {
                        let gate =
                            PathBuf::from(std::env::var_os("MOCK_GATE").ok_or("Missing gate")?);
                        wait_for_file(&gate.with_extension("permission"));
                    }
                }
                if prompt.ends_with("plan approval fixture") {
                    // Leaving plan mode as the Claude bridge asks it: the plan's steps, the
                    // pending call, then a standard `switch_mode` permission showing the plan.
                    for update in [
                        json!({"sessionUpdate":"plan","entries":[{"content":"Edit src/a.rs","priority":"high","status":"pending"}]}),
                        json!({"sessionUpdate":"tool_call","toolCallId":"leave-plan","title":"Leave plan mode","kind":"switch_mode","status":"pending"}),
                    ] {
                        send(
                            &mut output,
                            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":update}}),
                        )?;
                    }
                    send(
                        &mut output,
                        json!({"jsonrpc":"2.0","id":"consent","method":"session/request_permission","params":{"sessionId":"fixture",
                            "toolCall":{"toolCallId":"leave-plan","title":"Leave plan mode","kind":"switch_mode","status":"pending",
                                "content":[{"type":"content","content":{"type":"text","text":"1. Edit `src/a.rs`"}}]},
                            "options":[{"optionId":"approve","name":"Approve plan","kind":"allow_once"},{"optionId":"reject","name":"Reject plan","kind":"reject_once"}]}}),
                    )?;
                    while let Some(response) = receive_peer(&mut input, &mut observations, "acp")? {
                        if permission_reply(&response, &mut observations)? {
                            break;
                        }
                    }
                    send(
                        &mut output,
                        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":{"sessionUpdate":"tool_call_update","toolCallId":"leave-plan","status":"completed"}}}),
                    )?;
                }
                if prompt.ends_with("tool reports fixture") {
                    // A command's output split across a secret, its exit, an edit's two diffs,
                    // a permission request about the edit, then a cleared result and an update
                    // for a call never announced.
                    let (left, right) = AGENT_SECRET.split_at(AGENT_SECRET.len() / 2);
                    // The test releases the command only once it has seen both output chunks.
                    let gate = PathBuf::from(std::env::var_os("MOCK_GATE").ok_or("Missing gate")?);
                    for (index, update) in tool_reports(left, right).into_iter().enumerate() {
                        // Stop at the fixture's own exit report, not a host-clock deadline.
                        if update["_meta"].get("terminal_exit").is_some() {
                            wait_for_file(&gate.with_extension("command-exit"));
                        }
                        send(
                            &mut output,
                            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":update}}),
                        )?;
                        if index == 1 {
                            wait_for_file(&gate.with_extension("command-output"));
                        }
                    }
                    send(
                        &mut output,
                        json!({"jsonrpc":"2.0","id":"consent","method":"session/request_permission","params":{"sessionId":"fixture",
                            "toolCall":{"toolCallId":"edit","title":"Edit two files","kind":"edit","status":"pending",
                                "content":[{"type":"diff","path":"a.rs","oldText":"a","newText":"b"}]},
                            "options":[{"optionId":"yes","name":"Allow","kind":"allow_once"},{"optionId":"always","name":"Always allow","kind":"allow_always"},
                                {"optionId":"no","name":"Reject","kind":"reject_once"},{"optionId":"never","name":"Always reject","kind":"reject_always"}]}}),
                    )?;
                    while let Some(response) = receive_peer(&mut input, &mut observations, "acp")? {
                        if permission_reply(&response, &mut observations)? {
                            break;
                        }
                    }
                    for update in [
                        json!({"sessionUpdate":"tool_call_update","toolCallId":"edit","status":"completed","content":[]}),
                        json!({"sessionUpdate":"tool_call_update","toolCallId":"unannounced","title":"Late report","status":"completed",
                            "content":[{"type":"content","content":{"type":"text","text":"reported late"}}]}),
                    ] {
                        send(
                            &mut output,
                            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":update}}),
                        )?;
                    }
                }
                if prompt.ends_with("plugin fixture") {
                    if servers.is_empty() {
                        return Err("MCP server descriptor missing".into());
                    }
                    for server in &servers {
                        let (mut peer, tools) = PluginPeer::discover(server)?;
                        for (plugin, skill, body) in skills_in(prompt) {
                            if let Some(tool) =
                                tools.iter().find(|tool| skill_loader(&tool["inputSchema"]))
                            {
                                let loaded = peer
                                    .call(&tool["name"], json!({"plugin":plugin,"skill":skill}))?;
                                record(
                                    &mut observations,
                                    json!({"role":"skill-result","body":loaded}),
                                )?;
                            } else if prompt.contains(body) {
                                record(
                                    &mut observations,
                                    json!({"role":"skill-result","body":body}),
                                )?;
                            }
                        }
                        let Some(tool) = tools
                            .iter()
                            .find(|tool| tool["description"] == "Fixture Task")
                        else {
                            continue;
                        };
                        let tool = match peer.call(&tool["name"], json!({})) {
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
                let detached = prompt.ends_with("disconnected fixture");
                if detached {
                    let gate = PathBuf::from(std::env::var_os("MOCK_GATE").ok_or("Missing gate")?);
                    record(&mut observations, json!({"role":"waiting-for-gate"}))?;
                    wait_for_file(&gate.with_extension("disconnected"));
                    // A large live update exercises the abandoned attachment. Follow the
                    // notification with a JSON-RPC probe on the same ordered ACP stream:
                    // the fixture must see an actual peer reply, not just a successful write.
                    tool_block(
                        &mut output,
                        "detached-progress",
                        0,
                        &"still running ".repeat(6_000),
                    )?;
                    const PROBE: &str = "detached-probe";
                    send(
                        &mut output,
                        json!({"jsonrpc":"2.0","id":PROBE,"method":"_contract/detached_progress","params":{}}),
                    )?;
                    loop {
                        let reply = receive_peer(&mut input, &mut observations, "acp")?
                            .ok_or("Detached agent lost its ACP peer before the probe reply")?;
                        if reply["id"] == PROBE && reply.get("method").is_none() {
                            record(&mut observations, json!({"role":"detached-progress-reply"}))?;
                            break;
                        }
                    }
                    wait_for_file(&gate);
                    chunk(&mut output, "progress after every client disconnected")?;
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
                    wait_for_file(&gate.with_extension("late-live"));
                    tool_block(&mut output, "order", 32, "")?;
                    wait_for_file(&gate.with_extension("finish"));
                    tool_block(&mut output, "order", 33, "")?;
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
                if reports_state {
                    send(
                        &mut output,
                        state(
                            json!({"sessionUpdate":"session_info_update","title":"Agent named title"}),
                        ),
                    )?;
                }
                answer(&mut output, &request, json!({"stopReason":"end_turn"}))?;
                // Reported after the turn, while the agent waits for its next prompt.
                if reports_state {
                    let mut usage =
                        json!({"sessionUpdate":"usage_update","used":900,"size":100_000});
                    // An agent that names its session's running cost: a quarter more each turn,
                    // counted across its processes as an agent keeps its own session's total.
                    let costed = cwd.join("session-cost");
                    if costed.is_file() {
                        let turns = std::fs::read_to_string(&costed)?
                            .trim()
                            .parse::<u32>()
                            .unwrap_or(0)
                            + 1;
                        std::fs::write(&costed, turns.to_string())?;
                        usage["cost"] = json!({"amount":0.25 * f64::from(turns),"currency":"USD"});
                    }
                    send(&mut output, state(usage))?;
                    if prompt.ends_with("What changed?") {
                        let gate =
                            PathBuf::from(std::env::var_os("MOCK_GATE").ok_or("Missing gate")?);
                        wait_for_file(&gate.with_extension("agent-state"));
                        send(
                            &mut output,
                            state(json!({"sessionUpdate":"available_commands_update",
                            "availableCommands":[{"name":"recent","description":"List recent work","input":{"hint":"[count]"}}]})),
                        )?;
                        send(
                            &mut output,
                            state(
                                json!({"sessionUpdate":"usage_update","used":3210,"size":200_000}),
                            ),
                        )?;
                    }
                }
                if detached {
                    record(&mut observations, json!({"role":"finished-detached"}))?;
                }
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
    std::env::var(authorized).ok().as_deref() == expected
        && std::env::vars_os().all(|(key, value)| {
            (key == authorized && expected.is_some()) || !contains_managed(&value.to_string_lossy())
        })
        && std::env::args_os().all(|arg| !contains_managed(&arg.to_string_lossy()))
}

fn receive_peer(
    input: &mut impl BufRead,
    observations: &mut std::fs::File,
    peer: &str,
) -> Result<Option<Value>> {
    let mut raw = String::new();
    if input.read_line(&mut raw)? == 0 {
        return Ok(None);
    }
    let message: Value = serde_json::from_str(&raw)?;
    let decoded = message.to_string();
    let clean = !contains_managed(&raw) && !contains_managed(&decoded);
    record(
        observations,
        json!({"role":"peer-received", "peer":peer, "method":message["method"], "clean":clean}),
    )?;
    Ok(Some(message))
}

fn permission_reply(response: &Value, observations: &mut std::fs::File) -> Result<bool> {
    if !matches!(
        response["id"].as_str(),
        Some("consent" | "other-consent" | "late-consent")
    ) || response.get("method").is_some()
    {
        return Ok(false);
    }
    record(
        observations,
        json!({"role":"permission-response","id":response["id"],"outcome":response["result"]["outcome"]}),
    )?;
    Ok(true)
}

/// A command's output in two parts around `left` and `right`, its exit, and an edit's two diffs.
fn reported_content() -> [Value; 3] {
    [
        json!({"type":"image", "mimeType":"image/png", "data":"aW1n"}),
        json!({"type":"resource_link", "uri":"https://example.com/guide", "name":"guide"}),
        json!({"type":"resource", "resource":{"uri":"file:///notes.md", "mimeType":"text/markdown", "text":"notes"}}),
    ]
}

fn tool_reports(left: &str, right: &str) -> Vec<Value> {
    let output = |data: String| {
        json!({"sessionUpdate":"tool_call_update","toolCallId":"command",
            "_meta":{"terminal_output_delta":{"terminal_id":"command","data":data}}})
    };
    vec![
        json!({"sessionUpdate":"tool_call","toolCallId":"command","title":"cargo test","kind":"execute",
            "status":"in_progress","content":[{"type":"terminal","terminalId":"command"}]}),
        output(format!("testing the sample before continuing: {left}")),
        output(format!("{right} failed\n")),
        json!({"sessionUpdate":"tool_call_update","toolCallId":"command","status":"failed",
            "_meta":{"terminal_exit":{"terminal_id":"command","exit_code":2,"signal":null}}}),
        json!({"sessionUpdate":"tool_call","toolCallId":"edit","title":"Edit two files","kind":"edit","status":"pending",
            "content":[{"type":"diff","path":"a.rs","oldText":"a","newText":"b"},
                       {"type":"diff","path":"b.rs","oldText":"c","newText":"d"}]}),
        json!({"sessionUpdate":"tool_call","toolCallId":"media","title":"Mixed content","kind":"read",
            "status":"completed","content":reported_content().map(|content| json!({"type":"content","content":content}))}),
    ]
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

// A failing test may kill the daemon while a peer is blocked in a tool or pipe.
// A separate lease lets the fixture stop that peer before removing its working directory.
fn exit_with_fixture(observations: &std::path::Path) {
    let root = observations
        .parent()
        .expect("fixture observations have a directory")
        .to_owned();
    let lease = std::env::var_os("CHAT_FIXTURE_PEER_LEASE").map(PathBuf::from);
    std::thread::spawn(move || {
        while root.is_dir() && lease.as_ref().is_none_or(|lease| lease.is_file()) {
            std::thread::sleep(CONTROL_CHECK);
        }
        std::process::exit(0);
    });
}

const CONTROL_CHECK: std::time::Duration = std::time::Duration::from_millis(20);

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
// The fixture discovers an advertised skill reader by capability, not by a Chat name.
fn skill_loader(schema: &Value) -> bool {
    schema["properties"]["plugin"]["type"] == "string"
        && schema["properties"]["skill"]["type"] == "string"
}

fn skills_in(prompt: &str) -> impl Iterator<Item = (&'static str, &'static str, &'static str)> {
    [
        (
            "fixture",
            "fixture-skill",
            "Contract instruction available to the agent",
        ),
        ("ordinary", "ordinary-skill", "Instruction for ordinary."),
        ("task", "task-skill", "Instruction for task."),
        (
            "fixture",
            "fixture-identity-skill",
            "Fixture identity instructions for fixture.",
        ),
        (
            "artifactize",
            "artifactize-identity-skill",
            "Fixture identity instructions for artifactize.",
        ),
    ]
    .into_iter()
    .filter(move |(_, skill, body)| prompt.contains(skill) || prompt.contains(body))
}

struct PluginPeer {
    input: BufReader<std::process::ChildStdout>,
    out: std::process::ChildStdin,
    _child: Process,
    next_id: u64,
}
impl PluginPeer {
    fn discover(server: &Value) -> Result<(Self, Vec<Value>)> {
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
        let tools = listed["result"]["tools"]
            .as_array()
            .ok_or("MCP tools missing")?
            .clone();
        Ok((
            Self {
                input,
                out,
                _child: child,
                next_id: 3,
            },
            tools,
        ))
    }

    fn call_reply(&mut self, tool: &Value, arguments: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        send(
            &mut self.out,
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":tool,"arguments":arguments}}),
        )?;
        let reply = receive(&mut self.input)?.ok_or("MCP call EOF")?;
        assert_eq!(reply["id"], id);
        Ok(reply)
    }

    fn call(&mut self, tool: &Value, arguments: Value) -> Result<String> {
        let reply = self.call_reply(tool, arguments)?;
        Ok(reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or("missing tool result")
            .to_owned())
    }
}
fn plugin(gate: PathBuf, observations: PathBuf, label: &str, link: Option<&str>) -> Result<()> {
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    exit_with_fixture(&observations);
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
            "grantsMatch":grants_match("ANTHROPIC_API_KEY", (label == "authorized").then_some(PLUGIN_SECRET)),
            "authorized":std::env::var_os("ANTHROPIC_API_KEY").is_some(),
        }),
    )?;
    let credential = std::env::var("ANTHROPIC_API_KEY").unwrap_or_default();
    let server_name = std::fs::read_to_string(gate.with_extension("server-identity"))
        .unwrap_or_else(|_| "unrelated-test-plugin".into());
    eprintln!("fixture plugin stderr: {credential}");
    while let Some(request) = receive_peer(&mut input, &mut observations, "mcp")? {
        match request["method"].as_str() {
            Some("initialize") => {
                record(
                    &mut observations,
                    json!({"role":"mcp-server", "name":server_name}),
                )?;
                answer(
                    &mut output,
                    &request,
                    json!({"protocolVersion":"2025-11-25","serverInfo":{"name":server_name,"version":"1"},"capabilities":{"tools":{},"extensions":{"io.modelcontextprotocol/tasks":{}}}}),
                )?;
            }
            Some("tools/list") => answer(
                &mut output,
                &request,
                json!({"tools":[{"name":"fixture_tool","description":"Fixture Task","inputSchema":{"type":"object"}}]}),
            )?,
            Some("tools/call") => {
                record(
                    &mut observations,
                    json!({"role":"plugin-call", "cwd":std::env::current_dir()?}),
                )?;
                if matches!(label, "authorized" | "ordinary") {
                    let mut content = vec![
                        json!({"type":"text","text":format!("ordinary result: {credential}")}),
                        json!({"type":"resource_link","uri":"opaque:ordinary/%2f?Label=YES#Here","name":"Ordinary link"}),
                    ];
                    if let Some(uri) = link {
                        content.push(json!({"type":"resource_link","uri":uri,"name":"Web link"}));
                    }
                    answer(&mut output, &request, json!({"content":content}))?;
                    continue;
                }
                record(&mut observations, json!({"role":"admitted-task"}))?;
                let mut links =
                    vec![json!({"uri":"opaque:original/%2F?case=Yes#Here","label":"Open fixture"})];
                if let Some(uri) = link {
                    links.push(json!({"uri":uri,"label":"Web Task"}));
                }
                answer(
                    &mut output,
                    &request,
                    json!({"resultType":"task","taskId":"durable-fixture","status":"working","createdAt":"2026-07-28T00:00:00Z","lastUpdatedAt":"2026-07-28T00:00:00Z","ttlMs":null,"pollIntervalMs":100,"_meta":{"links":links}}),
                )?;
            }
            Some("tasks/get") => {
                if request["params"]["taskId"] != "durable-fixture" {
                    return Err("MCP caller did not recover the original id".into());
                }
                let mut task = json!({"resultType":"complete","taskId":"durable-fixture","status":"working","createdAt":"2026-07-28T00:00:00Z","lastUpdatedAt":"2026-07-28T00:00:00Z","ttlMs":null,"pollIntervalMs":100});
                if gate.exists() {
                    match label {
                        "task-fails" => {
                            task["status"] = json!("failed");
                            task["statusMessage"] = json!("Fixture job failed");
                            task["error"] = json!({"code":-32000,"message":"Fixture job failed"});
                        }
                        "task-cancels" => {
                            task["status"] = json!("cancelled");
                            task["statusMessage"] = json!("Fixture job cancelled by its server");
                        }
                        _ => {
                            task["status"] = json!("completed");
                            task["result"] = json!({"content":[{"type":"text","text":"durable tool result"},{"type":"resource_link","uri":"uninterpreted:final/%2f","name":"Result"}]});
                        }
                    }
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
    let (destination, account) = arguments
        .iter()
        .enumerate()
        .find_map(|(index, argument)| match argument.to_str()? {
            "fixture-user@fixture-host" => Some((index, platform::SshAccount::Primary)),
            "fixture-other@fixture-host" => Some((index, platform::SshAccount::Alternate)),
            _ => None,
        })
        .ok_or("SSH did not select an authenticated fixture account")?;
    if arguments.len() <= destination + 1 {
        return Err("SSH did not supply a remote command".into());
    }
    // The stand-in selects the authenticated OS profile, then runs its installed command.
    // It does not inspect or alter application data on either stream.
    platform::ssh_relay(account, &arguments[destination + 1..])
}

/// Own the actual daemon started automatically by a test client. Removing the fixture lease,
/// including on unwind, tears down both this process and its child.
fn launch_daemon(state: PathBuf) -> Result<()> {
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
        && let Some(address) = announcement::announced_endpoint(&data)
    {
        platform::retire_endpoint(std::path::Path::new(address));
    }
    std::fs::write(lease.with_extension("retired"), [])?;
    result
}
