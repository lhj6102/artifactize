//! Native agent and tool fixture. Inputs and observations use only the subprocess seam.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    io::{BufRead, Write},
    path::PathBuf,
    process::Command,
};

mod acp_sign_in;
mod observe;
mod saved_claude_pi;
mod saved_codex;
mod session_state;
use observe::observe;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    observe("entry", json!("chosen fixture"))?;
    if std::env::args()
        .any(|arg| matches!(arg.as_str(), "--from-project" | "--terminal-auth-canary"))
    {
        observe("disallowed-client-command", json!(true))?;
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.iter().any(|argument| argument == "--native-tool") {
        println!("{}", std::env::current_dir()?.display());
        return Ok(());
    }
    if args.iter().any(|argument| argument == "--login") {
        println!(
            "Open https://accounts.google.com/o/oauth2/v2/auth?redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback"
        );
        std::io::stdout().flush()?;
        // Like a CLI that reads until its input ends: the sign-in must close it after the code.
        let mut code = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut code)?;
        observe("login", json!(code.trim()))?;
        if code.trim() != "contract-native-code" {
            return Err("fixture received the wrong code".into());
        }
        return Ok(());
    }
    // Claude Code's own sign-in commands, its sign-in kept as a file beside the observations.
    if args.first().is_some_and(|argument| argument == "auth") {
        let signed_in = PathBuf::from(std::env::var_os("OBSERVATIONS").ok_or("no OBSERVATIONS")?)
            .with_file_name("claude-signed-in");
        observe("auth", json!(args))?;
        match args.get(1).map(String::as_str) {
            Some("status") if signed_in.exists() => {
                println!(
                    r#"{{"loggedIn":true,"authMethod":"claude.ai","email":"person@example.com"}}"#
                );
            }
            Some("status") => {
                println!(r#"{{"loggedIn":false,"authMethod":"none"}}"#);
                std::process::exit(1);
            }
            Some("login") => {
                println!(
                    "If the browser did not open, visit: https://claude.example/oauth/authorize?code=true"
                );
                print!("Paste code here if prompted > ");
                std::io::stdout().flush()?;
                let mut code = String::new();
                std::io::stdin().read_line(&mut code)?;
                if code.trim() != "good-code" {
                    eprintln!("Login failed: That code was not accepted.");
                    std::process::exit(1);
                }
                std::fs::write(&signed_in, "")?;
                println!("Login successful.");
            }
            Some("logout") => {
                let _ = std::fs::remove_file(&signed_in);
                println!("Successfully logged out.");
            }
            _ => std::process::exit(2),
        }
        return Ok(());
    }
    let version = PathBuf::from(std::env::var_os("OBSERVATIONS").ok_or("no OBSERVATIONS")?)
        .with_file_name("installed-version");
    if args == ["update"] {
        observe("update", json!(args))?;
        std::fs::write(version, "2.1.332")?;
        return Ok(());
    }
    if args.iter().any(|argument| argument == "--version") {
        observe("version", json!(args))?;
        println!(
            "contract-agent {}",
            std::fs::read_to_string(version).unwrap_or_else(|_| "2.0.0".into())
        );
        return Ok(());
    }
    if args == ["login", "status"] && std::env::var_os("CODEX_HOME").is_some() {
        println!("Logged in using ChatGPT");
        return Ok(());
    }
    if args == ["serve-fixture-codex-daemon"] {
        return saved_codex::serve();
    }
    if args.first().is_some_and(|arg| arg == "app-server") {
        return saved_codex::app_server(&args[1..]);
    }
    if let Some(result) = saved_claude_pi::dispatch(&args) {
        return result;
    }
    if args.iter().any(|argument| argument == "stream-json") {
        return claude_stream(&args);
    }
    let secret = std::env::var("CHOSEN_SECRET").unwrap_or_default();
    if args.iter().any(|arg| arg == "--acp-sign-in") {
        return acp_sign_in::serve();
    }
    if args.iter().any(|arg| arg == "--session-state") {
        return session_state::serve(&secret);
    }
    let saved_case = args.iter().any(|arg| arg == "--saved-sessions");
    let mut resumed = false;
    let mut lines = std::io::stdin().lock().lines();
    while let Some(line) = lines.next() {
        let request: Value = serde_json::from_str(&line?)?;
        if request["jsonrpc"] != "2.0" {
            return Err("expected JSON-RPC 2.0 on every ACP frame".into());
        }
        let Some(method) = request["method"].as_str() else {
            if request["id"] == "historical-permission" {
                observe(
                    "replay-permission",
                    request["result"]["outcome"]["outcome"].clone(),
                )?;
            }
            continue;
        };
        let result = match method {
            "initialize" => {
                assert_eq!(request["params"]["protocolVersion"], 1);
                observe("status", json!(args))?;
                let rich = !args.iter().any(|arg| arg == "--text-only");
                let mut capabilities = json!({"loadSession":true,"auth":{"logout":{}},
                    "promptCapabilities":{"image":rich,"audio":args.iter().any(|arg| arg == "--audio"),"embeddedContext":rich}});
                if saved_case {
                    capabilities["sessionCapabilities"] =
                        json!({"list":{}, "resume":{}, "close":{}});
                }
                if args.iter().any(|arg| arg == "--mcp-capabilities") {
                    capabilities["mcpCapabilities"] = json!({"http":true, "sse":true});
                }
                json!({"protocolVersion":1,"agentCapabilities":capabilities})
            }
            "session/new" => {
                let declared = PathBuf::from(
                    request["params"]["cwd"]
                        .as_str()
                        .ok_or("missing session/new cwd")?,
                );
                let location = std::fs::canonicalize(&declared).unwrap_or(declared);
                observe("session/new", json!(location))?;
                observe("mcp-new", request["params"]["mcpServers"].clone())?;
                json!({"sessionId":"fixture", "models": {"currentModelId":"fixture-model", "availableModels":[{"modelId":"fixture-model", "name":"Fixture"}]}})
            }
            "session/list" if saved_case => {
                let params = &request["params"];
                let cwd = params["cwd"].as_str().ok_or("missing list cwd")?;
                assert_eq!(
                    std::fs::canonicalize(cwd)?,
                    std::fs::canonicalize(std::env::current_dir()?)?
                );
                if params["cursor"] == "recent-next" {
                    json!({"sessions":[{"sessionId":"fixture", "cwd":cwd,"title":"Terminal plan"}]})
                } else {
                    let mut sessions = vec![
                        json!({"sessionId":"outside", "cwd":PathBuf::from(cwd).join("outside")}),
                    ];
                    sessions.extend(
                        (0..110).map(|i| json!({"sessionId":format!("additional-{i}"), "cwd":cwd})),
                    );
                    json!({"sessions":sessions,"nextCursor":"recent-next"})
                }
            }
            "session/close" => {
                let id = &request["params"]["sessionId"];
                observe("session/close", id.clone())?;
                if !saved_case || id == "never-acknowledges" {
                    // Keep the pipe open but deliberately do not reply to this request.
                    continue;
                }
                json!({})
            }
            "session/load" | "session/resume" if saved_case => {
                assert_eq!(request["params"]["sessionId"], "fixture");
                resumed = method == "session/resume";
                observe(
                    method,
                    json!({"session":"fixture","cwd":request["params"]["cwd"]}),
                )?;
                observe(
                    if resumed { "mcp-resume" } else { "mcp-load" },
                    request["params"]["mcpServers"].clone(),
                )?;
                if !resumed {
                    for (session, kind, text) in [
                        ("fixture", "user_message_chunk", "Earlier question"),
                        ("other", "agent_message_chunk", "unrelated history"),
                        ("fixture", "agent_message_chunk", "Earlier reply: "),
                        ("fixture", "agent_message_chunk", &secret),
                    ] {
                        println!(
                            "{}",
                            json!({"jsonrpc":"2.0","method":"session/update","params":{
                                "sessionId":session,"update":{"sessionUpdate":kind,"content":{"type":"text","text":text}}
                            }})
                        );
                    }
                    // What the saved session kept of its tool calls: a command's output and
                    // exit, and an edit's two diffs.
                    for update in [
                        json!({"sessionUpdate":"tool_call","toolCallId":"old-command","title":"cargo build","kind":"execute",
                            "status":"in_progress","content":[{"type":"terminal","terminalId":"old-terminal"}]}),
                        json!({"sessionUpdate":"tool_call_update","toolCallId":"old-command",
                            "_meta":{"terminal_output_delta":{"terminal_id":"old-terminal","data":format!("built with {secret}\n")}}}),
                        json!({"sessionUpdate":"tool_call_update","toolCallId":"old-command","status":"completed",
                            "_meta":{"terminal_exit":{"terminal_id":"old-terminal","exit_code":0,"signal":null}}}),
                        json!({"sessionUpdate":"tool_call","toolCallId":"old-edit","title":"Edit two files","kind":"edit",
                        "status":"completed","content":[
                            {"type":"diff","path":"a.rs","oldText":"a","newText":"b"},
                            {"type":"diff","path":"b.rs","oldText":"c","newText":"d"},
                            {"type":"content","content":{"type":"image","mimeType":"image/png","data":"aW1n"}},
                            {"type":"content","content":{"type":"audio","mimeType":"audio/wav","data":"d2F2"}},
                            {"type":"content","content":{"type":"resource","resource":{"uri":"edit.txt","text":"Saved edit notes"}}},
                        ]}),
                        json!({"sessionUpdate":"tool_call_update","toolCallId":"old-edit","content":[]}),
                        json!({"sessionUpdate":"tool_call_update","toolCallId":"old-unannounced","content":[{"type":"content","content":{"type":"text","text":"Saved late result"}}]}),
                        json!({"sessionUpdate":"agent_thought_chunk","content":{"type":"audio","mimeType":"audio/wav","data":"d2F2"}}),
                        json!({"sessionUpdate":"agent_message_chunk","content":{"type":"resource","resource":{"uri":"saved.txt","text":"Saved attachment"}}}),
                        json!({"sessionUpdate":"agent_message_chunk","content":{"type":"resource_link","uri":"fixture:notes","name":"Saved link"}}),
                        json!({"sessionUpdate":"user_message_chunk","content":{"type":"image","mimeType":"image/png","data":STANDARD.encode(format!("Image with {secret}"))}}),
                        json!({"sessionUpdate":"agent_thought_chunk","content":{"type":"audio","mimeType":"audio/wav","data":"d2F2".repeat(512 * 1024)}}),
                        json!({"sessionUpdate":"agent_message_chunk","content":{"type":"resource","resource":{"uri":"saved-big.bin","blob":"Ymxv".repeat(512 * 1024)}}}),
                    ] {
                        println!(
                            "{}",
                            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":update}})
                        );
                    }
                    println!(
                        "{}",
                        json!({"jsonrpc":"2.0","id":"historical-permission","method":"session/request_permission","params":{
                            "sessionId":"fixture","toolCall":{"toolCallId":"old-edit","title":"Edit a file","kind":"edit"},
                            "options":[{"optionId":"yes","name":"Allow","kind":"allow_once"}]
                        }})
                    );
                    // More display updates than the host should retain from a single replay.
                    for i in 0..2_100 {
                        println!(
                            "{}",
                            json!({"jsonrpc":"2.0","method":"session/update","params":{
                                "sessionId":"fixture","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":format!("History record {i}.")}}
                            }})
                        );
                    }
                }
                json!({})
            }
            "session/prompt" => {
                let prompt = request["params"]["prompt"][0]["text"].as_str().unwrap();
                if prompt.starts_with("attachments") {
                    observe("prompt-blocks", request["params"]["prompt"].clone())?;
                }
                if let Some(count) = prompt.strip_prefix("fail ") {
                    let count: usize = count.parse()?;
                    eprint!("{}", "x".repeat(count));
                    eprintln!("fixture stderr: {secret}");
                    std::io::stderr().flush()?;
                    println!(
                        "{}",
                        json!({"jsonrpc":"2.0","id":request["id"],"error":{
                            "code": -32001, "message": format!("fixture RPC error: {secret} {}", "x".repeat(count)),
                            "data": {"additionalDetails": format!("Agent diagnostic: {secret} {}", "d".repeat(count)), "opaque-rpc-data": {"nested": secret}},
                        }})
                    );
                    std::io::stdout().flush()?;
                    continue;
                }
                let native_tool = if let Some(tool) = std::env::var_os("FIXTURE_TOOL") {
                    let output = Command::new(tool).arg("--native-tool").output()?;
                    output
                        .status
                        .success()
                        .then(|| String::from_utf8(output.stdout))
                        .transpose()?
                        .map(|text| PathBuf::from(text.trim()))
                } else {
                    None
                };
                observe(
                    "prompt",
                    json!({
                        "args": args,
                        "configured": std::env::var("LAUNCH_CONFIG").ok(),
                        "secretOrigin": match secret.as_str() {
                            "explicit-contract-secret-880fd" => "user state",
                            "decoy-contract-secret-00469" => "repository",
                            _ => "unset or unknown",
                        },
                        "nativeToolCwd": native_tool,
                        "path": std::env::var("PATH").ok(),
                    }),
                )?;
                let update = |update| {
                    println!(
                        "{}",
                        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":update}})
                    )
                };
                let prose = |text: &str| {
                    update(
                        json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}),
                    )
                };
                if saved_case {
                    assert!(resumed);
                    assert_eq!(request["params"]["sessionId"], "fixture");
                    prose("A new reply in the same native session");
                } else if let Some(count) = prompt.strip_prefix("wide ") {
                    wide_events(&update, secret.as_str(), count.parse()?);
                } else if prompt == "tool content" {
                    tool_content_events(&update, &prose, &secret)?;
                } else if prompt == "oversized message content" {
                    let data = "aW1n".repeat(512 * 1024);
                    for content in [
                        json!({"type":"image", "mimeType":"image/png", "data":data}),
                        json!({"type":"audio", "mimeType":"audio/wav", "data":data}),
                        json!({"type":"resource", "resource":{"uri":"oversized.bin", "blob":data}}),
                    ] {
                        update(json!({"sessionUpdate":"agent_message_chunk", "content":content}));
                    }
                } else if let Some(origin) = prompt.strip_prefix("message content ") {
                    message_content_events(&update, &secret, origin);
                } else if prompt == "nothing in the repository configures ACP" {
                    prose("independent conversation");
                } else if prompt == "stop-late fixture" {
                    prose("Ready to stop");
                    std::io::stdout().flush()?;
                    // Wait for Stop, then ask for a permission and send an update past the
                    // client's cancellation grace before ending the turn.
                    for line in lines.by_ref() {
                        let frame: Value = serde_json::from_str(&line?)?;
                        if frame["method"] == "session/cancel" {
                            break;
                        }
                    }
                    println!(
                        "{}",
                        json!({"jsonrpc":"2.0","id":"late-permission","method":"session/request_permission","params":{
                            "sessionId":"fixture","toolCall":{"toolCallId":"late-edit","title":"Edit after Stop","kind":"edit"},
                            "options":[{"optionId":"yes","name":"Allow","kind":"allow_once"}]
                        }})
                    );
                    std::io::stdout().flush()?;
                    let reply: Value =
                        serde_json::from_str(&lines.next().ok_or("no permission reply")??)?;
                    observe(
                        "late-permission",
                        reply["result"]["outcome"]["outcome"].clone(),
                    )?;
                    std::thread::sleep(std::time::Duration::from_secs(4));
                    prose("Update after the grace period");
                    std::io::stdout().flush()?;
                    println!(
                        "{}",
                        json!({"jsonrpc":"2.0","id":request["id"],"result":{"stopReason":"cancelled"}})
                    );
                    std::io::stdout().flush()?;
                    continue;
                } else {
                    ordered_events(&update, &prose, &secret);
                }
                json!({"stopReason":"end_turn"})
            }
            "logout" => {
                observe("logout", json!(args))?;
                json!({})
            }
            _ => continue,
        };
        println!(
            "{}",
            json!({"jsonrpc":"2.0","id":request["id"],"result":result})
        );
        std::io::stdout().flush()?;
    }
    Ok(())
}

