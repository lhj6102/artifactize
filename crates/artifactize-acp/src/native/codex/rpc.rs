use std::time::Duration;

#[cfg(test)]
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
#[cfg(test)]
use tokio_tungstenite::{
    WebSocketStream, client_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

use super::approval::Request;
use crate::wire::{ErrorData, INITIALIZE_TIMEOUT, LINE_BYTES, error::AUTH_REQUIRED};

#[cfg(test)]
trait Shared: AsyncRead + AsyncWrite + Unpin + Send {}
#[cfg(test)]
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Shared for T {}

// A local WebSocket handshake should return immediately; reserve most of the
// session-open deadline for the native stdio fallback if there is no daemon.
const PROXY_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(untagged)]
pub(super) enum Id {
    Number(u64),
    Text(String),
}

#[derive(Debug, thiserror::Error)]
pub(super) enum Error {
    #[error("{0}")]
    Protocol(&'static str),
    #[error(transparent)]
    Update(crate::native::Error),
    #[error("Codex app-server sent an oversized message.")]
    Oversized,
    #[error("{method}: {message}")]
    Remote {
        method: &'static str,
        message: String,
        code: i64,
        data: Box<ErrorData>,
    },
}

impl Error {
    pub(super) fn unsupported(&self) -> bool {
        match self {
            Self::Remote { code: -32601, .. } => true,
            // Codex versions that deserialize requests as a tagged enum report an
            // unknown method as an invalid request rather than method not found.
            Self::Remote {
                method,
                message,
                code: -32600,
                ..
            } => message
                .strip_prefix("Invalid request: unknown variant `")
                .and_then(|message| message.split_once('`'))
                .is_some_and(|(unknown, _)| unknown == *method),
            _ => false,
        }
    }
}

impl From<Error> for crate::native::Error {
    fn from(error: Error) -> Self {
        match error {
            Error::Protocol(message) => Self::from(message),
            Error::Update(error) => error,
            Error::Oversized => Self::from(Error::Oversized.to_string()),
            Error::Remote {
                method,
                message,
                code,
                mut data,
            } => {
                let message = format!("{method}: {message}");
                if code == AUTH_REQUIRED {
                    // Codex's -32000 is a generic server error; ACP reserves it for auth.
                    data.source_code = Some(code);
                    Self::agent(message, *data)
                } else {
                    Self::reported(code, message, *data)
                }
            }
        }
    }
}

pub(super) type Result<T> = std::result::Result<T, Error>;

#[derive(Deserialize)]
pub(super) struct RemoteError {
    code: i64,
    message: String,
    data: Option<Value>,
}

pub(super) enum Frame {
    Reply(u64, std::result::Result<Value, RemoteError>),
    Request(Id, String, Value),
    Event(String, Value),
    Other,
}

impl Frame {
    fn parse(line: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        struct Envelope {
            id: Option<Id>,
            method: Option<String>,
            #[serde(default)]
            params: Value,
            #[serde(default)]
            result: Value,
            error: Option<RemoteError>,
        }
        let frame: Envelope = serde_json::from_slice(line)
            .map_err(|_| Error::Protocol("Codex app-server sent invalid JSON-RPC."))?;
        Ok(match (frame.method, frame.id) {
            (Some(method), Some(id)) => Self::Request(id, method, frame.params),
            (Some(method), None) => Self::Event(method, frame.params),
            (None, Some(Id::Number(id))) => {
                Self::Reply(id, frame.error.map_or(Ok(frame.result), Err))
            }
            (None, _) => Self::Other,
        })
    }
}

pub(in crate::native) struct Rpc<R, W> {
    transport: Transport<R, W>,
    next_id: u64,
}

enum Transport<R, W> {
    Stdio {
        stdout: BufReader<R>,
        stdin: W,
        // Keep a partially read frame across `select!` cancellation.
        line: Vec<u8>,
    },
    #[cfg(test)]
    Shared(Box<WebSocketStream<Box<dyn Shared>>>),
}

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin> Rpc<R, W> {
    pub(super) fn new(stdout: R, stdin: W) -> Self {
        Self {
            transport: Transport::Stdio {
                stdout: BufReader::new(stdout),
                stdin,
                line: Vec::new(),
            },
            next_id: 0,
        }
    }

    #[cfg(test)]
    pub(super) async fn proxy(stdout: R, stdin: W) -> Result<Self>
    where
        R: Send + 'static,
        W: Send + 'static,
    {
        Self::shared_socket(Box::new(tokio::io::join(stdout, stdin))).await
    }

    #[cfg(test)]
    async fn shared_socket(stream: Box<dyn Shared>) -> Result<Self> {
        let config = WebSocketConfig::default()
            .max_message_size(Some(LINE_BYTES as usize))
            .max_frame_size(Some(LINE_BYTES as usize));
        // This URL is the HTTP upgrade request on the already authenticated local socket,
        // not a TCP dial and not a second connection chosen by the daemon.
        let (socket, _) = tokio::time::timeout(
            PROXY_TIMEOUT,
            client_async_with_config("ws://localhost/", stream, Some(config)),
        )
        .await
        .map_err(|_| Error::Protocol("Timed out connecting to the Codex daemon."))?
        .map_err(|_| Error::Protocol("Could not connect to the Codex daemon."))?;
        Ok(Self {
            transport: Transport::Shared(Box::new(socket)),
            next_id: 0,
        })
    }

    pub(super) fn shared(&self) -> bool {
        match self.transport {
            Transport::Stdio { .. } => false,
            #[cfg(test)]
            Transport::Shared(_) => true,
        }
    }

    pub(super) async fn initialize(&mut self) -> Result<()> {
        let _: Value = self
            .call(
                "initialize",
                json!({
                    "clientInfo": { "name": "artifactize", "version": env!("CARGO_PKG_VERSION") },
                    "capabilities": { "experimentalApi": true }
                }),
                if self.shared() {
                    PROXY_TIMEOUT
                } else {
                    INITIALIZE_TIMEOUT
                },
            )
            .await?;
        self.write(json!({ "jsonrpc": "2.0", "method": "initialized" }))
            .await
    }

    async fn write(&mut self, value: Value) -> Result<()> {
        let mut text = serde_json::to_string(&value).expect("a JSON value serializes");
        if text.len() as u64 >= LINE_BYTES {
            return Err(Error::Protocol("Codex app-server request is too large."));
        }
        match &mut self.transport {
            #[cfg(test)]
            Transport::Shared(socket) => socket
                .send(Message::Text(text.into()))
                .await
                .map_err(|_| Error::Protocol("Could not write to Codex daemon.")),
            Transport::Stdio { stdin, .. } => {
                text.push('\n');
                stdin
                    .write_all(text.as_bytes())
                    .await
                    .map_err(|_| Error::Protocol("Could not write to Codex app-server."))?;
                stdin
                    .flush()
                    .await
                    .map_err(|_| Error::Protocol("Could not flush Codex app-server input."))
            }
        }
    }

    pub(super) async fn send(&mut self, method: &'static str, params: Value) -> Result<u64> {
        self.next_id += 1;
        self.write(
            json!({ "jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params }),
        )
        .await?;
        Ok(self.next_id)
    }

    pub(super) async fn reply(&mut self, id: Id, result: Value) -> Result<()> {
        self.write(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
            .await
    }

    pub(super) async fn decline(&mut self, id: Id, method: &str) -> Result<()> {
        if let Some(result) = Request::cancelled(method) {
            return self.reply(id, result).await;
        }
        self.write(json!({
            "jsonrpc": "2.0", "id": id,
            "error": { "code": -32601, "message": "Unsupported Codex app-server request" }
        }))
        .await
    }

    pub(super) async fn receive(&mut self) -> Result<(Frame, usize)> {
        match &mut self.transport {
            #[cfg(test)]
            Transport::Shared(socket) => loop {
                match socket.next().await {
                    Some(Ok(Message::Text(text))) => {
                        return Ok((Frame::parse(text.as_bytes())?, text.len()));
                    }
                    Some(Ok(Message::Binary(_))) => {
                        return Err(Error::Protocol("Codex daemon sent a binary message."));
                    }
                    Some(Ok(Message::Close(_))) | None => {
                        return Err(Error::Protocol("Codex daemon closed its output."));
                    }
                    Some(Err(tokio_tungstenite::tungstenite::Error::Capacity(_))) => {
                        return Err(Error::Oversized);
                    }
                    Some(Err(_)) => {
                        return Err(Error::Protocol("Could not read Codex daemon output."));
                    }
                    Some(Ok(_)) => {}
                }
            },
            Transport::Stdio { stdout, line, .. } => receive_line(stdout, line).await,
        }
    }

    pub(super) async fn call<T: DeserializeOwned>(
        &mut self,
        method: &'static str,
        params: Value,
        deadline: Duration,
    ) -> Result<T> {
        self.call_observing(method, params, deadline, |_, _| Ok(()))
            .await
    }

    pub(super) async fn call_observing<T: DeserializeOwned>(
        &mut self,
        method: &'static str,
        params: Value,
        deadline: Duration,
        mut observe: impl FnMut(&str, Value) -> super::Result<()>,
    ) -> Result<T> {
        tokio::time::timeout(deadline, async {
            let expected = self.send(method, params).await?;
            loop {
                match self.receive().await?.0 {
                    Frame::Reply(id, result) if id == expected => return decode(method, result),
                    // A shared server may replay the terminal client's pending permission
                    // requests. Opening/reading a thread must not answer any of them.
                    Frame::Request(id, method, _) if !self.shared() => {
                        self.decline(id, &method).await?;
                    }
                    Frame::Event(method, params) => {
                        observe(&method, params).map_err(Error::Update)?;
                    }
                    _ => {}
                }
            }
        })
        .await
        .map_err(|_| Error::Protocol("Codex app-server did not respond in time."))?
    }
}

/// The line bound includes fragments kept from cancelled reads, not just the last read.
async fn receive_line<R: AsyncRead + Unpin>(
    stdout: &mut BufReader<R>,
    line: &mut Vec<u8>,
) -> Result<(Frame, usize)> {
    loop {
        let remaining = LINE_BYTES + 1 - line.len() as u64;
        (&mut *stdout)
            .take(remaining)
            .read_until(b'\n', line)
            .await
            .map_err(|_| Error::Protocol("Could not read Codex app-server output."))?;
        let size = line.len();
        if size as u64 > LINE_BYTES {
            return Err(Error::Oversized);
        }
        if !line.ends_with(b"\n") {
            return Err(Error::Protocol("Codex app-server closed its output."));
        }
        let frame = (!line.iter().all(u8::is_ascii_whitespace)).then(|| Frame::parse(line));
        line.clear();
        if let Some(frame) = frame {
            return Ok((frame?, size));
        }
    }
}

pub(super) fn decode<T: DeserializeOwned>(
    method: &'static str,
    result: std::result::Result<Value, RemoteError>,
) -> Result<T> {
    match result {
        Ok(value) => payload(value),
        Err(error) => Err(Error::Remote {
            method,
            message: error.message,
            code: error.code,
            data: Box::new(
                error
                    .data
                    .and_then(|data| serde_json::from_value(data).ok())
                    .unwrap_or_default(),
            ),
        }),
    }
}

pub(super) fn payload<T: DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value)
        .map_err(|_| Error::Protocol("Codex app-server sent a malformed protocol payload."))
}
