use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::{Relay, Servers};

#[tokio::test]
async fn packaged_relay_carries_mcp_messages_and_returns_each_response_to_its_control_request() {
    let (host, server) = tokio::io::duplex(4096);
    let (read, write) = tokio::io::split(host);
    let (server_read, mut server_write) = tokio::io::split(server);
    let mut incoming = BufReader::new(server_read).lines();
    let mut servers = Servers::new();
    servers.hosted.insert(
        "artifactize".into(),
        Relay::start(read, write, servers.send.clone(), None),
    );

    let initialized = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
    assert!(servers.forward(
        "artifactize",
        "notice".parse().unwrap(),
        initialized.clone()
    ));
    assert_eq!(
        serde_json::from_str::<Value>(&incoming.next_line().await.unwrap().unwrap()).unwrap(),
        initialized
    );
    assert_eq!(
        servers.next().await.unwrap(),
        json!({"type":"control_response","response":{
            "subtype":"success","request_id":"notice","response":{}
        }})
    );

    for (control, id, name) in [
        ("list", json!(1), "tools/list"),
        ("call", json!("1"), "tools/call"),
    ] {
        let request = json!({"jsonrpc":"2.0","id":id,"method":name});
        assert!(servers.forward("artifactize", control.parse().unwrap(), request.clone()));
        let line = incoming.next_line().await.unwrap().unwrap();
        assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), request);
    }

    // MCP can answer in another order, and the numeric and string IDs are distinct.
    for (control, response) in [
        (
            "call",
            json!({"jsonrpc":"2.0","id":"1","result":{"content":[{"type":"text","text":"café"}]}}),
        ),
        (
            "list",
            json!({"jsonrpc":"2.0","id":1,"result":{"tools":[]}}),
        ),
    ] {
        server_write
            .write_all(format!("{response}\n").as_bytes())
            .await
            .unwrap();
        assert_eq!(
            servers.next().await.unwrap(),
            json!({"type":"control_response","response":{
                "subtype":"success","request_id":control,"response":{"mcp_response":response}
            }})
        );
    }
    assert!(!servers.forward("unconfigured", "other".parse().unwrap(), initialized));

    drop(servers);
    assert!(incoming.next_line().await.unwrap().is_none());
}