/// Two agent messages told apart by their IDs, the first interrupted by a thought and carrying
/// an image, an image whose bytes hold the secret, and the second a link.
fn message_content_events(update: &impl Fn(Value), secret: &str, origin: &str) {
    use base64::Engine as _;
    let hidden = base64::engine::general_purpose::STANDARD.encode(format!("PNG pixels {secret}"));
    for (kind, id, content) in [
        (
            "user_message_chunk",
            "u1",
            json!({"type":"image","mimeType":"image/png","data":"dXNlcg=="}),
        ),
        (
            "agent_message_chunk",
            "m1",
            json!({"type":"text","text":"First message "}),
        ),
        (
            "agent_thought_chunk",
            "t1",
            json!({"type":"text","text":"thinking"}),
        ),
        (
            "agent_thought_chunk",
            "t1",
            json!({"type":"audio","mimeType":"audio/wav","data":"d2F2"}),
        ),
        (
            "agent_message_chunk",
            "m1",
            json!({"type":"text","text":"continues."}),
        ),
        (
            "agent_message_chunk",
            "m1",
            json!({"type":"image","mimeType":"image/png","data":"aW1n","uri":format!("{origin}/image.png")}),
        ),
        (
            "agent_message_chunk",
            "m1",
            json!({"type":"image","mimeType":"image/png","data":hidden}),
        ),
        (
            "agent_message_chunk",
            "m2",
            json!({"type":"text","text":"Second message."}),
        ),
        (
            "agent_message_chunk",
            "m2",
            json!({"type":"resource","resource":{"uri":"note.txt","mimeType":"text/plain","text":"Agent note"}}),
        ),
        (
            "agent_message_chunk",
            "m2",
            json!({"type":"resource_link","uri":format!("{origin}/guide"),"name":"guide"}),
        ),
    ] {
        update(json!({"sessionUpdate":kind,"messageId":id,"content":content}));
    }
}

