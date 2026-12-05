//! A Codex socket is eligible only from a child this adapter started and still owns.
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::{native::CliIo, process::LiveChild};

pub(crate) trait Socket: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Socket for T {}

pub(crate) struct Endpoint {
    directory: super::PrivateTempDir,
    path: PathBuf,
}

impl Endpoint {
    pub(crate) fn create(workspace: &Path) -> Option<Self> {
        if !cfg!(target_os = "linux") {
            // The available local peer API must return the connected peer's PID.
            return None;
        }
        let directory = crate::workspace::isolated_probe("acp-", Some(workspace)).ok()?;
        let path = directory.path().join("socket");
        Some(Self { directory, path })
    }

    pub(crate) fn listen_arg(&self) -> Option<OsString> {
        Some(format!("unix://{}", super::os_unicode(self.path.as_os_str())?).into())
    }

    pub(crate) async fn connect(
        self,
        live: Arc<LiveChild>,
        io: CliIo,
    ) -> io::Result<Box<dyn Socket>> {
        let pipe = peer(&self.path, &live).await?;
        Ok(Box::new(Owned {
            pipe,
            live,
            _stdio: io,
            _directory: self.directory,
        }))
    }
}

#[cfg(target_os = "linux")]
async fn peer(path: &Path, live: &LiveChild) -> io::Result<tokio::net::UnixStream> {
    use std::time::Duration;
    // Wait briefly for the child to bind; older native versions fall back to stdio.
    const STARTUP_LIMIT: Duration = Duration::from_secs(2);
    const BIND_RETRY: Duration = Duration::from_millis(25);
    tokio::time::timeout(STARTUP_LIMIT, async {
        loop {
            live.check()?;
            match tokio::net::UnixStream::connect(path).await {
                Ok(pipe) => {
                    let expected = i32::try_from(live.owner_pid()).map_err(io::Error::other)?;
                    if pipe.peer_cred()?.pid() != Some(expected) {
                        return Err(io::ErrorKind::PermissionDenied.into());
                    }
                    live.check()?;
                    return Ok(pipe);
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    tokio::time::sleep(BIND_RETRY).await;
                }
                Err(error) => return Err(error),
            }
        }
    })
    .await?
}

#[cfg(not(target_os = "linux"))]
async fn peer(_: &Path, _: &LiveChild) -> io::Result<tokio::io::DuplexStream> {
    Err(io::ErrorKind::Unsupported.into())
}

struct Owned<P> {
    pipe: P,
    live: Arc<LiveChild>,
    _stdio: CliIo,
    _directory: super::PrivateTempDir,
}

impl<P: AsyncRead + Unpin> AsyncRead for Owned<P> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.pipe).poll_read(cx, bytes)
    }
}

impl<P: AsyncWrite + Unpin> AsyncWrite for Owned<P> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.live.check()?;
        Pin::new(&mut self.pipe).poll_write(cx, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.live.check()?;
        Pin::new(&mut self.pipe).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.pipe).poll_shutdown(cx)
    }
}
