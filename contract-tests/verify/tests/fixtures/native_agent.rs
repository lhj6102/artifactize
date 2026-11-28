//! Offline native Agent stand-in for the harness's prepared tool seam.
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

pub(super) fn run() {
    let mut input = io::stdin().lock().lines();
    let mut read = || serde_json::from_str::<Value>(&input.next().unwrap().unwrap()).unwrap();
    let write = |message: Value| {
        let mut out = io::stdout().lock();
        writeln!(out, "{message}").unwrap();
        out.flush().unwrap();
    };
    let init = read();
    assert_eq!(init["request"]["subtype"], "initialize");
    let mcp = |id, method, params| {
        write(json!({
            "type":"control_request", "request_id":format!("fixture-{id}"),
            "request":{"subtype":"mcp_message","server_name":"artifactize",
                "message":{"jsonrpc":"2.0","id":id,"method":method,"params":params}},
        }))
    };
    let response =
        |message: Value| message["response"]["response"]["mcp_response"]["result"].clone();
    mcp(
        1,
        "initialize",
        json!({"protocolVersion":"2025-11-25","capabilities":{}}),
    );
    assert_eq!(response(read())["protocolVersion"], "2025-11-25");
    mcp(2, "tools/list", json!({}));
    assert_eq!(
        response(read())["tools"],
        json!([{
            "name":"opaque_lookup","description":"Resolve the caller's opaque ticket",
            "inputSchema":{"type":"object","required":["ticket"],"properties":{"ticket":{"type":"integer"}}},
        }])
    );
    write(
        json!({"type":"control_response","response":{"subtype":"success",
        "request_id":init["request_id"],"response":{"claude_code_version":"2.1.322","models":[]}}}),
    );
    assert_eq!(read()["type"], "user");
    mcp(
        3,
        "tools/call",
        json!({"name":"opaque_lookup","arguments":{"ticket":47}}),
    );
    assert_eq!(
        response(read())["content"][0]["text"],
        "opaque ticket accepted"
    );
    write(
        json!({"type":"result","subtype":"success","is_error":false,"result":"",
        "structured_output":{"issues":[]}}),
    );
}