fn wide_events(update: &impl Fn(Value), secret: &str, count: usize) {
    let wide = format!("fixture {secret} {}", "x".repeat(count));
    for kind in ["agent_message_chunk", "agent_thought_chunk"] {
        update(json!({"sessionUpdate":kind,"content":{"type":"text","text":wide}}));
    }
    update(
        json!({"sessionUpdate":"plan","entries":[{"content":wide,"priority":wide,"status":"pending"}]}),
    );
    for kind in ["tool_call", "tool_call_update"] {
        update(json!({
            "sessionUpdate":kind, "toolCallId":wide,
            "title":wide, "kind":"edit", "status":"completed",
            "locations":[{"path":wide, "line":2}],
            "content":[
                {"type":"content", "content":{"type":"text", "text":wide}},
                {"type":"diff", "path":wide, "oldText":wide, "newText":wide}
            ],
        }));
    }
    update(
        json!({"sessionUpdate":"config_option_update", "configOptions":[
            {"type":"select", "id":format!("fixture {secret}"), "name":"secret id", "currentValue":"hidden"},
            {"type":"select", "id":"x".repeat(count), "name":"wide id", "currentValue":"hidden"},
            {"type":"select", "id":"mode", "name":wide, "currentValue":wide,
             "options":[{"value":secret,"name":"secret value"},
                        {"value":"x".repeat(count),"name":"wide value"},
                        {"value":"visible","name":wide,"description":wide}]}
        ]}),
    );
    println!(
        "{}",
        json!({
            "jsonrpc":"2.0", "id":wide, "method":"session/request_permission",
            "params":{"sessionId":"fixture",
                "toolCall":{"title":wide,"kind":"edit",
                    "locations":[{"path":format!("fixture/{secret}/permission"),"line":3}],
                    "rawInput":{"description":wide}
                },
                "options":[{"optionId":secret,"name":"secret permission choice","kind":"allow_once"},
                           {"optionId":"x".repeat(count),"name":"wide permission choice","kind":"allow_once"},
                           {"optionId":"no","name":wide,"kind":"reject_once"}]
            },
        })
    );
    // Keep an update after the permission request so deferring permissions to turn end is observable.
    update(json!({"sessionUpdate":"current_mode_update", "currentModeId":wide}));
}

