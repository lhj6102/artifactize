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
                if prompt == "fail" {
                    eprint!("{}", "noise ".repeat(100_000));
                    eprintln!("fixture stderr: {secret}");
                    std::io::stderr().flush()?;
                    println!(
                        "{}",
                        json!({"jsonrpc":"2.0","id":request["id"],"error":{
                            "code": -32001, "message": format!("fixture RPC error: {secret}"),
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
                prose("one ");
                let (left, right) = secret.split_at(secret.len() / 2);
                prose(left);
                prose(right);
                update(
                    json!({"sessionUpdate":"plan","entries":[{"content":format!("two {secret}"),"priority":"high","status":"completed"}]}),
                );
                for (call_id, count) in [("smaller", 2 * 1024 * 1024), ("larger", 4 * 1024 * 1024)]
                {
                    let output = format!("tool detail {secret} {}", "x".repeat(count));
                    update(
                        json!({"sessionUpdate":"tool_call","toolCallId":call_id,"title":"three","kind":"read","status":"completed", "locations":[{"path":"source.rs","line":7}], "unparsedFixtureField":"opaque-wire-only-field", "content":[{"type":"content","content":{"type":"text","text":output}}]}),
                    );
                }
                prose("four");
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
