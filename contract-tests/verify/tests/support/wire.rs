//! Inspect complete stdio messages without a client decoder dropping envelope fields.
use super::WATCHDOG;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Seek},
    process::{Command, Stdio},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout},
};

pub(crate) struct Wire {
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    child: Child,
    stderr: File,
    next_id: u64,
    secret: String,
    outstanding: BTreeMap<u64, Option<Value>>,
}

impl Wire {
    pub async fn start(mut command: Command, secret: &str, tasks: bool) -> Self {
        let stderr = tempfile::tempfile().expect("own MCP stderr capture");
        command
            .arg("mcp")
            .stderr(stderr.try_clone().unwrap())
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
            stderr,
            next_id: 1,
            secret: secret.into(),
            outstanding: BTreeMap::new(),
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
        let id = self.begin(method, params).await;
        self.reply(id).await
    }

    pub async fn begin(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.outstanding.insert(id, None);
        self.send(json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params}))
            .await;
        id
    }

    pub fn has_reply(&self, id: u64) -> bool {
        self.outstanding[&id].is_some()
    }

    pub async fn reply(&mut self, id: u64) -> Value {
        tokio::time::timeout(WATCHDOG, async {
            loop {
                if let Some(message) = self.outstanding.get_mut(&id).unwrap().take() {
                    self.outstanding.remove(&id);
                    return message;
                }
                let message = self
                    .receive()
                    .await
                    .expect("MCP-STANDARD: EOF before reply");
                if message.get("result").is_some() || message.get("error").is_some() {
                    let reply_id = message["id"]
                        .as_u64()
                        .expect("MCP-STANDARD: numeric reply ID");
                    let slot = self.outstanding.get_mut(&reply_id).unwrap_or_else(|| {
                        panic!("MCP-STANDARD: reply does not correlate to a request: {message}")
                    });
                    assert!(
                        slot.replace(message).is_none(),
                        "MCP-STANDARD: duplicate reply"
                    );
                }
            }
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
            while receive(&mut self.output, &self.secret).await.is_some() {}
            self.child.wait().await.unwrap()
        })
        .await
        .expect("MCP-STANDARD: stdio EOF stops the server");
        self.stderr.rewind().unwrap();
        let mut diagnostics = Vec::new();
        self.stderr.read_to_end(&mut diagnostics).unwrap();
        assert!(
            !String::from_utf8_lossy(&diagnostics).contains(&self.secret),
            "MCP-SCRUBBED: managed secret in server diagnostics"
        );
    }

    async fn send(&mut self, value: Value) {
        self.input
            .write_all(value.to_string().as_bytes())
            .await
            .unwrap();
        self.input.write_all(b"\n").await.unwrap();
    }

    async fn receive(&mut self) -> Option<Value> {
        receive(&mut self.output, &self.secret).await
    }
}

async fn receive(output: &mut Lines<BufReader<ChildStdout>>, secret: &str) -> Option<Value> {
    let line = output.next_line().await.unwrap()?;
    let value: Value =
        serde_json::from_str(&line).expect("MCP-STANDARD: stdio contains JSON-RPC only");
    assert_eq!(
        value["jsonrpc"], "2.0",
        "MCP-STANDARD: valid JSON-RPC envelope"
    );
    // Do not skip notifications or look only at structuredContent: the entire protocol
    // frame (including _meta, mirrored content, and logging messages) is observable.
    assert!(
        !value.to_string().contains(secret),
        "MCP-SCRUBBED: managed secret in outbound stdio frame"
    );
    Some(value)
}