/// What agents report about tool calls beyond text: a command's live output (split across a
/// secret, in both adapters' conventions) and exit code, several diffs and media, a permission
/// request about a call, a cleared result and an update for a call never announced.
fn tool_content_events(
    update: &impl Fn(Value),
    prose: &impl Fn(&str),
    secret: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let (left, right) = secret.split_at(secret.len() / 2);
    update(
        json!({"sessionUpdate":"tool_call","toolCallId":"cmd","title":"cargo test","kind":"execute",
        "status":"in_progress","content":[{"type":"terminal","terminalId":"terminal-cmd"}]}),
    );
    update(
        json!({"sessionUpdate":"tool_call_update","toolCallId":"cmd",
        "_meta":{"terminal_output_delta":{"terminal_id":"terminal-cmd","data":format!("running {left}")}}}),
    );
    update(
        json!({"sessionUpdate":"tool_call_update","toolCallId":"cmd",
        "_meta":{"terminal_output":{"terminal_id":"terminal-cmd","data":format!("{right} done\n")}}}),
    );
    // The command cannot finish before the caller has seen its live output.
    std::io::stdout().flush()?;
    let marker = PathBuf::from(std::env::var_os("OBSERVATIONS").ok_or("missing fixture log")?)
        .with_extension("terminal-seen");
    let due = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !marker.is_file() {
        if std::time::Instant::now() >= due {
            return Err("live command output was not observed before completion".into());
        }
        std::thread::park_timeout(std::time::Duration::from_millis(10));
    }
    update(
        json!({"sessionUpdate":"tool_call_update","toolCallId":"cmd","status":"failed",
        "_meta":{"terminal_exit":{"terminal_id":"terminal-cmd","exit_code":2,"signal":null}}}),
    );
    update(
        json!({"sessionUpdate":"tool_call","toolCallId":"edit","title":"Edit two files","kind":"edit",
        "status":"pending","content":[
            {"type":"content","content":{"type":"text","text":"Two edits"}},
            {"type":"diff","path":"a.rs","oldText":"a","newText":"b"},
            {"type":"diff","path":"b.rs","oldText":null,"newText":"new"},
            {"type":"content","content":{"type":"image","mimeType":"image/png","data":"aW1n"}},
            {"type":"content","content":{"type":"audio","mimeType":"audio/wav","data":"d2F2"}},
            {"type":"content","content":{"type":"resource_link","uri":"https://example.com/guide","name":"guide","title":"Guide"}},
            {"type":"content","content":{"type":"resource","resource":{"uri":"file:///notes.md","mimeType":"text/markdown","text":"# Notes"}}},
        ]}),
    );
    println!(
        "{}",
        json!({"jsonrpc":"2.0","id":"edit-permission","method":"session/request_permission","params":{
            "sessionId":"fixture",
            "toolCall":{"toolCallId":"edit","title":"Edit two files","kind":"edit","status":"pending",
                "content":[{"type":"diff","path":"a.rs","oldText":"a","newText":"b"}]},
            "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"}],
        }})
    );
    update(
        json!({"sessionUpdate":"tool_call_update", "toolCallId":"edit", "status":"in_progress", "content":[
            {"type":"content", "content":{"type":"image", "mimeType":"image/png", "data":STANDARD.encode(format!("Tool image containing {secret}"))}},
            {"type":"content", "content":{"type":"resource", "resource":{"uri":"tool-big.bin", "blob":"Ymxv".repeat(512 * 1024)}}},
            {"type":"content", "content":{"type":"audio", "mimeType":"audio/wav", "data":"d2F2"}},
        ]}),
    );
    update(
        json!({"sessionUpdate":"tool_call_update","toolCallId":"edit","status":"completed","content":[]}),
    );
    update(
        json!({"sessionUpdate":"tool_call_update","toolCallId":"unannounced","status":"completed",
        "content":[{"type":"content","content":{"type":"text","text":"late"}}]}),
    );
    prose("done");
    Ok(())
}

