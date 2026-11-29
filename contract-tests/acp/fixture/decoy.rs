//! A separate native image: its record identifies it even with the chosen agent's environment.
use serde_json::{Value, json};
use std::io::Write;

mod observe;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    observe::observe("entry", json!("decoy fixture"))?;
    // The trust test uses an initialize response as proof that the replacement ran.
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line)? != 0 {
        let request: Value = serde_json::from_str(&line)?;
        assert_eq!(request["method"], "initialize");
        println!(
            "{}",
            json!({"jsonrpc":"2.0","id":request["id"],"result":{"protocolVersion":1}})
        );
        std::io::stdout().flush()?;
    }
    Ok(())
}
