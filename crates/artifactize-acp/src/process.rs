//! Owned bounded probes and native sign-in processes.
use artifactize_foundation::platform::process::{self, Child, ProcessOutcome};
use std::{
    collections::BTreeMap, ffi::OsString, io, path::PathBuf, process::Stdio, time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use crate::platform;
pub use process::terminate;

pub(crate) struct Command {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    pub env: BTreeMap<OsString, OsString>,
    pub timeout: Duration,
}

pub(crate) struct Output {
    pub status: ProcessOutcome,
    pub stdout: Vec<u8>,
}

/// Bound each retained stream independently while continuing to drain noisy probes.
const PROBE_OUTPUT_BYTES: u64 = 128 * 1024;

fn piped(command: &Command) -> io::Result<tokio::process::Command> {
    let env = platform::environment::for_child(&command.env);
    let program = platform::program::resolve_with(command.program.as_ref(), &command.cwd, |key| {
        platform::environment::lookup(&env, key).map(ToOwned::to_owned)
    })?;
    let mut child = tokio::process::Command::new(program);
    child
        .env_clear()
        .envs(env.iter())
        .current_dir(&command.cwd)
        .args(&command.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    Ok(child)
}

pub(crate) async fn spawn_handoff(command: &Command) -> io::Result<Child> {
    process::spawn_windowless(piped(command)?).await
}

pub(crate) async fn spawn_supervised(
    command: &Command,
    cancel: &CancellationToken,
) -> io::Result<Child> {
    if cancel.is_cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let mut child = process::spawn_now(piped(command)?).await?;
    if cancel.is_cancelled() {
        let _ = terminate(&mut child).await;
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(child)
}

async fn capture(mut stream: impl AsyncRead + Unpin) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    (&mut stream)
        .take(PROBE_OUTPUT_BYTES)
        .read_to_end(&mut bytes)
        .await?;
    tokio::io::copy(&mut stream, &mut tokio::io::sink()).await?;
    Ok(bytes)
}

pub(crate) async fn run(command: Command, cancel: CancellationToken) -> io::Result<Output> {
    let mut child = spawn_supervised(&command, &cancel).await?;
    child.stdin().take();
    let stdout = child.stdout().take().expect("probe stdout is piped");
    let mut stderr = child.stderr().take().expect("probe stderr is piped");
    let reading = async {
        let mut discarded = tokio::io::sink();
        let (status, stdout, _) = tokio::try_join!(
            child.wait_leader(),
            capture(stdout),
            tokio::io::copy(&mut stderr, &mut discarded),
        )?;
        Ok(Output { status, stdout })
    };
    let result = tokio::select! {
        _ = cancel.cancelled() => Err(io::ErrorKind::Interrupted.into()),
        result = timeout(command.timeout, reading) => result.map_err(|_| io::ErrorKind::TimedOut.into()).and_then(|result| result),
    };
    if result.is_err() {
        let _ = terminate(&mut child).await;
    } else {
        child.cleanup().await?;
    }
    result
}
