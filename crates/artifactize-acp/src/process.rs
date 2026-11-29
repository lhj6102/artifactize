//! Owned bounded probes and native sign-in processes.
use artifactize_foundation::platform::process::{
    self, Child, ChildIdentity, ProcessOutcome, ResolvedCommand,
};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    io,
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use crate::{
    catalog::AgentSpec,
    launcher::{Arguments, Launcher, Selected},
    platform::{self, image::Image, script_stage::Stage},
    redactor::StreamRedactor,
    task::blocking,
    wire::IsolatedConnection,
};
use artifactize_foundation::platform::executable::{Executable, Launch, Lease, OpenedExecutable};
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
    let program = process::resolve_with(Path::new(name), &command.cwd, |key| {
        platform::environment::lookup(&env, key).map(ToOwned::to_owned)
    })?;
    if !platform::launch_source::outside_repository(program.path())?
        || !platform::launch_source::outside_repository(program.canonical_path())?
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "ACP installer must be outside repositories",
        ));
    }
    let mut child = program.command(&command.args)?;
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

/// The prepared executable and kernel owner of the exact child admitted to run it.
pub(crate) struct LiveChild {
    image: Image,
    owner: ChildIdentity,
}

impl LiveChild {
    pub async fn spawn<R, F>(
        command: ResolvedCommand,
        before_admit: impl FnOnce(ChildIdentity) -> F,
    ) -> io::Result<(Child, Self, R)>
    where
        F: Future<Output = io::Result<R>>,
    {
        let image = Image::for_command(Path::new(command.as_std().get_program()))?;
        let (gate, spawning) = process::spawn_gated(command)?;
        let gate = gate.identify().await?;
        let owner = process::child_identity(gate.pid())?;
        let registration = before_admit(owner).await?;
        gate.admit()?;
        let mut child = spawning.await.map_err(io::Error::other)??;
        let live = Self { image, owner };
        if !matches!(child.try_wait_leader(), Ok(None)) || live.check().is_err() {
            let _ = terminate(&mut child).await;
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "ACP process did not start with the admitted executable image",
            ));
        }
        Ok((child, live, registration))
    }

    pub fn check(&self) -> io::Result<()> {
        if self.image.is_current(self.owner) {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "ACP native executable image or owner no longer matches its admitted process.",
            ))
        }
    }

    #[cfg(test)]
    pub(crate) fn test_binding(executable: &Path, owner: ChildIdentity) -> Self {
        Self {
            image: Image::for_command(executable).unwrap(),
            owner,
        }
    }
}

/// An isolated agent invocation retains its pinned image and staged code.
pub(crate) struct IsolatedChild {
    child: Child,
    _image: Lease,
    script: Option<Arc<Stage>>,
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
    let (child, ()) = spawn_isolated_with(
        spec,
        arguments,
        cwd,
        worktree,
        environment,
        match invocation {
            Invocation::Probe => NativeAdmission::Probe,
            Invocation::SignIn => NativeAdmission::Attest,
        },
        |command| async move {
            let child = match invocation {
                Invocation::Probe => {
                    let (gate, spawning) = process::spawn_gated(command)?;
                    gate.identify().await?.admit()?;
                    spawning.await.map_err(io::Error::other)??
                }
                Invocation::SignIn => platform::spawn_windowless_verified(command).await?,
            };
            Ok((child, ()))
        },
    )
    .await?;
    Ok(child)
}

/// Non-workspace ACP traffic is limited to model inspection and sign-out. Every write
/// still checks the admitted native image and any staged script.
pub(crate) struct IsolatedAuthority {
    live: LiveChild,
    script: Option<Arc<Stage>>,
    cwd: PathBuf,
}

impl IsolatedAuthority {
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub async fn check(&self) -> io::Result<()> {
        if let Some(script) = &self.script {
            Stage::verify_async(script).await?;
        }
        self.live.check()
    }
}

