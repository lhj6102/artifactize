use std::{
    io::{BufRead, Write},
    path::Path,
};

use serde_json::{Value, json};

use super::{Result, receive, send, wait_for_file};

pub(super) fn ask(
    turn: &Value,
    input: &mut impl BufRead,
    output: &mut impl Write,
    root: &Path,
) -> Result<()> {
    let session = &turn["session_id"];
    let prompt = turn["message"]["content"].to_string();
    let case = ["race", "dismiss"]
        .into_iter()
        .find(|case| prompt.contains(&format!("question case: {case}")));
    let id = format!("question-{}", case.unwrap_or("ordinary"));
    send(
        output,
        json!({"type":"stream_event", "session_id":session, "event":{
            "type":"content_block_start", "index":0,
            "content_block":{"type":"tool_use", "id":"tool-1", "name":"AskUserQuestion", "input":{}}
        }}),
    )?;
    send(
        output,
        json!({"type":"control_request", "request_id":id, "request":{
            "subtype":"can_use_tool", "tool_name":"AskUserQuestion", "tool_use_id":"tool-1", "input":{"questions":[
                {"header":"Inputs", "question":"Choose the inputs", "multiSelect":true, "options":[
                    {"label":"First", "description":"Use the first input"},
                    {"label":"Second", "description":"Use the second input"}
                ]}
            ]}
        }}),
    )?;
    let response = receive(input)?.ok_or("the agent did not get a question response")?;
    assert_eq!(response["response"]["request_id"], id);
    let decision = &response["response"]["response"];
    let behavior = decision["behavior"]
        .as_str()
        .ok_or("missing native question action")?;
    let text = match behavior {
        "allow" => "The question was answered.",
        "deny" => "The question was cancelled.",
        _ => return Err("expected an answer or cancellation".into()),
    };
    if let Some(case) = case {
        std::fs::write(
            root.join(format!("question-{case}-decision")),
            serde_json::to_vec(&json!({
                "behavior": behavior, "answer": decision["updatedInput"]["answers"]["Choose the inputs"],
            }))?,
        )?;
        wait_for_file(&root.join(format!("question-{case}-finish")));
        // Both Chat requests have replied by now. The unsupported control request is a
        // round-trip on the same ordered stream: read everything queued before its refusal.
        let check = format!("question-wire-check-{case}");
        send(
            output,
            json!({"type":"control_request", "request_id":check,
            "request":{"subtype":"fixture_wire_check"}}),
        )?;
        let mut responses = 1;
        loop {
            let frame =
                receive(input)?.ok_or("native question response stream closed before the check")?;
            let response = &frame["response"];
            if response["request_id"] == check {
                break;
            }
            assert_eq!(
                response["request_id"], id,
                "unexpected native message: {frame}"
            );
            responses += 1;
        }
        std::fs::write(
            root.join(format!("question-{case}-responses")),
            responses.to_string(),
        )?;
    }
    send(
        output,
        json!({"type":"stream_event", "session_id":session, "event":{
            "type":"content_block_delta", "index":0, "delta":{"type":"text_delta", "text":text}
        }}),
    )?;
    send(
        output,
        json!({"type":"result", "subtype":"success", "session_id":session,
        "result":text, "is_error":false}),
    )
}
