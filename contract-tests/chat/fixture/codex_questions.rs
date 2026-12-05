//! Minimal stdio app-server: only Codex can withdraw a native question without settling the turn.
use std::{io, path::PathBuf};

use serde_json::json;

use super::{Result, answer, exit_with_fixture, receive, send, wait_for_file};

const THREAD: &str = "fixture-thread";
const TURN: &str = "fixture-turn";
const QUESTION: &str = "withdrawn-input";

pub(super) fn serve() -> Result<()> {
    let root = PathBuf::from(
        std::env::var_os("CHAT_FIXTURE_CODEX_QUESTIONS").ok_or("missing question fixture")?,
    );
    exit_with_fixture(&root.join("native-observations"));
    let mut requests = std::fs::File::options()
        .append(true)
        .create(true)
        .open(root.join("native-observations"))?;
    super::record(&mut requests, json!({"stage":"spawned"}))?;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    while let Some(request) = receive(&mut input)? {
        super::record(&mut requests, request.clone())?;
        let result = match request["method"].as_str() {
            Some("initialize") => json!({"userAgent":"codex_fixture/0.169.0"}),
            Some("initialized") => continue,
            Some("permissionProfile/list" | "model/list") => json!({"data":[]}),
            Some("skills/list") => json!({"data":[]}),
            Some("config/read") => json!({"config":{}}),
            Some("thread/start") => json!({"thread":{"id":THREAD}, "model":"fixture-codex"}),
            Some("turn/start") => {
                assert_eq!(request["params"]["threadId"], THREAD);
                answer(&mut output, &request, json!({"turn":{"id":TURN}}))?;
                send(
                    &mut output,
                    json!({"id":QUESTION,"method":"item/tool/requestUserInput","params":{
                        "threadId":THREAD,"turnId":TURN,"itemId":"question","questions":[{
                            "id":"scope","header":"Scope","question":"Which scope?","options":null
                        }]
                    }}),
                )?;
                wait_for_file(&root.join("withdraw-question"));
                send(
                    &mut output,
                    json!({"method":"serverRequest/resolved","params":{
                        "threadId":THREAD,"requestId":QUESTION
                    }}),
                )?;
                super::record(&mut requests, json!({"stage":"withdrew"}))?;
                // The caller must see cancellation and try a stale answer while the turn
                // is still running. A generic turn-end cleanup cannot pass this case.
                wait_for_file(&root.join("finish-question-turn"));
                send(
                    &mut output,
                    json!({"method":"turn/completed","params":{
                        "threadId":THREAD,"turn":{"id":TURN,"status":"completed","items":[]}
                    }}),
                )?;
                continue;
            }
            _ => return Err(format!("unexpected Codex request {request}").into()),
        };
        answer(&mut output, &request, result)?;
    }
    Ok(())
}
