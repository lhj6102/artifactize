//! An ACP agent that reports session state: commands, usage, a title, a grouped option and an
//! on/off option, in a turn and again once the turn is over; a `quiet` turn reports nothing.
use super::observe;
use serde_json::{Value, json};
use std::{
    io::{BufRead, Write},
    time::Duration,
};

/// How long after a turn the agent reports again, so the report arrives while it is parked.
const IDLE_REPORT_DELAY: Duration = Duration::from_millis(400);

pub fn serve(secret: &str) -> Result<(), Box<dyn std::error::Error>> {
    let mut fast = false;
    for line in std::io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line?)?;
        let Some(method) = request["method"].as_str() else {
            continue;
        };
        let params = &request["params"];
        let result = match method {
            "initialize" => {
                observe("client-capabilities", params["clientCapabilities"].clone())?;
                json!({"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"systemPrompt":{}}}})
            }
            "session/new" => {
                observe("system-prompt", params["systemPrompt"].clone())?;
                json!({"sessionId":"fixture","configOptions":options(fast)})
            }
            "session/set_config_option" => {
                observe("set-config", params.clone())?;
                if params["configId"] == "fast" {
                    fast = params["value"] == true;
                }
                json!({"configOptions":options(fast)})
            }
            "session/prompt"
                if matches!(
                    params["prompt"][0]["text"].as_str(),
                    Some("quiet" | "park one report")
                ) =>
            {
                json!({"stopReason":"end_turn"})
            }
            "session/prompt" => {
                for report in [
                    json!({"sessionUpdate":"available_commands_update","availableCommands":[
                        {"name":"compact","description":"Compact the conversation","input":{"hint":"[instructions]"}},
                        {"name":"two words","description":"Cannot be typed as a command"},
                        {"name":"compact","description":"A second compact"},
                        {"name":"/review","description":format!("Review with {secret}"),"input":null},
                        {"description":"No name"},
                    ]}),
                    json!({"sessionUpdate":"usage_update","used":1200,"size":200_000,"cost":{"amount":0.5,"currency":"USD"}}),
                    json!({"sessionUpdate":"usage_update","used":"not a number","size":200_000}),
                    json!({"sessionUpdate":"session_info_update","title":format!("Plan   for {secret}")}),
                    json!({"sessionUpdate":"config_option_update","configOptions":options(fast)}),
                    json!({"sessionUpdate":"current_mode_update","currentModeId":"ask"}),
                    json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"reported"}}),
                ] {
                    update(&report);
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
        if method == "session/prompt" && params["prompt"][0]["text"] == "park one report" {
            std::thread::spawn(move || {
                std::thread::sleep(IDLE_REPORT_DELAY);
                update(&json!({"sessionUpdate":"current_mode_update","currentModeId":"ask"}));
            });
        } else if method == "session/prompt" && params["prompt"][0]["text"] != "quiet" {
            std::thread::spawn(move || {
                std::thread::sleep(IDLE_REPORT_DELAY);
                update(
                    &json!({"sessionUpdate":"available_commands_update","availableCommands":[
                        {"name":"plan","description":"Plan the work"}
                    ]}),
                );
                update(&json!({"sessionUpdate":"session_info_update","title":"Parked title"}));
                update(&json!({"sessionUpdate":"usage_update","used":1500,"size":200_000}));
                update(
                    &json!({"sessionUpdate":"config_option_update","configOptions":options(fast)}),
                );
                update(&json!({"sessionUpdate":"current_mode_update","currentModeId":"plan"}));
            });
        }
    }
    Ok(())
}

fn update(update: &Value) {
    println!(
        "{}",
        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":update}})
    );
    let _ = std::io::stdout().flush();
}

fn options(fast: bool) -> Value {
    json!([
        {"type":"select","id":"mode","name":"Mode","category":"mode","currentValue":"ask","options":[
            {"value":"ask","name":"Ask"},{"value":"plan","name":"Plan"}
        ]},
        {"type":"select","id":"model","name":"Model","category":"model","currentValue":"small","options":[
            {"group":"fast","name":"Fast","options":[{"value":"small","name":"Small"}]},
            {"group":"deep","name":"Deep","options":[{"value":"large","name":"Large","description":"Slower"}]}
        ]},
        {"type":"boolean","id":"fast","name":"Fast mode","description":"Answer sooner","currentValue":fast}
    ])
}
