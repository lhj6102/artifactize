//! ACP executable shared by the adapter contract tests. Only sends standard ACP wire.
use serde_json::{Value, json};
use std::io::{BufRead, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cwd = std::env::current_dir()?;
    let observation = json!({
        "cwd": cwd,
        "empty": std::fs::read_dir(&cwd)?.next().is_none(),
        "absolutePath": std::env::var_os("PATH").is_none_or(|path| std::env::split_paths(&path).all(|entry| entry.is_absolute())),
    });
    if let Some(path) = std::env::var_os("OBSERVATIONS") {
        let mut file = std::fs::File::options()
            .append(true)
            .create(true)
            .open(path)?;
        writeln!(file, "{observation}")?;
    }
    if std::env::args().any(|argument| argument == "--login") {
        println!(
            "Open https://accounts.google.com/o/oauth2/v2/auth?redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback"
        );
        std::io::stdout().flush()?;
        let mut code = String::new();
        std::io::stdin().read_line(&mut code)?;
        if code.trim() != "contract-native-code" {
            return Err("fixture received the wrong code".into());
        }
        return Ok(());
    }
    if std::env::args().any(|argument| argument == "--version") {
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
                json!({"protocolVersion":1,"agentCapabilities":{"loadSession":true,"auth":{"logout":{}}}})
            }
            "session/new" => {
                json!({"sessionId":"fixture", "models": {"currentModelId":"fixture-model", "availableModels":[{"modelId":"fixture-model", "name":"Fixture"}]}})
            }
            "session/prompt" => {
                let update = |update| {
                    println!(
                        "{}",
                        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":update}})
                    )
                };
                update(
                    json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"one "}}),
                );
                let (left, right) = secret.split_at(secret.len() / 2);
                update(
                    json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":left}}),
                );
                update(
                    json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":right}}),
                );
                update(
                    json!({"sessionUpdate":"plan","entries":[{"content":format!("two {secret}"),"priority":"high","status":"completed"}]}),
                );
                update(
                    json!({"sessionUpdate":"tool_call","toolCallId":"c","title":"three","kind":"read","status":"completed","content":[{"type":"content","content":{"type":"text","text":"x".repeat(300_000)}}]}),
                );
                update(
                    json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"four"}}),
                );
                json!({"stopReason":"end_turn"})
            }
            "logout" => json!({}),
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
