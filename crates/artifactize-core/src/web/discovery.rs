//! Only a live, same-user IPC peer can give out a port. Nothing on disk advertises a
//! loopback address that could be reassigned to another program after a crash.
use std::{
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use artifactize_foundation::platform::{private::PinnedDir, process::resolved_command};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::{interval, sleep, timeout},
};

use super::Activity;
use crate::{
    changes::transport::Endpoint,
    platform::{self, FileIdentity, ipc},
};

/// Allow a cold executable to start even on a busy machine, but never wedge the caller.
const START: Duration = Duration::from_secs(15);
/// Bound the fixed-size handshake even when a client disappears halfway through it.
const HANDSHAKE: Duration = Duration::from_secs(1);
/// Notice a removed state tree promptly, without keeping a handle or working directory in it.
const CHECK: Duration = Duration::from_secs(1);

type ChildExit = tokio::task::JoinHandle<io::Result<platform::ProcessOutcome>>;

pub(super) struct Service {
    pub state: PathBuf,
    identity: FileIdentity,
    pub endpoint: Endpoint,
}

impl Service {
    pub fn new(state: &Path, program: &Path) -> io::Result<Self> {
        let state = platform::canonicalize(state)?;
        let identity = platform::file_identity(PinnedDir::open(&state)?.handle())?;
        let executable = platform::open_regular(&platform::canonicalize(program)?)?;
        let binary = platform::file_identity(&executable)?;
        // A rebuilt or replaced executable must not hand out links to an old UI. The
        // directory object also distinguishes a freshly created state at the same path.
        let namespace = format!("web-v1:{:?}:{:?}\0", identity.parts(), binary.parts());
        let endpoint = Endpoint::scoped(&state, namespace.as_bytes())?;
        Ok(Self {
            state,
            identity,
            endpoint,
        })
    }

    pub fn current(&self) -> bool {
        PinnedDir::open(&self.state)
            .and_then(|dir| platform::file_identity(dir.handle()))
            .is_ok_and(|id| id == self.identity)
    }

    fn launch(&self, program: &Path) -> io::Result<ChildExit> {
        let args = [
            OsStr::new("--state-dir"),
            self.state.as_os_str(),
            OsStr::new("__web"),
        ];
        let mut command = resolved_command(program, args)?;
        command
            .current_dir(program.parent().ok_or(io::ErrorKind::InvalidInput)?)
            .env_clear()
            .envs(platform::environment::for_engine())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(false);
        let mut child = platform::spawn_run(command)?;
        // Detect an immediate startup error. Once discovered, the waiting task stays
        // detached to reap the child if the submitter happens to outlive it.
        Ok(tokio::spawn(async move { child.wait().await }))
    }

    async fn request(&self, stop: bool) -> io::Result<u16> {
        let mut stream = self.endpoint.connect().await?;
        stream.write_all(self.endpoint.identity.as_bytes()).await?;
        stream.write_u8(u8::from(stop)).await?;
        stream.flush().await?;
        stream.read_u16().await
    }

    async fn answer(
        &self,
        mut peer: ipc::Stream,
        port: u16,
        activity: &Activity,
    ) -> io::Result<bool> {
        ipc::validate_peer(&peer)?;
        let expected = self.endpoint.identity.as_bytes();
        let mut identity = vec![0; expected.len()];
        peer.read_exact(&mut identity).await?;
        let stop = peer.read_u8().await?;
        if identity != expected || stop > 1 || !self.current() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        activity.touch();
        peer.write_u16(port).await?;
        peer.flush().await?;
        Ok(stop == 1)
    }

    pub async fn until_idle(
        &self,
        mut listener: ipc::Listener,
        port: u16,
        activity: &Activity,
    ) -> io::Result<()> {
        let mut check = interval(CHECK);
        loop {
            tokio::select! {
                _ = check.tick() => {
                    if !self.current() || activity.idle() {
                        return Ok(());
                    }
                }
                peer = listener.accept() => {
                    // Serialize discovery with the idle decision. A successful reply renews
                    // the lease before an idle shutdown can take the advertised port away.
                    if let Ok(Ok(true)) = timeout(HANDSHAKE, self.answer(peer?, port, activity)).await {
                        return Ok(());
                    }
                }
            }
        }
    }
}

/// Return this state and executable's live browser origin, starting a detached copy if needed.
/// `program` is the absolute path of the CLI, not a command from the project or the browser.
pub async fn ensure(state: &Path, program: &Path) -> io::Result<String> {
    let service = Service::new(state, program)?;
    timeout(START, async {
        let mut child: Option<ChildExit> = None;
        loop {
            if let Ok(port) = service.request(false).await {
                return Ok(format!("http://127.0.0.1:{port}"));
            }
            if let Some(wait) = &mut child {
                if wait.is_finished() {
                    let status = crate::task::joined(wait.await).map_err(io::Error::other)??;
                    if service.endpoint.elect()?.is_some() {
                        return Err(io::Error::other(format!(
                            "Browser service exited during startup: {status}"
                        )));
                    }
                    // Our child lost the election to a simultaneous launcher.
                    child = None;
                }
            } else if service.endpoint.elect()?.is_some() {
                child = Some(service.launch(program)?);
            }
            sleep(platform::FILE_LOCK_RETRY_INTERVAL).await;
        }
    })
    .await
    .map_err(|_| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            "The browser service did not start.",
        )
    })?
}

/// End a fixture's service and wait until it has released discovery and the listening socket.
#[cfg(any(test, feature = "test-support"))]
pub async fn shutdown(state: &Path, program: &Path) -> io::Result<()> {
    let service = Service::new(state, program)?;
    timeout(START, async {
        if service.endpoint.elect()?.is_some() {
            return Ok(());
        }
        service.request(true).await?;
        while service.endpoint.elect()?.is_none() {
            sleep(platform::FILE_LOCK_RETRY_INTERVAL).await;
        }
        Ok(())
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "The browser service did not stop."))?
}
