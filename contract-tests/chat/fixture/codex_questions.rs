//! Codex's app-server over stdio, as the built-in Codex bridge runs it, for a question the
//! agent withdraws: each turn asks one question, waits until the test has seen it pending in a
//! client, then withdraws it (`serverRequest/resolved`) and finishes the turn without an answer
//! once the test has seen the question closed.
//! A response that still reaches the agent is written to `answered` in `CHAT_FIXTURE_CODEX`.

use std::{
    io::{BufRead, Write},
    path::Path,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use super::{Result, send};

/// The test confirms what it saw within this bound.
const SHOWN: Duration = Duration::from_secs(20);
const QUESTION: &str = "withdrawn-input";

pub(super) fn serve(home: &Path) -> Result<()> {
    let mut output = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line?)?;
        let params = &request["params"];
        let Some(method) = request["method"].as_str() else {
            if request["id"] == QUESTION {
                std::fs::write(home.join("answered"), request.to_string())?;
            }
            continue;
        };
        let result = match method {
            "initialize" => json!({"userAgent":"codex_fixture/0.169.0", "codexHome":home}),
            "initialized" => continue,
            "permissionProfile/list" => json!({"data":[{"id":":workspace", "allowed":true}]}),
            "config/read" => {
                json!({"config":{"approval_policy":null, "approvals_reviewer":null}})
            }
            "thread/start" => json!({"thread":{"id":"fixture-thread", "cwd":params["cwd"]},
                "model":"fixture-codex",
                "activePermissionProfile":{"id":params["permissions"].as_str().unwrap_or(":workspace")}}),
            "thread/settings/update" => json!({}),
            "model/list" => json!({"data":[{
                "id":"fixture-codex", "model":"fixture-codex", "displayName":"Fixture Codex",
                "description":"Fixture model", "defaultReasoningEffort":"medium",
                "supportedReasoningEfforts":[{"reasoningEffort":"medium", "description":"Medium"}],
            }]}),
            "skills/list" => json!({"data":[]}),
            "turn/start" => {
                send(
                    &mut output,
                    json!({"id":request["id"], "result":{"turn":{"id":"live"}}}),
                )?;
                withdraw(&mut output, home, &params["threadId"])?;
                continue;
            }
            other => return Err(format!("unexpected Codex app-server request {other}").into()),
        };
        send(&mut output, json!({"id":request["id"], "result":result}))?;
    }
    Ok(())
}

/// Ask, wait for the test to see the question pending, withdraw it and finish the turn.
fn withdraw(output: &mut impl Write, home: &Path, thread: &Value) -> Result<()> {
    send(
        output,
        json!({"id":QUESTION, "method":"item/tool/requestUserInput", "params":{
            "threadId":thread, "turnId":"live", "itemId":"question", "questions":[{
                "id":"scope", "header":"Scope", "question":"Which scope?", "options":null
            }]
        }}),
    )?;
    gate(&home.join("question-shown"))?;
    send(
        output,
        json!({"method":"serverRequest/resolved", "params":{"threadId":thread, "requestId":QUESTION}}),
    )?;
    // The turn goes on until the test has seen the question closed, so only the withdrawal
    // can have closed it.
    gate(&home.join("question-closed"))?;
    send(
        output,
        json!({"method":"item/agentMessage/delta", "params":{
            "threadId":thread, "turnId":"live", "itemId":"reply", "delta":"I no longer need to ask.",
        }}),
    )?;
    send(
        output,
        json!({"method":"turn/completed", "params":{
            "threadId":thread, "turn":{"id":"live", "status":"completed", "items":[]},
        }}),
    )
}

/// Wait for the test to write `path`, and consume it.
fn gate(path: &Path) -> Result<()> {
    let deadline = Instant::now() + SHOWN;
    while !path.is_file() {
        if Instant::now() >= deadline {
            return Err(format!("the test did not write {}", path.display()).into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(std::fs::remove_file(path)?)
}
