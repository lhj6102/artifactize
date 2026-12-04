use std::io::{BufRead, Write};

use serde_json::{Value, json};

use super::{Result, receive, send};

pub(super) fn ask(turn: &Value, input: &mut impl BufRead, output: &mut impl Write) -> Result<()> {
    let session = &turn["session_id"];
    send(
        output,
        json!({"type":"stream_event", "session_id":session, "event":{
            "type":"content_block_start", "index":0,
            "content_block":{"type":"tool_use", "id":"tool-1", "name":"AskUserQuestion", "input":{}}
        }}),
    )?;
    send(
        output,
        json!({"type":"control_request", "request_id":"question", "request":{
            "subtype":"can_use_tool", "tool_name":"AskUserQuestion", "tool_use_id":"tool-1", "input":{"questions":[
                {"header":"Inputs", "question":"Choose the inputs", "multiSelect":true, "options":[
                    {"label":"First", "description":"Use the first input"},
                    {"label":"Second", "description":"Use the second input"}
                ]}
            ]}
        }}),
    )?;
    let response = receive(input)?.ok_or("the agent did not get a question response")?;
    assert_eq!(response["response"]["request_id"], "question");
    let decision = &response["response"]["response"];
    let text = match decision["behavior"].as_str() {
        Some("allow") => {
            assert_eq!(
                decision["updatedInput"]["answers"]["Choose the inputs"],
                "First, Second, \"private, reply\""
            );
            "The question was answered."
        }
        Some("deny") => "The question was cancelled.",
        _ => return Err("expected an answer or cancellation".into()),
    };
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
