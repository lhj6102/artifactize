//! A started session of an agent CLI: its process, owned with its children, and its stderr.

use std::{ffi::OsString, io, time::Duration};

use artifactize_foundation::platform::private::PrivateTempDir;
use tokio::{
    io::AsyncReadExt,
    process::{ChildStdin, ChildStdout},
    task::JoinHandle,
};

use super::{Cli, CommandHost, shown};
use crate::{
    error::{Code, Failure},
    platform::{self, Environment},
};

/// Keep the end of the CLI's stderr for an error; it rarely writes more.
const STDERR_LIMIT: usize = 16 * 1024;
/// Read stderr a page at a time; it is small and only its end is kept.
const STDERR_READ: usize = 4096;

pub(crate) struct Running {
    child: platform::Child,
    stderr: JoinHandle<Vec<u8>>,
    name: &'static str,
    /// The private directory the session runs in, removed once its process is gone.
    _directory: PrivateTempDir,
}

impl Running {
    /// Start `cli` in `directory`, which holds nothing of the reviewed project. `NotFound`
    /// is an `Authentication` failure with the caller's `missing`.
    pub async fn start(
        cli: &Cli,
        args: Vec<OsString>,
        directory: PrivateTempDir,
        environment: Environment,
        missing: &str,
    ) -> Result<(ChildStdout, ChildStdin, Self), Failure> {
        let command = cli.command(
            CommandHost {
                directory: directory.path(),
                environment,
            },
            &args,
            true,
        );
        let spawned = match command {
            Ok(command) => platform::spawn_now(command).await,
            Err(error) => Err(error),
        };
        let mut child = spawned.map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => Failure::new(Code::Authentication, missing),
            _ => Failure::new(
                Code::AgentError,
                format!(
                    "Cannot start {}: process could not be spawned: {error}.",
                    cli.name
                ),
            ),
        })?;
        let stdout = child.stdout().take().expect("stdout is piped");
        let stdin = child.stdin().take().expect("stdin is piped");
        let mut stderr = child.stderr().take().expect("stderr is piped");
        let stderr = tokio::spawn(async move {
            let mut kept = Vec::new();
            let mut buffer = [0; STDERR_READ];
            while let Ok(count) = stderr.read(&mut buffer).await {
                if count == 0 {
                    break;
                }
                kept.extend_from_slice(&buffer[..count]);
                if kept.len() > STDERR_LIMIT {
                    kept.drain(..kept.len() - STDERR_LIMIT);
                }
            }
            kept
        });
        Ok((
            stdout,
            stdin,
            Self {
                child,
                stderr,
                name: cli.name,
                _directory: directory,
            },
        ))
    }

    /// Close the session's `streams`, let the CLI exit on its own within `grace`, stop it
    /// past that, and return the end of what it wrote on stderr.
    pub async fn stop(self, streams: impl Sized, grace: Duration) -> Result<String, Failure> {
        drop(streams);
        let name = self.name;
        let stderr = self.reap(grace).await.map_err(|error| {
            Failure::new(
                Code::AgentError,
                format!("Cannot clean up {name}: {error}."),
            )
        })?;
        Ok(shown(&platform::output_text(&stderr)))
    }

    async fn reap(mut self, grace: Duration) -> io::Result<Vec<u8>> {
        let cleanup = match tokio::time::timeout(grace, self.child.wait()).await {
            Ok(Ok(_)) => self.child.cleanup().await.map(|_| ()),
            Ok(Err(_)) | Err(_) => platform::terminate(&mut self.child).await,
        };
        if cleanup.is_err() {
            // A descendant may still hold stderr open if cleanup failed.
            self.stderr.abort();
        }
        let stderr = match self.stderr.await {
            Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
            result => result,
        };
        cleanup?;
        stderr.map_err(io::Error::other)
    }
}
