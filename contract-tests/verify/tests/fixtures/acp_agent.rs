//! Offline ACP agent whose copied executable records entry before handling any arguments.
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, BufRead, Write},
    path::Path,
};

pub(super) fn run(executable: &Path) {
    let marker = executable.with_file_name("acp-agent-entered");
    fs::write(marker, "entered").unwrap();
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("1.0.0");
        return;
    }
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let Some(id) = request.get("id") else {
            continue;
        };
        let result = match request["method"].as_str() {
            Some("initialize") => json!({"protocolVersion":1,"agentCapabilities":{}}),
            Some("session/new") => json!({"sessionId":"verify-contract"}),
            Some("session/prompt") => json!({"stopReason":"end_turn"}),
            _ => {
                writeln!(
                    out,
                    "{}",
                    json!({"jsonrpc":"2.0","id":id,"error":{
                        "code":-32601,"message":"Method not found"
                    }})
                )
                .unwrap();
                out.flush().unwrap();
                continue;
            }
        };
        writeln!(out, "{}", json!({"jsonrpc":"2.0","id":id,"result":result})).unwrap();
        out.flush().unwrap();
    }
}
