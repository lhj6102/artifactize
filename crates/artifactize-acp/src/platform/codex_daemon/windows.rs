//! Authenticate the process behind the Windows AF_UNIX control socket before sending data.

use std::{
    ffi::OsString,
    fs::File,
    io,
    os::windows::{
        ffi::OsStringExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, AsRawSocket, FromRawHandle, OwnedHandle, RawSocket},
    },
    path::Path,
    pin::Pin,
    ptr,
    task::{Context, Poll},
};

use socket2::{Domain, SockAddr, Socket, Type};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
};
use windows_sys::{
    Wdk::System::Threading::{NtQueryInformationProcess, ProcessImageFileMapping},
    Win32::{
        Foundation::{GENERIC_READ, HANDLE, STATUS_SUCCESS, WAIT_TIMEOUT},
        Networking::WinSock::{SIO_AF_UNIX_GETPEERPID, SOCKET_ERROR, WSAGetLastError, WSAIoctl},
        Security::{
            EqualSid, GetTokenInformation, PSID, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER,
            TokenElevation, TokenUser,
        },
        Storage::FileSystem::{FILE_EXECUTE, FILE_SHARE_READ, SYNCHRONIZE},
        System::Threading::{
            GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_ACCESS_RIGHTS,
            PROCESS_NAME_WIN32, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, WaitForSingleObject,
        },
    },
};

use super::SharedIo;

pub(super) async fn connect(path: &Path) -> io::Result<(SharedIo, u32)> {
    let directory = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let parent = directory.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let name = directory.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    // Pin the private rendezvous directory without following a junction at its final component.
    let directory = crate::platform::canonicalize(parent)?.join(name);
    let guard = crate::platform::open_verified_worktree(&directory)?;
    if !crate::platform::is_owner_only(&guard)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "The Codex daemon socket directory is not private to this account.",
        ));
    }
    let path = directory.join(path.file_name().ok_or(io::ErrorKind::InvalidInput)?);
    let address = SockAddr::unix(path)?;
    let socket = Socket::new(Domain::UNIX, Type::STREAM, None)?;
    socket.set_nonblocking(true)?;
    let pending = match socket.connect(&address) {
        Ok(()) => false,
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => true,
        Err(error) => return Err(error),
    };
    // On Windows Tokio registers the owned Winsock handle for readiness. Only byte IO and
    // SO_ERROR are used on this AF_UNIX socket, never the wrapper's TCP-specific methods.
    let socket = TcpStream::from_std(socket.into())?;
    if pending {
        socket.writable().await?;
        if let Some(error) = socket.take_error()? {
            return Err(error);
        }
    }
    let pid = peer_pid(socket.as_raw_socket())?;
    let process = authenticate(pid)?;
    if peer_pid(socket.as_raw_socket())? != pid {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok((
        Box::new(Stream {
            socket,
            _process: process,
        }),
        pid,
    ))
}

fn peer_pid(socket: RawSocket) -> io::Result<u32> {
    let mut pid = 0_u32;
    let mut returned = 0;
    // SAFETY: socket is live in the caller; the PID and byte count buffers are writable
    // for this synchronous call. No input buffer or overlapped operation is used.
    if unsafe {
        WSAIoctl(
            socket as _,
            SIO_AF_UNIX_GETPEERPID,
            ptr::null(),
            0,
            (&raw mut pid).cast(),
            size_of::<u32>() as u32,
            &mut returned,
            ptr::null_mut(),
            None,
        )
    } == SOCKET_ERROR
    {
        // SAFETY: retrieve the error for the failed Winsock call on this thread.
        return Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }));
    }
    // Some supported Windows builds report a nonzero PID but no output byte count.
    if pid == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "The Codex daemon socket did not report a peer PID.",
        ));
    }
    Ok(pid)
}

fn open_process(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> io::Result<OwnedHandle> {
    // SAFETY: this process query has no pointer arguments and returns an owned handle.
    let process = unsafe { OpenProcess(access, 0, pid) };
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcess returned a new owned handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(process) })
}

fn authenticate(pid: u32) -> io::Result<OwnedHandle> {
    let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE)?;
    // SAFETY: the current process pseudo-handle is valid and must not be closed.
    let current_token = query_token(unsafe { GetCurrentProcess() })?;
    let peer_token = query_token(process.as_raw_handle())?;
    let current = User::of(&current_token)?;
    let peer = User::of(&peer_token)?;
    // SAFETY: both SIDs point into still-live token information buffers.
    let same_user = unsafe { EqualSid(current.sid(), peer.sid()) } != 0;
    if !same_user || elevated(&current_token)? || elevated(&peer_token)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "The Codex daemon must run under the same account with neither process elevated.",
        ));
    }
    // SAFETY: the owned process handle has SYNCHRONIZE access; zero only tests its state.
    if unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } != WAIT_TIMEOUT {
        return Err(io::Error::new(
            io::ErrorKind::ConnectionAborted,
            "The Codex daemon exited during peer authentication.",
        ));
    }
    Ok(process)
}

