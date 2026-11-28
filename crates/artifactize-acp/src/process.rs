//! Owned bounded probes and native sign-in processes.
use artifactize_foundation::platform::process::{self, Child, ProcessOutcome};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    io,
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use crate::{
    catalog::AgentSpec,
    launcher::{Arguments, Launcher},
    platform,
};
use artifactize_foundation::platform::executable::{Launch, Lease};
pub use process::terminate;

/// Installation runs host package managers, not an ACP launch declaration. Keep that
/// executable selection separate and closed over the two supported installation tools.
#[derive(Clone, Copy)]
pub(crate) enum Installer {
    Npm,
    Uv,
}

pub(crate) struct Install {
    pub tool: Installer,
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

fn installer_command(command: &Install) -> io::Result<process::ResolvedCommand> {
    let env = platform::environment::for_child(&command.env);
    let name = match command.tool {
        Installer::Npm => "npm",
        Installer::Uv => "uv",
    };
    let program = platform::program::resolve_with(Path::new(name), &command.cwd, |key| {
        platform::environment::lookup(&env, key).map(ToOwned::to_owned)
    })?;
    let canonical = platform::canonicalize(&program)?;
    if !platform::launch_source::outside_repository(&program)?
        || !platform::launch_source::outside_repository(&canonical)?
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "ACP installer must be outside repositories",
        ));
    }
    let mut child = process::resolved_command(&canonical, &command.args)?;
    child
        .env_clear()
        .envs(env.iter())
        .current_dir(&command.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    Ok(child)
}

/// An isolated agent invocation retains the same pinned image and staged code as Chat.
pub(crate) struct IsolatedChild {
    child: Child,
    _image: Lease,
    _script: Option<platform::script_stage::Stage>,
}

impl IsolatedChild {
    pub fn release(self) -> io::Result<()> {
        self.child.release()
    }
}

impl Deref for IsolatedChild {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.child
    }
}

impl DerefMut for IsolatedChild {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.child
    }
}

pub(crate) enum Invocation {
    Probe,
    SignIn,
}

pub(crate) async fn spawn_isolated(
    spec: &AgentSpec,
    arguments: Arguments<'_>,
    cwd: &Path,
    worktree: Option<&Path>,
    environment: &BTreeMap<OsString, OsString>,
    invocation: Invocation,
) -> io::Result<IsolatedChild> {
    let launcher = Launcher::plan(spec, arguments, cwd, worktree, environment, true)
        .map_err(io::Error::other)?;
    let launch = Launch {
        path: &launcher.path,
        file: launcher.image,
        sha256: &launcher.image_hash,
        cwd,
        directory: platform::open_verified_worktree(cwd)?,
        args: &launcher.args,
        environment,
    };
    let stage = launcher.stage.as_ref();
    let (child, image) = launch
        .spawn_with(|command| async move {
            if let Some(script) = stage {
                script.verify()?;
            }
            match invocation {
                Invocation::Probe => {
                    let (gate, spawning) = process::spawn_gated(command)?;
                    gate.identify().await?.admit()?;
                    spawning.await.map_err(io::Error::other)?
                }
                Invocation::SignIn => platform::spawn_windowless_verified(command).await,
            }
        })
        .await?;
    Ok(IsolatedChild {
        child,
        _image: image,
        _script: launcher.stage,
    })
}

pub(crate) async fn run_isolated(
    spec: &AgentSpec,
    arguments: Arguments<'_>,
    cwd: &Path,
    worktree: Option<&Path>,
    environment: &BTreeMap<OsString, OsString>,
    deadline: Duration,
    cancel: CancellationToken,
) -> io::Result<Output> {
    if cancel.is_cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let mut child = spawn_isolated(
        spec,
        arguments,
        cwd,
        worktree,
        environment,
        Invocation::Probe,
    )
    .await?;
    collect(&mut child, deadline, cancel).await
}

pub(crate) async fn install(command: Install) -> io::Result<Output> {
    let mut child = process::spawn_now(installer_command(&command)?).await?;
    collect(&mut child, command.timeout, CancellationToken::new()).await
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

async fn collect(
    child: &mut Child,
    deadline: Duration,
    cancel: CancellationToken,
) -> io::Result<Output> {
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
        result = timeout(deadline, reading) => result.map_err(|_| io::ErrorKind::TimedOut.into()).and_then(|result| result),
    };
    if result.is_err() {
        let _ = terminate(child).await;
    } else {
        child.cleanup().await?;
    }
    result
}
