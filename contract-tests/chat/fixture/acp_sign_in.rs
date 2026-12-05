//! A custom ACP agent that signs itself in with ACP `authenticate`: until it has, it answers a
//! new session with `auth_required`. Whether it is signed in lives in the file `MOCK_SIGN_IN`
//! names, as an agent keeps its own login outside the client; the method it was signed in with
//! is that file's text.

use std::io::BufRead;

use serde_json::{Value, json};

use super::{Result, send};

/// ACP's `auth_required` error code.
const AUTH_REQUIRED: i64 = -32000;
/// The one way this agent offers to sign in.
pub(super) const METHOD: &str = "fixture-browser";

pub(super) fn serve() -> Result<()> {
    let login = std::path::PathBuf::from(
        std::env::var_os("MOCK_SIGN_IN").ok_or("Missing the fixture's login file")?,
    );
    let mut output = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line?)?;
        let Some(method) = request["method"].as_str() else {
            continue;
        };
        let reply = match method {
            "initialize" => json!({"result":{"protocolVersion":1, "authMethods":[
                {"id":METHOD, "name":"Browser", "description":"Opens the fixture's sign-in page"}
            ]}}),
            "authenticate" if request["params"]["methodId"] == METHOD => {
                std::fs::write(&login, METHOD)?;
                json!({"result":{}})
            }
            "authenticate" => json!({"error":{"code":-32602, "message":"Unknown sign-in method"}}),
            "session/new" if login.is_file() => json!({"result":{"sessionId":"fixture"}}),
            "session/new" => {
                json!({"error":{"code":AUTH_REQUIRED, "message":"Authentication required"}})
            }
            _ => continue,
        };
        let mut reply = reply;
        reply["jsonrpc"] = json!("2.0");
        reply["id"] = request["id"].clone();
        send(&mut output, reply)?;
    }
    Ok(())
}
