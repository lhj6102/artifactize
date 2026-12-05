//! An ACP agent that signs itself in with ACP `authenticate`: until it has, it answers every new
//! session with `auth_required`. Whether it is signed in lives in the file `FIXTURE_SIGNED_IN`
//! names, as an agent keeps its own login outside the client.
use super::observe;
use serde_json::{Value, json};
use std::io::{BufRead, Write};

/// ACP's `auth_required` error code.
const AUTH_REQUIRED: i64 = -32000;

pub fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let login = std::env::var_os("FIXTURE_SIGNED_IN").ok_or("Missing FIXTURE_SIGNED_IN")?;
    let login = std::path::PathBuf::from(login);
    for line in std::io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line?)?;
        let Some(method) = request["method"].as_str() else {
            continue;
        };
        let reply = match method {
            "initialize" => json!({"result":{"protocolVersion":1,"authMethods":[
                {"id":"browser","name":"Browser","description":"Opens the sign-in page"},
                {"id":"shell","name":"In a terminal","type":"terminal","args":["--terminal-auth-canary"]},
                {"id":"key","name":"API key","type":"env_var","vars":[{"name":"FIXTURE_KEY"}]}
            ]}}),
            "authenticate" => {
                observe("authenticate", request["params"].clone())?;
                std::fs::write(&login, "signed in")?;
                json!({"result":{}})
            }
            "session/new" if login.is_file() => json!({"result":{"sessionId":"fixture"}}),
            "session/new" => {
                json!({"error":{"code":AUTH_REQUIRED,"message":"Authentication required"}})
            }
            _ => continue,
        };
        let mut reply = reply;
        reply["jsonrpc"] = json!("2.0");
        reply["id"] = request["id"].clone();
        println!("{reply}");
        std::io::stdout().flush()?;
    }
    Ok(())
}
