//! Running one of an agent CLI's own commands to its end, with bounded output and time.

use std::{ffi::OsStr, io, path::Path, time::Duration};

use tokio::{
    io::{AsyncRead, AsyncReadExt},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

use super::{Cli, shown};
use crate::platform::{self, Environment, ProcessOutcome};

/// The commands asked here read local files, or one listing, and answer in seconds; a stalled
/// one is stopped well before a person would give up on Settings.
pub(crate) const ASK_TIMEOUT: Duration = Duration::from_secs(25);
/// Keep this much of what a command writes: it writes a few lines.
const KEPT_BYTES: usize = 16 * 1024;
/// Read a command's output a page at a time: it writes a few lines.
const READ_CHUNK: usize = 4096;

/// Commands run outside the project with the same user environment as the eval.
#[derive(Clone)]
pub struct CommandHost<'a> {
    pub directory: &'a Path,
    pub environment: Environment,
}

pub(crate) struct Output {
    pub status: ProcessOutcome,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// A descendant outside the group may hold a pipe after cleanup. Keep the wait bounded.
const OUTPUT_CLOSE_GRACE: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
enum AskError {
    #[error("process could not be spawned: {0}")]
    Spawn(#[source] io::Error),
    #[error("process supervision failed: {0}")]
    Wait(#[source] io::Error),
    #[error("process cleanup could not be confirmed: {0}")]
    Cleanup(#[source] io::Error),
    #[error("process timed out")]
    Timeout,
    #[error("process output could not be captured: {0}; the process had ended ({1})")]
    Capture(String, ProcessOutcome),
}

async fn prefix(
    mut pipe: impl AsyncRead + Unpin,
    name: &str,
    gone: &CancellationToken,
) -> Result<Vec<u8>, String> {
    let mut output = Vec::new();
    let mut buffer = [0; READ_CHUNK];
    let mut grace = None;
    loop {
        let count = if let Some(deadline) = grace {
            tokio::time::timeout_at(deadline, pipe.read(&mut buffer))
                .await
                .map_err(|_| format!("{name} was still open {}s after the process group was gone, so a process outside the group holds it", OUTPUT_CLOSE_GRACE.as_secs()))?
        } else {
            tokio::select! {
                biased;
                result = pipe.read(&mut buffer) => result,
                _ = gone.cancelled() => {
                    grace = Some(Instant::now() + OUTPUT_CLOSE_GRACE);
                    continue;
                }
            }
        }.map_err(|error| format!("{name} could not be read: {error}"))?;
        if count == 0 {
            return Ok(output);
        }
        output.extend_from_slice(&buffer[..count.min(KEPT_BYTES - output.len())]);
    }
}

impl Cli {
    pub fn command(
        &self,
        host: CommandHost<'_>,
        args: &[impl AsRef<OsStr>],
        input: bool,
    ) -> io::Result<platform::Command> {
        platform::command(
            self.program,
            args,
            host.directory,
            &(self.environment)(host.environment),
            input,
        )
    }

    async fn capture(
        &self,
        host: CommandHost<'_>,
        args: &[impl AsRef<OsStr>],
    ) -> Result<Output, AskError> {
        let deadline = Instant::now() + ASK_TIMEOUT;
        let command = self.command(host, args, false).map_err(AskError::Spawn)?;
        let mut child = platform::spawn_now(command)
            .await
            .map_err(AskError::Spawn)?;
        let stdout = child.stdout().take().expect("stdout is piped");
        let stderr = child.stderr().take().expect("stderr is piped");
        let gone = CancellationToken::new();
        let wait = async {
            let status = tokio::select! {
                biased;
                _ = tokio::time::sleep_until(deadline) => Err(AskError::Timeout),
                status = child.wait() => status.map_err(AskError::Wait),
            };
            let cleanup = if status.is_err() {
                platform::terminate(&mut child).await
            } else {
                child.cleanup().await.map(|_| ())
            };
            gone.cancel();
            cleanup.map_err(AskError::Cleanup)?;
            status
        };
        let (status, stdout, stderr) = tokio::join!(
            wait,
            prefix(stdout, "stdout", &gone),
            prefix(stderr, "stderr", &gone)
        );
        let status = status?;
        match (stdout, stderr) {
            (Ok(stdout), Ok(stderr)) => Ok(Output {
                status,
                stdout,
                stderr,
            }),
            (Err(error), Ok(_)) | (Ok(_), Err(error)) => Err(AskError::Capture(error, status)),
            (Err(stdout), Err(stderr)) => {
                Err(AskError::Capture(format!("{stdout}; {stderr}"), status))
            }
        }
    }

    /// Run the CLI with `args` to its end; `None` when it is not on `PATH`.
    pub async fn ask(
        &self,
        host: CommandHost<'_>,
        args: &[impl AsRef<OsStr>],
    ) -> Result<Option<Output>, String> {
        match self.capture(host, args).await {
            Ok(output) => Ok(Some(output)),
            Err(AskError::Spawn(error)) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(AskError::Timeout) => Err(format!(
                "{} did not answer within {} seconds.",
                self.name,
                ASK_TIMEOUT.as_secs()
            )),
            Err(error) => Err(format!("Cannot run {}: {error}.", self.name)),
        }
    }

    /// The installed version, from `--version`; `None` when the CLI is not on `PATH`.
    pub async fn version(&self, host: CommandHost<'_>) -> Result<Option<semver::Version>, String> {
        let Some(output) = self.ask(host, &["--version"]).await? else {
            return Ok(None);
        };
        output
            .status
            .success()
            .then(|| platform::output_text(&output.stdout))
            .and_then(|text| {
                text.split_whitespace()
                    .find_map(|word| semver::Version::parse(word.trim_start_matches('v')).ok())
            })
            .map(Some)
            .ok_or_else(|| {
                format!(
                    "Cannot read the {} version (`{} --version`).",
                    self.name, self.program
                )
            })
    }

    /// Why the CLI failed to `doing`: what it wrote on stderr, else on stdout, else how it
    /// ended.
    pub fn said(
        &self,
        doing: &str,
        stdout: &[u8],
        stderr: &[u8],
        ended: &ProcessOutcome,
    ) -> String {
        let said = [stderr, stdout]
            .into_iter()
            .map(|bytes| shown(&platform::output_text(bytes)))
            .find(|text| !text.is_empty());
        match said {
            Some(said) => format!("{} {doing}: {said}", self.name),
            None => format!("{} {doing}; it ended with {ended}.", self.name),
        }
    }
}