pub(crate) enum NativeAdmission {
    /// No user consent or expected digest: bind the selected native image without hashing it.
    Probe,
    Attest,
}

pub(crate) async fn spawn_isolated_acp(
    spec: &AgentSpec,
    arguments: Arguments<'_>,
    directory: &platform::PrivateTempDir,
    worktree: Option<&Path>,
    environment: &BTreeMap<OsString, OsString>,
    admission: NativeAdmission,
    redactor: StreamRedactor,
) -> io::Result<(IsolatedChild, IsolatedConnection)> {
    let cwd = directory.path();
    let (mut child, live) = spawn_isolated_with(
        spec,
        arguments,
        cwd,
        worktree,
        environment,
        admission,
        |command| async move {
            let (child, live, ()) = LiveChild::spawn(command, async |_| Ok(())).await?;
            Ok((child, live))
        },
    )
    .await?;
    let authority = IsolatedAuthority {
        live,
        script: child.script.clone(),
        cwd: cwd.to_owned(),
    };
    let stdout = child.stdout().take().expect("isolated ACP stdout is piped");
    let stdin = child.stdin().take().expect("isolated ACP stdin is piped");
    let connection = IsolatedConnection::new(spec, stdout, stdin, redactor, authority);
    Ok((child, connection))
}

async fn spawn_isolated_with<T, F>(
    spec: &AgentSpec,
    arguments: Arguments<'_>,
    cwd: &Path,
    worktree: Option<&Path>,
    environment: &BTreeMap<OsString, OsString>,
    admission: NativeAdmission,
    spawn: impl FnOnce(ResolvedCommand) -> F,
) -> io::Result<(IsolatedChild, T)>
where
    F: Future<Output = io::Result<(Child, T)>>,
{
    enum LaunchImage {
        Native(OpenedExecutable),
        Attested(Executable),
    }

    let spec = spec.clone();
    let (launch_args, version_args) = match arguments {
        Arguments::Launch(args) => (args.to_vec(), None),
        Arguments::Version { launch, version } => (launch.to_vec(), Some(version.to_vec())),
    };
    let probe_path = cwd.to_owned();
    let worktree = worktree.map(Path::to_owned);
    let env = environment.clone();
    let (executable, args, stage, directory) = blocking(move || {
        let arguments =
            version_args
                .as_deref()
                .map_or(Arguments::Launch(&launch_args), |version| {
                    Arguments::Version {
                        launch: &launch_args,
                        version,
                    }
                });
        let selected = Launcher::select(
            &spec,
            arguments,
            &probe_path,
            worktree.as_deref(),
            &env,
            true,
        )
        .map_err(io::Error::other)?;
        let (executable, args, stage) = match (admission, selected) {
            (NativeAdmission::Probe, Selected::Native { executable, args }) => (
                LaunchImage::Native(executable),
                args.iter().map(Into::into).collect(),
                None,
            ),
            (_, selected) => {
                let launcher = selected.attest().map_err(io::Error::other)?;
                (
                    LaunchImage::Attested(launcher.executable),
                    launcher.args,
                    launcher.stage.map(Arc::new),
                )
            }
        };
        Ok::<_, io::Error>((
            executable,
            args,
            stage,
            platform::open_verified_worktree(&probe_path)?,
        ))
    })
    .await??;
    let script = stage.as_ref();
    let spawn = |command| async move {
        if let Some(script) = script {
            Stage::verify_async(script).await?;
        }
        spawn(command).await
    };
    let ((child, binding), image) = match executable {
        LaunchImage::Native(executable) => {
            Launch {
                executable,
                cwd,
                directory,
                args: &args,
                environment,
            }
            .spawn_native_with(spawn)
            .await?
        }
        LaunchImage::Attested(executable) => {
            Launch {
                executable,
                cwd,
                directory,
                args: &args,
                environment,
            }
            .spawn_with(spawn)
            .await?
        }
    };
    Ok((
        IsolatedChild {
            child,
            _image: image,
            script: stage,
        },
        binding,
    ))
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
