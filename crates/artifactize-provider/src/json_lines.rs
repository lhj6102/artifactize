//! Bounded, cancellation-safe framing of an agent CLI's stream of JSON lines. The caller
//! owns its process.

use std::{io, marker::PhantomData};

use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

/// A line carries one message, tool result or verdict. Even a 16 MiB tool result can
/// expand in JSON; 32 MiB leaves room for that without allowing an unbounded line.
const LINE_LIMIT: usize = 32 * 1024 * 1024;

/// Why `program`'s stream cannot go on.
#[derive(Debug)]
pub struct ChannelError {
    program: &'static str,
    pub problem: Problem,
}

#[derive(Debug)]
pub enum Problem {
    Write(io::Error),
    Read(io::Error),
    Oversize,
    Parse(serde_json::Error),
}

impl std::fmt::Display for ChannelError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let program = self.program;
        match &self.problem {
            Problem::Write(error) => {
                write!(formatter, "{program} stopped reading its input: {error}.")
            }
            Problem::Read(error) => write!(formatter, "Cannot read {program}'s output: {error}."),
            Problem::Oversize => write!(formatter, "{program} wrote a line over 32 MiB."),
            Problem::Parse(error) => write!(
                formatter,
                "{program} wrote a line artifactize cannot read: {error}."
            ),
        }
    }
}

impl std::error::Error for ChannelError {}

/// The lines `program` writes, each read as an `L`, and the lines written to it.
pub struct Channel<R, W, L> {
    program: &'static str,
    reader: BufReader<R>,
    // `next` can lose a select! after reading only part of a line.
    partial: Vec<u8>,
    writer: W,
    line: PhantomData<fn() -> L>,
}

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin, L: DeserializeOwned> Channel<R, W, L> {
    /// The stream of `program`, named so in errors.
    pub fn of(program: &'static str, reader: R, writer: W) -> Self {
        Self {
            program,
            reader: BufReader::new(reader),
            partial: Vec::new(),
            writer,
            line: PhantomData,
        }
    }

    fn error(&self, problem: Problem) -> ChannelError {
        ChannelError {
            program: self.program,
            problem,
        }
    }

    pub async fn send(&mut self, line: &Value) -> Result<(), ChannelError> {
        let mut bytes = line.to_string().into_bytes();
        bytes.push(b'\n');
        let written = async {
            self.writer.write_all(&bytes).await?;
            self.writer.flush().await
        }
        .await;
        written.map_err(|error| self.error(Problem::Write(error)))
    }

    /// The next line, or `None` once the program's output ended.
    pub async fn next(&mut self) -> Result<Option<L>, ChannelError> {
        loop {
            if self.partial.len() > LINE_LIMIT {
                return Err(self.error(Problem::Oversize));
            }
            let remaining = LINE_LIMIT + 1 - self.partial.len();
            (&mut self.reader)
                .take(remaining as u64)
                .read_until(b'\n', &mut self.partial)
                .await
                .map_err(|error| ChannelError {
                    program: self.program,
                    problem: Problem::Read(error),
                })?;
            if self.partial.is_empty() {
                return Ok(None);
            }
            if self.partial.len() > LINE_LIMIT {
                return Err(self.error(Problem::Oversize));
            }
            if self.partial.iter().all(u8::is_ascii_whitespace) {
                self.partial.clear();
                continue;
            }
            let parsed = serde_json::from_slice(&self.partial);
            self.partial.clear();
            return parsed
                .map(Some)
                .map_err(|error| self.error(Problem::Parse(error)));
        }
    }
}
