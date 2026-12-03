//! The terminal Codex daemon's local control socket, authenticated before any protocol IO.

use artifactize_foundation::platform::process::{ChildIdentity, child_identity};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncWrite};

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

pub(crate) async fn connect(path: &Path, digests: Vec<String>) -> io::Result<(SharedIo, Peer)> {
    let (socket, pid) = tokio::time::timeout(CONNECT_TIMEOUT, os::connect(path)).await??;
    let peer = crate::task::blocking(move || {
        let owner = child_identity(pid)?;
        let image = Image::for_peer(owner, &digests)?;
        Ok::<_, io::Error>(Peer { owner, image })
    })
    .await??;
    Ok((socket, peer))
}
