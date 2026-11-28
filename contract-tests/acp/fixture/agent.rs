//! Native agent and tool fixture. Inputs and observations use only the subprocess seam.
use serde_json::{Value, json};
use std::{
    io::{BufRead, Write},
    path::PathBuf,
    process::Command,
};

mod observe;
use observe::observe;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    observe("entry", json!("chosen fixture"))?;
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
        let mut code = String::new();
        std::io::stdin().read_line(&mut code)?;
        observe("login", json!(code.trim()))?;
        if code.trim() != "contract-native-code" {
            return Err("fixture received the wrong code".into());
        }
        return Ok(());
    }
    if args.iter().any(|argument| argument == "--version") {
        observe("version", json!(args))?;
        println!("contract-agent 2.0.0");
        return Ok(());
    }
    let secret = std::env::var("CHOSEN_SECRET").unwrap_or_default();
    for line in std::io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line?)?;
        let Some(method) = request["method"].as_str() else {
            continue;
        };
        let result = match method {
            "initialize" => {
                assert_eq!(request["params"]["protocolVersion"], 1);
                observe("status", json!(args))?;
                json!({"protocolVersion":1,"agentCapabilities":{"loadSession":true}})
            }
            "session/new" => {
                let declared = PathBuf::from(request["params"]["cwd"].as_str().unwrap());
                let location = std::fs::canonicalize(&declared).unwrap_or(declared);
                observe("models", json!(location))?;
                json!({"sessionId":"fixture", "models": {"currentModelId":"fixture-model", "availableModels":[{"modelId":"fixture-model", "name":"Fixture"}]}})
            }
            "session/prompt" => {
                let prompt = request["params"]["prompt"][0]["text"].as_str().unwrap();
                if let Some(count) = prompt.strip_prefix("fail ") {
                    let count: usize = count.parse()?;
                    let (left, right) = secret.split_at(secret.len() / 2);
                    eprint!("{}", "noise ".repeat(100_000));
                    eprintln!("fixture stderr: {secret}");
                    std::io::stderr().flush()?;
                    println!(
                        "{}",
                        json!({"jsonrpc":"2.0","id":request["id"],"error":{
                            "code": -32001, "message": format!("fixture RPC error: {secret} {left}\u{0}{right} {}", "x".repeat(count)),
                            "data": {"nested": secret},
                        }})
                    );
                    std::io::stdout().flush()?;
                    continue;
                }
                let native_tool = if std::env::var_os("FIXTURE_TOOL").is_some() {
                    let output = Command::new("acp-contract-tool")
                        .arg("--native-tool")
                        .output()?;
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
                        "absolutePath": std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).all(|entry| entry.is_absolute())),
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
                if let Some(count) = prompt.strip_prefix("wide ") {
                    wide_events(&update, secret.as_str(), count.parse()?);
                } else if prompt == "nothing in the repository configures ACP" {
                    prose("independent conversation");
                } else {
                    ordered_events(&update, &prose, &secret);
                }
                json!({"stopReason":"end_turn"})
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

fn wide_events(update: &impl Fn(Value), secret: &str, count: usize) {
    let wide = format!("fixture {secret} {}", "x".repeat(count));
    for kind in ["agent_message_chunk", "agent_thought_chunk"] {
        update(json!({"sessionUpdate":kind,"content":{"type":"text","text":wide}}));
    }
    update(
        json!({"sessionUpdate":"plan","entries":[{"content":wide,"priority":wide,"status":"pending"}]}),
    );
    update(json!({
        "sessionUpdate":"tool_call_update", "toolCallId":format!("fixture {secret}"),
        "title":format!("fixture {secret}"), "kind":"edit", "status":"completed",
        "locations":[{"path":format!("fixture/{secret}/location"), "line":2}],
        "content":[
            {"type":"content", "content":{"type":"text", "text":format!("fixture {secret}")}},
            {"type":"diff", "path":format!("fixture/{secret}/diff"),
             "oldText":format!("fixture {secret} before"), "newText":format!("fixture {secret} after")}
        ],
    }));
    update(
        json!({"sessionUpdate":"config_option_update", "configOptions":[
            {"type":"select", "id":format!("fixture {secret}"), "name":"hidden option", "currentValue":"hidden"},
            {"type":"select", "id":"mode", "name":format!("fixture {secret}"), "currentValue":secret,
             "options":[{"value":secret,"name":"hidden choice"},
                        {"value":"visible","name":format!("fixture {secret}"),"description":format!("fixture {secret}")}]
            },
        ]}),
    );
    update(
        json!({"sessionUpdate":"current_mode_update", "currentModeId":format!("fixture {secret}")}),
    );
    let (left, right) = secret.split_at(secret.len() / 2);
    println!(
        "{}",
        json!({
            "jsonrpc":"2.0", "id":format!("fixture {secret}"), "method":"session/request_permission",
            "params":{"sessionId":"fixture",
                "toolCall":{"title":format!("fixture {secret}"),"kind":"edit",
                    "locations":[{"path":format!("fixture/{secret}/permission"),"line":3}],
                    "rawInput":{"description":format!("fixture {left}\u{0}{right}")}
                },
                "options":[{"optionId":secret,"name":"hidden permission choice","kind":"allow_once"},
                           {"optionId":"no","name":format!("fixture {secret}"),"kind":"reject_once"}]
            },
        })
    );
}

fn ordered_events(update: &impl Fn(Value), prose: &impl Fn(&str), secret: &str) {
    prose("one ");
    let (left, right) = secret.split_at(secret.len() / 2);
    prose(left);
    prose(right);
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
