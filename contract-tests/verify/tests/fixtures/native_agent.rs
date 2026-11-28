//! Offline native Agent for declaration-derived and caller-supplied tools.
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

pub(super) fn run() {
    let (name, description, argument, input_value, evidence) =
        if std::env::var_os("VERIFY_FIXTURE_SUPPLIED_TOOL").is_some() {
            (
                "inventory_lookup",
                "Look up a stock code",
                "code",
                "A17",
                "24 units in stock",
            )
        } else {
            (
                "contract_read_app",
                "Read this contract's authored content",
                "path",
                "content.txt",
                "authored dependency contract marker",
            )
        };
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
    let listed = response(read());
    let tool = listed["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == name)
        .expect("VE-TOOLS-FROM-ENGINE: native eval received the offered tool");
    assert_eq!(tool["description"], description);
    assert_eq!(
        tool["inputSchema"]["properties"][argument]["type"],
        "string"
    );
    write(
        json!({"type":"control_response","response":{"subtype":"success",
        "request_id":init["request_id"],"response":{"claude_code_version":"2.1.322","models":[]}}}),
    );
    assert_eq!(read()["type"], "user");
    mcp(
        3,
        "tools/call",
        json!({"name":name,"arguments":{(argument):input_value}}),
    );
    let result = response(read());
    assert_ne!(result["isError"], true, "VE-TOOLS-FROM-ENGINE: {result}");
    assert!(
        result["content"].as_array().unwrap().iter().any(|item| {
            item["text"]
                .as_str()
                .is_some_and(|text| text.contains(evidence))
        }),
        "VE-TOOLS-FROM-ENGINE: the offered tool returned its expected evidence: {result}"
    );
    write(
        json!({"type":"result","subtype":"success","is_error":false,"result":"",
        "structured_output":{"issues":[]}}),
    );
}
