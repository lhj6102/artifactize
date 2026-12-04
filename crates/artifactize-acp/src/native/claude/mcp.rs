//! Translate ACP descriptors and carry a protected stdio server over Claude's SDK channel.

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

use artifactize_provider::claude_stream::{self as wire, ClaudeRequestId};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Number, Value, json};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    sync::mpsc,
    task::JoinHandle,
};
use tokio_util::codec::{FramedRead, LinesCodec};

use crate::platform::{self, Child};

use super::Result;

/// Bound queued and in-flight requests while multiple MCP tools run in parallel.
const QUEUE: usize = 32;
pub(super) const FAILED: &str = "Claude Code could not connect to the supplied MCP servers.";

#[derive(Deserialize)]
struct McpServer {
    name: String,
    #[serde(flatten)]
    transport: Transport,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Transport {
    Stdio {
        command: PathBuf,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: Vec<Variable>,
    },
    Remote {
        #[serde(rename = "type")]
        transport: HttpTransport,
        url: String,
        #[serde(default)]
        headers: Vec<Variable>,
    },
}

#[derive(serde::Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum HttpTransport {
    Http,
    Sse,
}

#[derive(Deserialize)]
struct Variable {
    name: String,
    value: String,
}

fn variables(values: Vec<Variable>) -> BTreeMap<String, String> {
    values.into_iter().map(|v| (v.name, v.value)).collect()
}

pub(super) struct Servers {
    hosted: BTreeMap<String, Relay>,
    send: mpsc::Sender<Result<Value>>,
    receive: mpsc::Receiver<Result<Value>>,
}

impl Servers {
    pub(super) fn new() -> Self {
        let (send, receive) = mpsc::channel(QUEUE);
        Self {
            hosted: BTreeMap::new(),
            send,
            receive,
        }
    }

    pub(super) async fn configure(
        &mut self,
        servers: &[Value],
        cwd: &Path,
    ) -> Result<BTreeMap<String, Value>> {
        let mut mapped = BTreeMap::new();
        for raw in servers {
            let McpServer { name, transport } = serde_json::from_value(raw.clone())
                .map_err(|_| "Invalid Claude Code MCP server configuration.")?;
            if mapped.contains_key(&name) {
                return Err("Duplicate Claude Code MCP server name.".into());
            }
            let descriptor = match transport {
                Transport::Stdio { command, args, env } => {
                    let env = variables(env);
                    if platform::mcp::requires_host(&command) {
                        // The wire has already admitted this absolute command and its args and
                        // environment. The packaged host can start it, the external CLI cannot.
                        let mut child = platform::mcp::spawn(&command, cwd, &args, &env)
                            .await
                            .map_err(|_| "Could not start the packaged MCP relay.")?;
                        let read = child.stdout().take().expect("piped MCP stdout");
                        let write = child.stdin().take().expect("piped MCP stdin");
                        self.hosted.insert(
                            name.clone(),
                            Relay::start(read, write, self.send.clone(), Some(child)),
                        );
                        json!({"type": "sdk", "name": name})
                    } else {
                        json!({"type": "stdio", "command": command, "args": args, "env": env})
                    }
                }
                Transport::Remote {
                    transport,
                    url,
                    headers,
                } => {
                    json!({"type": transport, "url": url, "headers": variables(headers)})
                }
            };
            mapped.insert(name, descriptor);
        }
        Ok(mapped)
    }

    pub(super) fn names(&self) -> impl Iterator<Item = &str> {
        self.hosted.keys().map(String::as_str)
    }

    pub(super) fn forward(&self, server: &str, request: ClaudeRequestId, message: Value) -> bool {
        self.hosted
            .get(server)
            .is_some_and(|relay| relay.send.try_send(Call { request, message }).is_ok())
    }

    pub(super) async fn next(&mut self) -> Result<Value> {
        self.receive
            .recv()
            .await
            .expect("the session owns a sender")
    }
}

#[derive(Deserialize, PartialEq, Eq, Hash)]
#[serde(untagged)]
enum RpcId {
    Number(Number),
    Text(String),
}

fn rpc_id(message: &Value) -> Option<RpcId> {
    serde_json::from_value(message.get("id")?.clone()).ok()
}

struct Call {
    request: ClaudeRequestId,
    message: Value,
}

struct Relay {
    send: mpsc::Sender<Call>,
    worker: JoinHandle<()>,
}

impl Relay {
    fn start(
        read: impl AsyncRead + Unpin + Send + 'static,
        write: impl AsyncWrite + Unpin + Send + 'static,
        responses: mpsc::Sender<Result<Value>>,
        child: Option<Child>,
    ) -> Self {
        let (send, receive) = mpsc::channel(QUEUE);
        let worker = tokio::spawn(async move {
            let _child = child;
            if pump(read, write, &responses, receive).await.is_none() {
                let _ = responses.send(Err(FAILED.into())).await;
            }
        });
        Self { send, worker }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

async fn pump(
    read: impl AsyncRead + Unpin,
    mut write: impl AsyncWrite + Unpin,
    responses: &mpsc::Sender<Result<Value>>,
    mut requests: mpsc::Receiver<Call>,
) -> Option<()> {
    let mut lines = FramedRead::new(
        read,
        LinesCodec::new_with_max_length(crate::wire::LINE_BYTES as usize),
    );
    let mut pending = HashMap::new();
    loop {
        tokio::select! {
            call = requests.recv() => {
                let Some(Call { request, message }) = call else { return Some(()); };
                let id = rpc_id(&message);
                if id.as_ref().is_some_and(|id| pending.len() >= QUEUE || pending.contains_key(id)) {
                    responses.send(Ok(wire::refusal(&request, "Too many active MCP requests or repeated request ID."))).await.ok()?;
                    continue;
                }
                let mut bytes = message.to_string().into_bytes();
                bytes.push(b'\n');
                write.write_all(&bytes).await.ok()?;
                write.flush().await.ok()?;
                if let Some(id) = id {
                    pending.insert(id, request);
                } else {
                    responses.send(Ok(wire::reply(&request, json!({})))).await.ok()?;
                }
            }
            line = lines.next() => {
                let message: Value = serde_json::from_str(&line?.ok()?).ok()?;
                // Claude's SDK accepts one reply to each control request. Only forward MCP
                // responses here, not server-initiated messages.
                if (message.get("result").is_some() || message.get("error").is_some())
                    && let Some(request) = rpc_id(&message).and_then(|id| pending.remove(&id))
                {
                    responses.send(Ok(wire::reply(&request, json!({"mcp_response": message})))).await.ok()?;
                }
            }
        }
    }
}

#[derive(Deserialize)]
struct Status {
    name: String,
    status: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatusList {
    mcp_servers: Vec<Status>,
}

pub(super) fn ready<'a>(response: Value, hosted: impl Iterator<Item = &'a str>) -> Result<bool> {
    let status: StatusList = serde_json::from_value(response)
        .map_err(|_| "Claude Code returned invalid MCP server status.")?;
    let mut ready = true;
    for name in hosted {
        match status
            .mcp_servers
            .iter()
            .find(|server| server.name == name)
            .map(|server| server.status.as_str())
        {
            Some("connected") => {}
            Some("pending") | None => ready = false,
            _ => return Err(FAILED.into()),
        }
    }
    Ok(ready)
}

#[cfg(test)]
mod tests;
