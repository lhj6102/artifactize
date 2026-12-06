//! Owned bounded probes and native sign-in processes.
use artifactize_foundation::platform::process::{self, Child, ChildIdentity, ProcessOutcome};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    io,
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    pin::Pin,
    process::Stdio,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite},
    process::ChildStdin,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use crate::{
    catalog::AgentSpec,
    launcher::{Arguments, Launcher, Sources},
    native,
    platform::{self, image::Image, script_stage::Stage},
    redactor::StreamRedactor,
    task::blocking,
    wire::IsolatedConnection,
};
use artifactize_foundation::platform::executable::{Admission, Console, Launch};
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
    pub workspace: Option<PathBuf>,
    pub env: BTreeMap<OsString, OsString>,
    pub timeout: Duration,
}

pub(crate) struct Output {
    pub status: ProcessOutcome,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Bound each retained stream independently while continuing to drain noisy probes.
const PROBE_OUTPUT_BYTES: u64 = 128 * 1024;

fn installer_command(command: &Install) -> io::Result<process::ResolvedCommand> {
    let mut env = platform::environment::for_child(&command.env).into_owned();
    let sources = Sources::discover(command.workspace.as_deref())?;
    platform::environment::retain_path_entries(&mut env, |entry| {
        platform::canonicalize(entry).is_ok_and(|target| {
            [entry, target.as_path()].into_iter().all(|directory| {
                sources.check(directory).is_ok()
                    && platform::launch_source::checkout_root(directory)
                        .is_ok_and(|root| root.is_none())
            })
        })
    });
    let name = match command.tool {
        Installer::Npm => "npm",
        Installer::Uv => "uv",
    };
    let program = process::resolve_with(Path::new(name), &command.cwd, |key| {
        platform::environment::lookup(&env, key).map(ToOwned::to_owned)
    })?;
    if platform::launch_source::repository_root(program.path())?.is_some()
        || platform::launch_source::repository_root(program.canonical_path())?.is_some()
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
    pub fn identify(admission: Admission) -> io::Result<Self> {
        Ok(Self {
            image: Image::for_command(&admission.image)?,
            owner: admission.identity,
        })
    }

    pub async fn validate(&self, child: &mut Child) -> io::Result<()> {
        if !matches!(child.try_wait_leader(), Ok(None)) || self.check().is_err() {
            let _ = terminate(child).await;
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "ACP process did not start with the admitted executable image",
            ));
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn owner_pid(&self) -> u32 {
        self.owner.pid.get()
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

/// Check the actual process on every native pipe write, including retries after the pipe
/// becomes writable again. A bundled bridge cannot accidentally use an unguarded raw pipe.
pub(crate) struct AdmittedStdin {
    pipe: ChildStdin,
    live: Option<Arc<LiveChild>>,
}

impl AdmittedStdin {
    pub(crate) fn new(pipe: ChildStdin, live: &Arc<LiveChild>) -> Self {
        Self {
            pipe,
            live: Some(live.clone()),
        }
    }

    #[cfg(test)]
    pub(crate) fn fixture(pipe: ChildStdin) -> Self {
        Self { pipe, live: None }
    }
}

impl AsyncWrite for AdmittedStdin {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        if let Some(live) = &self.live {
            live.check()?;
        }
        Pin::new(&mut self.pipe).poll_write(cx, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(live) = &self.live {
            live.check()?;
        }
        Pin::new(&mut self.pipe).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.pipe).poll_shutdown(cx)
    }
}

/// An isolated agent invocation retains its pinned image and staged code.
pub(crate) struct IsolatedChild {
    child: Child,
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
        Location {
            cwd,
            worktree,
            environment,
        },
        match invocation {
            Invocation::Probe => Console::Inherit,
            Invocation::SignIn => Console::Hidden,
        },
        &[],
        async |_| Ok(()),
    )
    .await?;
    Ok(child)
}

/// Non-workspace ACP traffic is limited to model inspection and sign-out. Every write
/// still checks the admitted native image and any staged script.
pub(crate) struct IsolatedAuthority {
    live: Arc<LiveChild>,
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

pub(crate) async fn spawn_isolated_acp(
    spec: &AgentSpec,
    arguments: Arguments<'_>,
    directory: &platform::PrivateTempDir,
    worktree: Option<&Path>,
    environment: &BTreeMap<OsString, OsString>,
    redactor: StreamRedactor,
) -> io::Result<(IsolatedChild, IsolatedConnection)> {
    let cwd = directory.path();
    let bundled = native::Kind::of(spec)
        .map(|kind| kind.invocation(None).map(|invocation| (kind, invocation)))
        .transpose()
        .map_err(io::Error::other)?;
    let session_args = bundled
        .as_ref()
        .map_or(&[][..], |(_, invocation)| invocation.args.as_slice());
    let (mut child, live) = spawn_isolated_with(
        spec,
        arguments,
        Location {
            cwd,
            worktree,
            environment,
        },
        Console::Inherit,
        session_args,
        async |admission| LiveChild::identify(admission),
    )
    .await?;
    live.validate(&mut child).await?;
    let live = Arc::new(live);
    let stdout = child.stdout().take().expect("isolated ACP stdout is piped");
    let stdin = child.stdin().take().expect("isolated ACP stdin is piped");
    let stdin = AdmittedStdin::new(stdin, &live);
    let authority = IsolatedAuthority {
        live,
        script: child.script.clone(),
        cwd: cwd.to_owned(),
    };
    let connection = IsolatedConnection::new(spec, stdout, stdin, redactor, authority, bundled);
    Ok((child, connection))
}

struct Location<'a> {
    cwd: &'a Path,
    worktree: Option<&'a Path>,
    environment: &'a BTreeMap<OsString, OsString>,
}

async fn spawn_isolated_with<T, F>(
    spec: &AgentSpec,
    arguments: Arguments<'_>,
    Location {
        cwd,
        worktree,
        environment,
    }: Location<'_>,
    console: Console,
    session_args: &[OsString],
    before_admit: impl FnOnce(Admission) -> F,
) -> io::Result<(IsolatedChild, T)>
where
    F: Future<Output = io::Result<T>>,
{
    let trace = platform::e2e_trace::Phase::begin("isolated native launch");
    let spec = spec.clone();
    let (launch_args, version_args) = match arguments {
        Arguments::Launch(args) => (args.to_vec(), None),
        Arguments::Version { launch, version } => (launch.to_vec(), Some(version.to_vec())),
    };
    let probe_path = cwd.to_owned();
    let worktree = worktree.map(Path::to_owned);
    let env = environment.clone();
    let (executable, mut args, stage, directory) = blocking(move || {
        let arguments =
            version_args
                .as_deref()
                .map_or(Arguments::Launch(&launch_args), |version| {
                    Arguments::Version {
                        launch: &launch_args,
                        version,
                    }
                });
        let inspecting = platform::e2e_trace::Phase::begin("isolated launch inspection");
        let sources = Sources::discover(worktree.as_deref())?;
        inspecting.mark("source roots checked");
        let launcher = Launcher::plan(&spec, arguments, &probe_path, &sources, &env, true)
            .map_err(io::Error::other)?;
        inspecting.done();
        Ok::<_, io::Error>((
            launcher.executable,
            launcher.args,
            launcher.stage.map(Arc::new),
            platform::open_verified_worktree(&probe_path)?,
        ))
    })
    .await??;
    trace.mark("plan ready");
    args.extend_from_slice(session_args);
    let script = stage.as_ref();
    let registered = |admission| {
        trace.mark("native child created");
        async move {
            if let Some(script) = script {
                Stage::verify_async(script).await?;
            }
            before_admit(admission).await
        }
    };
    let (child, binding) = Launch {
        executable,
        cwd,
        directory,
        args: &args,
        environment,
    }
    .spawn_native_registered(console, registered)
    .await
    .inspect_err(|error| trace.io_error(error))?;
    trace.done();
    Ok((
        IsolatedChild {
            child,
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

/// Run the installed CLI's native updater, never its unverified shell wrapper. A supported
/// script updater executes its verified entrypoint with the host's normal update environment.
pub(crate) async fn run_update(
    spec: &AgentSpec,
    args: &[&str],
    cwd: &Path,
    worktree: Option<&Path>,
    environment: &BTreeMap<OsString, OsString>,
    deadline: Duration,
    cancel: CancellationToken,
) -> io::Result<Output> {
    if cancel.is_cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let env = platform::environment::for_child(environment);
    let program = process::resolve_with(Path::new(&spec.program), cwd, |name| {
        platform::environment::lookup(&env, name).map(ToOwned::to_owned)
    })?;
    let sources = Sources::discover(worktree)?;
    let check = |path: &Path| {
        sources.check(path)?;
        if platform::launch_source::repository_root(path)?.is_some() {
            return Err(crate::LaunchError::from(
                "Agent updates require a CLI installed outside repositories",
            ));
        }
        Ok(())
    };
    // The launcher uses the platform's canonical spelling, which may remove the Windows
    // verbatim prefix retained by Program. Compare in the launcher's spelling on both sides.
    let installed = platform::canonicalize(program.canonical_path())?;
    check(program.path()).map_err(io::Error::other)?;
    check(&installed).map_err(io::Error::other)?;
    platform::launch_source::check_aliases(program.path(), check).map_err(io::Error::other)?;
    let mut env = env.into_owned();
    // Package managers and other tools the updater looks up must not come from a project either.
    platform::environment::retain_path_entries(&mut env, |entry| {
        let Ok(target) = platform::canonicalize(entry) else {
            return false;
        };
        [target.as_path(), entry].into_iter().all(|directory| {
            sources.check(directory).is_ok()
                && platform::launch_source::checkout_root(directory)
                    .is_ok_and(|root| root.is_none())
        })
    });
    // Resolve the same shim and code inputs as a probe before running the real updater.
    let update_args: Vec<_> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let verified = Launcher::plan(
        spec,
        Arguments::Launch(&update_args),
        cwd,
        &sources,
        &env,
        false,
    )
    .map_err(io::Error::other)?;
    if verified.fingerprint.resolved_executable != installed {
        return Err(io::Error::other(
            "The installed ACP updater changed during admission.",
        ));
    }
    if verified.fingerprint.executable_sha256 != verified.executable.sha256() {
        // Only the interpreted entrypoint is known, not the behavior of the outer
        // shell/batch shim. Execute the byte-checked plan, exactly as for a probe.
        let mut child = spawn_isolated(
            spec,
            Arguments::Launch(&update_args),
            cwd,
            worktree,
            &env,
            Invocation::Probe,
        )
        .await?;
        return collect(&mut child, deadline, cancel).await;
    }
    let mut command = program.command(args)?;
    command
        .current_dir(cwd)
        .env_clear()
        .envs(env.iter())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if cancel.is_cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let mut child = process::spawn_windowless(command).await?;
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
    let stderr = child.stderr().take().expect("probe stderr is piped");
    let reading = async {
        let (status, stdout, stderr) =
            tokio::try_join!(child.wait_leader(), capture(stdout), capture(stderr))?;
        Ok(Output {
            status,
            stdout,
            stderr,
        })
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
