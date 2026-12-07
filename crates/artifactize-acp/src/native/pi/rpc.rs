//! Pi's newline-delimited JSON transport, including ordered RPC replies and events.

use std::time::Duration;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, value::RawValue};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    process::ChildStdout,
};

use super::{PermissionRequest, Result, conversation::Event, pi_error};

/// Share the ACP frame bound: a Pi line may carry a full message, not just a delta.
const MAX_LINE: usize = crate::wire::LINE_BYTES as usize;

pub(super) struct Rpc<W = crate::process::AdmittedStdin, R = ChildStdout> {
    stdin: W,
    stdout: BufReader<R>,
    line: Vec<u8>,
    next_id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Command {
    Abort,
    Compact,
    ExportHtml,
    GetAvailableModels,
    GetAvailableThinkingLevels,
    GetCommands,
    GetSessionStats,
    GetState,
    Prompt,
    SetAutoCompaction,
    SetModel,
    SetSessionName,
    SetThinkingLevel,
    SwitchSession,
    #[serde(other)]
    Other,
}

pub(super) enum Frame {
    Response(Reply),
    ExtensionUiRequest(PermissionRequest),
    Event(Event),
}

#[derive(Deserialize)]
struct Header<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
}

impl Frame {
    fn decode(line: &[u8]) -> serde_json::Result<Self> {
        // Dispatch before decoding payloads. In particular, Pi puts the whole assistant
        // snapshot on every delta; typed event decoding skips fields we don't use.
        let header: Header<'_> = serde_json::from_slice(line)?;
        match header.kind {
            "response" => serde_json::from_slice(line).map(Self::Response),
            "extension_ui_request" => serde_json::from_slice(line).map(Self::ExtensionUiRequest),
            _ => serde_json::from_slice(line).map(Self::Event),
        }
    }
}

#[derive(Deserialize)]
pub(super) struct Reply {
    id: Option<String>,
    command: Command,
    success: bool,
    data: Option<Box<RawValue>>,
    error: Option<String>,
}

impl Reply {
    pub fn data<T: DeserializeOwned>(self) -> Result<T> {
        if !self.success {
            return Err(pi_error(
                self.error
                    .unwrap_or_else(|| format!("Pi RPC {:?} failed.", self.command)),
            ));
        }
        serde_json::from_str(self.data.as_deref().map_or("null", RawValue::get))
            .map_err(|error| format!("Invalid Pi RPC {:?} result: {error}", self.command).into())
    }

    pub fn matches(&self, id: &str, command: Command) -> bool {
        self.id.as_deref() == Some(id) && self.command == command
    }
}

impl<W: AsyncWrite + Unpin, R: AsyncRead + Unpin> Rpc<W, R> {
    pub fn new(stdin: W, stdout: R) -> Self {
        Self {
            stdin,
            stdout: BufReader::new(stdout),
            line: Vec::new(),
            next_id: 0,
        }
    }

    pub async fn send(&mut self, request: impl Serialize) -> Result<()> {
        let mut bytes = serde_json::to_vec(&request).map_err(|error| error.to_string())?;
        bytes.push(b'\n');
        self.stdin
            .write_all(&bytes)
            .await
            .map_err(|error| format!("Cannot write Pi RPC request: {error}").into())
    }

    pub async fn start(&mut self, command: Command, mut fields: Value) -> Result<String> {
        self.next_id = self.next_id.checked_add(1).expect("Pi RPC ID exhausted");
        let id = self.next_id.to_string();
        fields["type"] = serde_json::to_value(command).expect("Pi command is a string");
        fields["id"] = Value::String(id.clone());
        self.send(fields).await?;
        Ok(id)
    }

    pub async fn request<T: DeserializeOwned>(
        &mut self,
        command: Command,
        fields: Value,
    ) -> Result<T> {
        self.request_observing(command, fields, |_| {}).await
    }

    pub async fn request_observing<T: DeserializeOwned>(
        &mut self,
        command: Command,
        fields: Value,
        observe: impl FnMut(&PermissionRequest) + Send,
    ) -> Result<T> {
        let id = self.start(command, fields).await?;
        self.reply(&id, command, observe, drop).await
    }

    /// These reads are auxiliary: an old or unresponsive Pi must not stall a turn for them.
    pub async fn query<T: DeserializeOwned>(
        &mut self,
        command: Command,
        on_event: impl FnMut(Event),
    ) -> Result<T> {
        // Use pi-acp's one-second context usage deadline for both display queries.
        const DISPLAY_TIMEOUT: Duration = Duration::from_secs(1);
        let id = self.start(command, serde_json::json!({})).await?;
        // Do not interrupt the request write. Reads preserve partial lines on cancellation,
        // and unique IDs distinguish a late display reply from subsequent requests.
        tokio::time::timeout(DISPLAY_TIMEOUT, self.reply(&id, command, |_| {}, on_event))
            .await
            .map_err(|_| format!("Pi RPC {command:?} timed out."))?
    }

    async fn reply<T: DeserializeOwned>(
        &mut self,
        id: &str,
        command: Command,
        mut observe: impl FnMut(&PermissionRequest),
        mut on_event: impl FnMut(Event),
    ) -> Result<T> {
        loop {
            match self.read().await? {
                Frame::Response(reply) if reply.matches(id, command) => {
                    return reply.data();
                }
                Frame::ExtensionUiRequest(request) => {
                    observe(&request);
                    if let Some(reply) = request.cancel() {
                        self.send(reply).await?;
                    }
                }
                Frame::Event(event) => on_event(event),
                Frame::Response(_) => {}
            }
        }
    }

    /// Keep the partial line in `self`, so cancellation can send an abort without losing bytes.
    pub async fn read(&mut self) -> Result<Frame> {
        loop {
            let bytes = self
                .stdout
                .fill_buf()
                .await
                .map_err(|error| format!("Cannot read Pi RPC output: {error}"))?;
            if bytes.is_empty() {
                return Err("Pi closed its RPC output.".into());
            }
            let end = bytes.iter().position(|&byte| byte == b'\n');
            let size = end.map_or(bytes.len(), |end| end + 1);
            if self.line.len() + size > MAX_LINE {
                return Err("Pi wrote an oversized RPC message.".into());
            }
            self.line.extend_from_slice(&bytes[..size]);
            self.stdout.consume(size);
            if end.is_some() {
                let frame = Frame::decode(&self.line);
                let looked_like_rpc =
                    self.line.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{');
                self.line.clear();
                match frame {
                    Ok(frame) => return Ok(frame),
                    // Older Pi releases may print informational startup text on stdout.
                    Err(error) if !looked_like_rpc && (error.is_syntax() || error.is_eof()) => {
                        continue;
                    }
                    Err(error) => return Err(format!("Invalid Pi RPC message: {error}").into()),
                }
            }
        }
    }
}
