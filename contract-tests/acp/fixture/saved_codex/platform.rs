//! The control socket uses AF_UNIX even on Windows, not a Windows named pipe.
//! `socket2` provides this same interface on Linux, macOS, and Windows.

use std::{io, path::Path};

use socket2::{Domain, SockAddr, Socket, Type};

pub(super) fn listen(home: &Path) -> io::Result<Socket> {
    let path = home
        .join("app-server-control")
        .join("app-server-control.sock");
    listen_at(&path)
}

pub(super) fn listen_at(path: &Path) -> io::Result<Socket> {
    let listener = Socket::new(Domain::UNIX, Type::STREAM, None)?;
    listener.bind(&SockAddr::unix(path)?)?;
    // The scenario has one client and connects sequentially.
    listener.listen(1)?;
    Ok(listener)
}