fn ordered_events(update: &impl Fn(Value), prose: &impl Fn(&str), secret: &str) {
    let (left, right) = secret.split_at(secret.len() / 2);
    prose(&format!("one {left}"));
    prose(&format!("{right} second "));
    update(
        json!({"sessionUpdate":"plan","entries":[{"content":format!("two {secret}"),"priority":"high","status":"completed"}]}),
    );
    for (call_id, count) in [("smaller", 2 * 1024 * 1024), ("larger", 4 * 1024 * 1024)] {
        let output = format!("tool detail {secret} {}", "x".repeat(count));
        update(
            json!({"sessionUpdate":"tool_call","toolCallId":call_id,"title":"three","kind":"read","status":"completed", "locations":[{"path":"source.rs","line":7}], "unparsedFixtureField":"opaque-wire-only-field", "content":[{"type":"content","content":{"type":"text","text":output}}]}),
        );
    }
    prose("four");
}

/// Claude's wire, not ACP: the contract only succeeds if the real bridge translates it.
fn claude_stream(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let selector = args
        .windows(2)
        .find(|pair| matches!(pair[0].as_str(), "--session-id" | "--resume"));
    let Some([flag, id]) = selector else {
        return Err("missing Claude session selection".into());
    };
    observe("claude-stream", json!({"flag": flag, "id": id}))?;
    let mut lines = std::io::stdin().lock().lines();
    while let Some(line) = lines.next() {
        let input: Value = serde_json::from_str(&line?)?;
        match input["type"].as_str() {
            Some("control_request") => {
                if input["request"]["subtype"] == "interrupt" {
                    println!(
                        "{}",
                        json!({"type":"system", "subtype":"local_command_output", "content":"Final Claude update during Stop"})
                    );
                    println!(
                        "{}",
                        json!({"type":"result", "subtype":"success", "terminal_reason":"aborted_tools"})
                    );
                    std::io::stdout().flush()?;
                    continue;
                }
                if input["request"]["subtype"] == "initialize"
                    && std::env::var_os("OBSERVATIONS").is_some_and(|path| {
                        PathBuf::from(path)
                            .with_file_name("claude-startup-error")
                            .exists()
                    })
                {
                    if std::env::var("CLAUDE_CODE_STARTUP_FAILURE_RESULTS").as_deref() != Ok("1") {
                        return Err("structured startup results weren't requested".into());
                    }
                    println!(
                        "{}",
                        json!({"type":"result", "subtype":"error_during_execution", "is_error":true,
                        "startup_failure_reason":"cwd_unavailable", "errors":["Working directory is unavailable to Claude Code."]})
                    );
                    std::io::stdout().flush()?;
                    return Ok(());
                }
                println!(
                    "{}",
                    json!({"type":"control_response", "response":{
                        "subtype":"success", "request_id":input["request_id"], "response":{
                            "models":[{"value":"claude-fixture","displayName":"Fixture Claude","description":"Contract fixture"}],
                            "model":"claude-fixture", "account":{"email":"person@example.com","subscriptionType":"max"}
                        }
                    }})
                );
            }
            Some("user") => {
                observe("claude-prompt", input["message"]["content"].clone())?;
                if input["message"]["content"]
                    .to_string()
                    .contains("Ask about checkout")
                {
                    let contradictory = input["message"]["content"]
                        .to_string()
                        .contains("with a different native tool");
                    let announced = if contradictory {
                        "Read"
                    } else {
                        "AskUserQuestion"
                    };
                    println!(
                        "{}",
                        json!({"type":"stream_event", "session_id":id, "event":{
                            "type":"content_block_start", "index":0,
                            "content_block":{"type":"tool_use", "id":"tool-question", "name":announced, "input":{}}
                        }})
                    );
                    println!(
                        "{}",
                        json!({"type":"control_request", "request_id":"fixture-question", "request": {
                            "subtype":"can_use_tool", "tool_name":"AskUserQuestion", "tool_use_id":"tool-question",
                            "input":{"questions":[{"header":"Checkout", "question":"Which checkout?", "multiSelect":false,
                                "options":[{"label":"This checkout", "description":"Use the active checkout"}]}]}
                        }})
                    );
                    std::io::stdout().flush()?;
                    let reply: Value =
                        serde_json::from_str(&lines.next().ok_or("missing Claude answer")??)?;
                    assert_eq!(reply["response"]["request_id"], "fixture-question");
                    let response = &reply["response"]["response"];
                    if contradictory
                        || input["message"]["content"]
                            .to_string()
                            .contains("then cancel")
                        || input["message"]["content"]
                            .to_string()
                            .contains("then stop")
                    {
                        assert_eq!(response["behavior"], "deny");
                    } else {
                        assert_eq!(response["behavior"], "allow");
                        assert_eq!(
                            response["updatedInput"]["answers"]["Which checkout?"],
                            "This checkout"
                        );
                    }
                }
                let text = input["message"]["content"][0]["text"]
                    .as_str()
                    .unwrap_or_default();
                let result = |text: &str| json!({"type":"result", "subtype":"success", "session_id":id, "result":text, "is_error":false});
                match text {
                    "result-only fixture" => println!("{}", result("Reply present only in result")),
                    "/local-fixture" => {
                        println!(
                            "{}",
                            json!({"type":"system", "subtype":"local_command_output", "content":"Output from local command"})
                        );
                        println!(
                            "{}",
                            json!({"type":"result", "subtype":"success", "session_id":id, "is_error":false})
                        );
                    }
                    "stop-drain fixture" => {
                        println!(
                            "{}",
                            json!({"type":"system", "subtype":"local_command_output", "content":"Claude is ready to stop"})
                        );
                    }
                    "auth-failed fixture" => {
                        println!(
                            "{}",
                            json!({"type":"assistant", "error":"authentication_failed", "message":{"content":[]}})
                        );
                        println!(
                            "{}",
                            json!({"type":"result", "subtype":"error_during_execution", "is_error":true, "errors":["Claude CLI credentials expired."]})
                        );
                    }
                    "rate-limited fixture" => {
                        println!(
                            "{}",
                            json!({"type":"rate_limit_event", "rate_limit_info":{"status":"rejected", "resetsAt":1_900_000_000, "rateLimitType":"five_hour"}})
                        );
                        println!(
                            "{}",
                            json!({"type":"assistant", "error":"rate_limit", "message":{"content":[]}})
                        );
                        println!(
                            "{}",
                            json!({"type":"result", "subtype":"error_during_execution", "is_error":true})
                        );
                    }
                    _ => {
                        println!(
                            "{}",
                            json!({"type":"stream_event", "session_id":id, "event": {
                                "type":"content_block_delta", "index":0, "delta":{"type":"text_delta","text":"Bundled Claude answer"}
                            }})
                        );
                        println!("{}", result("Bundled Claude answer"));
                    }
                }
            }
            _ => return Err("unexpected Claude wire input".into()),
        }
        std::io::stdout().flush()?;
    }
    Ok(())
}
