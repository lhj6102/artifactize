//! The terminal Codex daemon's local control socket, authenticated before any protocol IO.

use artifactize_foundation::platform::process::{ChildIdentity, child_identity};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use super::{environment, home_directory, image::Image};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(unix)]
use unix as os;
#[cfg(windows)]
use windows as os;
#[cfg(windows)]
pub(super) use windows::{open_peer_image, verify_peer_image};

pub(crate) trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
pub(crate) type SharedIo = Box<dyn Io>;

/// Retain the process start identity and a lease on its actual executable image.
pub(crate) struct Peer {
    owner: ChildIdentity,
    image: Image,
}

impl Peer {
    pub(crate) fn check(&self) -> io::Result<()> {
        if self.image.is_current_peer(self.owner) {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The Codex daemon no longer matches its admitted executable.",
            ))
        }
    }
}

pub(crate) fn endpoint(env: &BTreeMap<OsString, OsString>) -> Option<PathBuf> {
    let home = environment::lookup(env, "CODEX_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| home_directory().map(|home| home.join(".codex")))?;
    home.is_absolute().then(|| {
        home.join("app-server-control")
            .join("app-server-control.sock")
    })
}

/// A local connection should settle immediately; a missing daemon falls back to stdio.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) async fn connect(path: &Path, digest: String) -> io::Result<(SharedIo, Arc<Peer>)> {
    let (socket, pid) = tokio::time::timeout(CONNECT_TIMEOUT, os::connect(path)).await??;
    let peer = crate::task::blocking(move || {
        let owner = child_identity(pid)?;
        let image = Image::for_peer(owner, &digest)?;
        Ok::<_, io::Error>(Peer { owner, image })
    })
    .await??;
    let peer = Arc::new(peer);
    Ok((
        Box::new(Authenticated {
            socket,
            peer: peer.clone(),
        }),
        peer,
    ))
}

/// Keep the proof on the native socket, including the WebSocket handshake, instead of
/// relying on an earlier ACP frame admission. Pending writes are checked again on repoll.
struct Authenticated {
    socket: SharedIo,
    peer: Arc<Peer>,
}

impl AsyncRead for Authenticated {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_read(cx, buf)
    }
}

impl AsyncWrite for Authenticated {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.peer.check()?;
        Pin::new(&mut self.socket).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.peer.check()?;
        Pin::new(&mut self.socket).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_shutdown(cx)
    }
}
