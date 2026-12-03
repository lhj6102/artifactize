use std::{io, path::Path};
use tokio::net::UnixStream;

use super::SharedIo;

pub(super) async fn connect(path: &Path) -> io::Result<(SharedIo, u32)> {
    // Codex uses a short filesystem alias on Unix. Resolve it before connect, then
    // verify the credentials of the kernel socket, not the ownership of the alias.
    let path = crate::platform::canonicalize(path)?;
    let socket = UnixStream::connect(path).await?;
    let credentials = socket.peer_cred()?;
    // SAFETY: geteuid is a read-only query for the current process and takes no arguments.
    if credentials.uid() != unsafe { libc::geteuid() } {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let pid = credentials
        .pid()
        .and_then(|pid| u32::try_from(pid).ok())
        .filter(|pid| *pid != 0)
        .ok_or(io::ErrorKind::PermissionDenied)?;
    Ok((Box::new(socket), pid))
}