/// Open and pin the file that backed the process's actual main executable section.
pub(in crate::platform) fn open_peer_image(pid: u32) -> io::Result<File> {
    let process = open_process(pid, PROCESS_QUERY_INFORMATION)?;
    // NT's maximum extended path length in UTF-16 code units, including its terminator.
    const PATH_UNITS: usize = 32_768;
    let mut units = vec![0_u16; PATH_UNITS];
    let mut length = PATH_UNITS as u32;
    // SAFETY: the process handle is live and both output buffers are writable for their sizes.
    if unsafe {
        QueryFullProcessImageNameW(
            process.as_raw_handle(),
            PROCESS_NAME_WIN32,
            units.as_mut_ptr(),
            &mut length,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let path = OsString::from_wide(&units[..length as usize]);
    let path = crate::platform::canonicalize(Path::new(&path))?;
    let file = crate::platform::open_no_follow(
        File::options()
            .access_mode(GENERIC_READ | FILE_EXECUTE | SYNCHRONIZE)
            .share_mode(FILE_SHARE_READ),
        &path,
    )?;
    verify_mapping(&process, &file)?;
    Ok(file)
}

/// Recheck the mapping against the already pinned file, not a newly resolved pathname.
pub(in crate::platform) fn verify_peer_image(pid: u32, file: &File) -> io::Result<()> {
    verify_mapping(&open_process(pid, PROCESS_QUERY_INFORMATION)?, file)
}

fn verify_mapping(process: &OwnedHandle, file: &File) -> io::Result<()> {
    // ProcessImageFileMapping takes a file handle as *input*. The kernel compares the
    // process image section against that file object; a replaced pathname is not enough.
    let mut expected = file.as_raw_handle();
    // SAFETY: both handles remain live, and the storage holds one pointer-sized HANDLE.
    let status = unsafe {
        NtQueryInformationProcess(
            process.as_raw_handle(),
            ProcessImageFileMapping,
            (&raw mut expected).cast(),
            size_of::<HANDLE>() as u32,
            ptr::null_mut(),
        )
    };
    // Fail closed on unavailable or unsupported queries, not only a reported mismatch.
    if status != STATUS_SUCCESS {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "The Codex daemon process is not mapped from its verified executable file.",
        ));
    }
    Ok(())
}

fn query_token(process: HANDLE) -> io::Result<OwnedHandle> {
    let mut token = ptr::null_mut();
    // SAFETY: the caller holds a live process handle and token is a writable out pointer.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcessToken returned a new owned token handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(token) })
}

/// TokenUser contains a pointer; use pointer-aligned storage and retain it through EqualSid.
struct User(Vec<usize>);

impl User {
    fn of(token: &OwnedHandle) -> io::Result<Self> {
        let mut length = 0;
        // SAFETY: a null buffer and zero size request the required size for this live token.
        unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                ptr::null_mut(),
                0,
                &mut length,
            )
        };
        if (length as usize) < size_of::<TOKEN_USER>() {
            return Err(io::Error::last_os_error());
        }
        let mut storage = vec![0; (length as usize).div_ceil(size_of::<usize>())];
        // SAFETY: the buffer is aligned and has at least the number of bytes requested.
        if unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                storage.as_mut_ptr().cast(),
                length,
                &mut length,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(storage))
    }

    fn sid(&self) -> PSID {
        // SAFETY: the aligned, live buffer was filled successfully with TOKEN_USER and its SID.
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }
}

fn elevated(token: &OwnedHandle) -> io::Result<bool> {
    let mut elevation = TOKEN_ELEVATION::default();
    let mut returned = 0;
    // SAFETY: the query reads a live token and writes the elevation and byte-count outputs.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            (&raw mut elevation).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(elevation.TokenIsElevated != 0)
}

struct Stream {
    socket: TcpStream,
    // Keep the process object alive so the peer PID cannot be recycled during subsequent
    // image admission checks or while the authenticated connection remains open.
    _process: OwnedHandle,
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().socket).poll_read(cx, buffer)
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().socket).poll_write(cx, bytes)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().socket).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().socket).poll_shutdown(cx)
    }
}
