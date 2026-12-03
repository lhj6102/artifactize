use std::time::Duration;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use super::approval::Request;
use crate::wire::LINE_BYTES;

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
    #[error("{method}: {message}")]
    Remote {
        method: &'static str,
        message: String,
        code: i64,
    },
}

impl From<Error> for String {
    fn from(error: Error) -> Self {
        error.to_string()
    }
}

pub(super) type Result<T> = std::result::Result<T, Error>;

#[derive(Deserialize)]
pub(super) struct RemoteError {
    code: i64,
    message: String,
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

pub(super) struct Rpc<R, W> {
    stdout: BufReader<R>,
    stdin: W,
    // Keep a partially read frame across `select!` cancellation.
    line: Vec<u8>,
    next_id: u64,
}

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin> Rpc<R, W> {
    pub(super) fn new(stdout: R, stdin: W) -> Self {
        Self {
            stdout: BufReader::new(stdout),
            stdin,
            line: Vec::new(),
            next_id: 0,
        }
    }

    async fn write(&mut self, value: Value) -> Result<()> {
        let mut line = serde_json::to_vec(&value).expect("a JSON value serializes");
        line.push(b'\n');
        if line.len() as u64 > LINE_BYTES {
            return Err(Error::Protocol("Codex app-server request is too large."));
        }
        self.stdin
            .write_all(&line)
            .await
            .map_err(|_| Error::Protocol("Could not write to Codex app-server."))?;
        self.stdin
            .flush()
            .await
            .map_err(|_| Error::Protocol("Could not flush Codex app-server input."))
    }

    pub(super) async fn send(&mut self, method: &'static str, params: Value) -> Result<u64> {
        self.next_id += 1;
        self.write(
            json!({ "jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params }),
        )
        .await?;
        Ok(self.next_id)
    }

    pub(super) async fn initialized(&mut self) -> Result<()> {
        self.write(json!({ "jsonrpc": "2.0", "method": "initialized" }))
            .await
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

    /// The line bound includes fragments kept from cancelled reads, not just the last read.
    pub(super) async fn receive(&mut self) -> Result<(Frame, usize)> {
        loop {
            let remaining = LINE_BYTES + 1 - self.line.len() as u64;
            (&mut self.stdout)
                .take(remaining)
                .read_until(b'\n', &mut self.line)
                .await
                .map_err(|_| Error::Protocol("Could not read Codex app-server output."))?;
            let size = self.line.len();
            if size as u64 > LINE_BYTES {
                return Err(Error::Protocol(
                    "Codex app-server sent an oversized message.",
                ));
            }
            if !self.line.ends_with(b"\n") {
                return Err(Error::Protocol("Codex app-server closed its output."));
            }
            let frame =
                (!self.line.iter().all(u8::is_ascii_whitespace)).then(|| Frame::parse(&self.line));
            self.line.clear();
            if let Some(frame) = frame {
                return Ok((frame?, size));
            }
        }
    }

    pub(super) async fn call<T: DeserializeOwned>(
        &mut self,
        method: &'static str,
        params: Value,
        deadline: Duration,
    ) -> Result<T> {
        tokio::time::timeout(deadline, async {
            let expected = self.send(method, params).await?;
            loop {
                match self.receive().await?.0 {
                    Frame::Reply(id, result) if id == expected => return decode(method, result),
                    Frame::Request(id, method, _) => self.decline(id, &method).await?,
                    _ => {}
                }
            }
        })
        .await
        .map_err(|_| Error::Protocol("Codex app-server did not respond in time."))?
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
        }),
    }
}

pub(super) fn payload<T: DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value)
        .map_err(|_| Error::Protocol("Codex app-server sent a malformed protocol payload."))
}
