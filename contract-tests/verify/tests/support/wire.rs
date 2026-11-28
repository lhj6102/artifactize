//! Inspect complete stdio messages without a client decoder dropping envelope fields.
use super::WATCHDOG;
use serde_json::{Value, json};
use std::process::{Command, Stdio};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout},
};

pub(crate) struct Wire {
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    child: Child,
    next_id: u64,
    secret: &'static str,
}

impl Wire {
    pub async fn start(mut command: Command, secret: &'static str, tasks: bool) -> Self {
        command
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut child = tokio::process::Command::from(command)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut wire = Self {
            input,
            output,
            child,
            next_id: 1,
            secret,
        };
        let capabilities = if tasks {
            json!({"extensions": {rmcp::model::TASKS_EXTENSION_ID: {}}})
        } else {
            json!({})
        };
        let initialized = wire
            .request(
                "initialize",
                json!({
                    "protocolVersion": rmcp::model::ProtocolVersion::LATEST_WITH_INITIALIZE,
                    "clientInfo": {"name":"verify-contract-wire", "version":"1"},
                    "capabilities": capabilities
                }),
            )
            .await;
        assert!(
            initialized["result"].is_object(),
            "MCP-STANDARD: {initialized}"
        );
        wire.send(json!({"jsonrpc":"2.0", "method":"notifications/initialized"}))
            .await;
        wire
    }

    pub async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params}))
            .await;
        tokio::time::timeout(WATCHDOG, async {
            while let Some(message) = self.receive().await {
                if message["id"] == id || message.get("error").is_some() {
                    return message;
                }
            }
            panic!("MCP-STANDARD: EOF before reply to {method}");
        })
        .await
        .expect("MCP-STANDARD: bounded stdio reply")
    }

    pub async fn tool(&mut self, name: &str, args: Value) -> Value {
        self.request("tools/call", json!({"name":name,"arguments":args}))
            .await
    }

    pub async fn close(mut self) {
        self.input.shutdown().await.unwrap();
        drop(self.input);
        tokio::time::timeout(WATCHDOG, async {
            while receive(&mut self.output, self.secret).await.is_some() {}
            self.child.wait().await.unwrap()
        })
        .await
        .expect("MCP-STANDARD: stdio EOF stops the server");
    }

    async fn send(&mut self, value: Value) {
        self.input
            .write_all(value.to_string().as_bytes())
            .await
            .unwrap();
        self.input.write_all(b"\n").await.unwrap();
    }

    async fn receive(&mut self) -> Option<Value> {
        receive(&mut self.output, self.secret).await
    }
}

async fn receive(output: &mut Lines<BufReader<ChildStdout>>, secret: &str) -> Option<Value> {
    let line = output.next_line().await.unwrap()?;
    let value: Value =
        serde_json::from_str(&line).expect("MCP-STANDARD: stdio contains JSON-RPC only");
    // Do not skip notifications or look only at structuredContent: the entire protocol
    // frame (including _meta, mirrored content, and logging messages) is observable.
    assert!(
        !value.to_string().contains(secret),
        "MCP-SCRUBBED: managed secret in outbound stdio frame"
    );
    Some(value)
}
