use artifactize_foundation::platform::private as platform;
use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
    pin::Pin,
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf},
    net::windows::named_pipe::{NamedPipeClient, NamedPipeServer, ServerOptions},
};
use windows_sys::Win32::{
    Foundation::{ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE},
    Storage::FileSystem::{
        FILE_FLAG_OVERLAPPED, READ_CONTROL, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
    },
};

pub fn user() -> io::Result<String> {
    platform::user_identity()
}
/// Windows cannot lock the directory handle itself. Claim its actual identity so moving it
/// cannot allow another daemon to own it, even after deletion of the legacy owner.lock.
pub type DirectoryClaim = StateClaim;

pub fn claim_directory(directory: &platform::PinnedDir) -> io::Result<DirectoryClaim> {
    let (volume, index) = platform::file_identity(directory.handle())?.parts();
    claim(&format!("directory-{volume:016x}-{index:032x}"))
}

/// An owner-only global kernel name, independent of the named pipe or state directory.
pub struct StateClaim {
    _mutex: std::os::windows::io::OwnedHandle,
}

pub fn claim_state(identity: &str, _user: &str) -> io::Result<StateClaim> {
    claim(identity)
}

fn claim(identity: &str) -> io::Result<StateClaim> {
    use std::{
        mem,
        os::windows::io::{FromRawHandle, OwnedHandle},
    };
    use windows_sys::Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
        Security::SECURITY_ATTRIBUTES,
        System::Threading::{CreateMutexExW, SYNCHRONIZATION_SYNCHRONIZE},
    };
    let name = format!(r"Global\artifactize-chat-owner-{identity}")
        .encode_utf16()
        .chain([0])
        .collect::<Vec<_>>();
    let descriptor = platform::owner_descriptor()?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.as_ptr(),
        bInheritHandle: 0,
    };
    // SAFETY: the attributes and the NUL-terminated name are live for the create call.
    let mutex =
        unsafe { CreateMutexExW(&attributes, name.as_ptr(), 0, SYNCHRONIZATION_SYNCHRONIZE) };
    if mutex.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: GetLastError is thread-local. Read it before making any other Win32 calls.
    let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    // SAFETY: a successful CreateMutexExW returns one handle that we must close.
    let mutex = unsafe { OwnedHandle::from_raw_handle(mutex) };
    if exists {
        return Err(io::ErrorKind::AddrInUse.into());
    }
    Ok(StateClaim { _mutex: mutex })
}

pub fn account_profile() -> io::Result<PathBuf> {
    use std::{
        ffi::OsString,
        os::windows::{
            ffi::OsStringExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        ptr,
    };
    use windows_sys::Win32::{
        Security::TOKEN_QUERY,
        System::Threading::{GetCurrentProcess, OpenProcessToken},
        UI::Shell::GetUserProfileDirectoryW,
    };
    let mut token = ptr::null_mut();
    // SAFETY: this pseudo-handle names our process, and token is writable storage.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcessToken returned a new, owned handle.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut length = 0;
    // SAFETY: a null buffer and live length pointer request the required UTF-16 count.
    unsafe {
        GetUserProfileDirectoryW(token.as_raw_handle(), ptr::null_mut(), &mut length);
    }
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut home = vec![0u16; length as usize];
    // SAFETY: the buffer holds the stated number of writable UTF-16 units.
    if unsafe { GetUserProfileDirectoryW(token.as_raw_handle(), home.as_mut_ptr(), &mut length) }
        == 0
    {
        return Err(io::Error::last_os_error());
    }
    let end = home
        .iter()
        .position(|&unit| unit == 0)
        .ok_or(io::ErrorKind::InvalidData)?;
    // Use the profile belonging to the SID, not inherited USERPROFILE or LOCALAPPDATA.
    let home = PathBuf::from(OsString::from_wide(&home[..end]));
    #[cfg(all(debug_assertions, feature = "windows-contract-ssh-profile"))]
    let home = contract_ssh_home(home)?;
    Ok(home.join("AppData/Local/artifactize"))
}

/// Contract binaries exercise the native query above and the real relay below it, without
/// opening the runner's installed state or making test OS accounts. Validate the native answer
/// against the caller's independent token query before redirecting to an owned fixture home.
/// The fixture binary must never fall back to the real account's files.
#[cfg(all(debug_assertions, feature = "windows-contract-ssh-profile"))]
fn contract_ssh_home(native: PathBuf) -> io::Result<PathBuf> {
    let expected = std::env::var_os("CHAT_CONTRACT_EXPECTED_NATIVE_HOME").map(PathBuf::from);
    if expected.as_deref() != Some(native.as_path()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "The relay did not resolve the authenticated Windows profile.",
        ));
    }
    std::env::var_os("CHAT_CONTRACT_REMOTE_HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute() && home != &native)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "No isolated Windows SSH fixture home.",
            )
        })
}

pub const DEFAULT_CASE_SENSITIVE: bool = false;

pub fn address(identity: &str, _user: &str) -> io::Result<PathBuf> {
    Ok(PathBuf::from(format!(
        r"\\.\pipe\artifactize-chat-{identity}"
    )))
}
fn instance(address: &Path, first: bool) -> io::Result<NamedPipeServer> {
    let mut options = ServerOptions::new();
    options
        .first_pipe_instance(first)
        .reject_remote_clients(true)
        .access_system_security(false);
    private_pipe(&options, address)
}
pub struct Listener {
    address: PathBuf,
    pending: Option<NamedPipeServer>,
}
pub fn listen(address: &Path) -> io::Result<Listener> {
    Ok(Listener {
        address: address.into(),
        pending: Some(instance(address, true)?),
    })
}
impl Listener {
    pub async fn accept(&mut self) -> io::Result<Stream> {
        self.pending
            .as_ref()
            .expect("listening instance")
            .connect()
            .await?;
        // Keep a listening instance alive before handing the connected one to a client task.
        let next = instance(&self.address, false)?;
        let connected = self.pending.replace(next).expect("connected instance");
        Ok(Stream::Server(connected))
    }
}
/// Authenticate the Windows token on the actual connected peer. Impersonation identifies
/// the client that wrote the first handshake byte, so preserve that byte for framed input.
pub async fn authenticate(mut stream: Stream, owner: &str) -> io::Result<(String, super::Stream)> {
    let first = stream.read_u8().await?;
    let Stream::Server(server) = &stream else {
        unreachable!("accepted stream is a server")
    };
    let principal = peer_identity(server)?;
    if principal != owner {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let (read, write) = tokio::io::split(stream);
    Ok((
        principal,
        Box::new(tokio::io::join(
            std::io::Cursor::new([first]).chain(read),
            write,
        )),
    ))
}

fn peer_identity(server: &NamedPipeServer) -> io::Result<String> {
    use std::{
        mem,
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::ConvertSidToStringSidW, GetTokenInformation, RevertToSelf, TOKEN_QUERY,
            TOKEN_USER, TokenUser,
        },
        System::{
            Pipes::ImpersonateNamedPipeClient,
            Threading::{GetCurrentThread, OpenThreadToken},
        },
    };
    struct Impersonating;
    impl Drop for Impersonating {
        fn drop(&mut self) {
            // SAFETY: this synchronous scope alone impersonated the pipe peer on this thread.
            if unsafe { RevertToSelf() } == 0 {
                // Continuing with the client's token could authorize subsequent requests incorrectly.
                std::process::abort();
            }
        }
    }
    // SAFETY: handle belongs to the live pipe whose client just wrote a byte.
    if unsafe { ImpersonateNamedPipeClient(server.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let impersonating = Impersonating;
    let mut token = ptr::null_mut();
    // SAFETY: current thread's pseudo-handle and a writable output pointer.
    if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenThreadToken returned a new owned handle. Retain identity, not impersonation.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    drop(impersonating);
    let mut size = 0;
    // SAFETY: a null buffer asks for the byte size without writing a token record.
    unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            ptr::null_mut(),
            0,
            &mut size,
        );
    }
    if (size as usize) < mem::size_of::<TOKEN_USER>() {
        return Err(io::Error::last_os_error());
    }
    let mut buffer = vec![0usize; (size as usize).div_ceil(mem::size_of::<usize>())];
    // SAFETY: the buffer is aligned and has at least the requested size.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size,
            &mut size,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut sid = ptr::null_mut();
    // SAFETY: the initialized TOKEN_USER contains a SID valid for the live buffer.
    if unsafe { ConvertSidToStringSidW((*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut sid) }
        == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful conversion returns one NUL-terminated system allocation.
    let text = unsafe {
        let length = (0..)
            .find(|&offset| *sid.add(offset) == 0)
            .expect("terminated SID");
        let text = String::from_utf16(std::slice::from_raw_parts(sid, length));
        LocalFree(sid.cast());
        text
    };
    text.map_err(io::Error::other)
}

pub async fn connect(address: &Path) -> io::Result<Stream> {
    use std::os::windows::{fs::OpenOptionsExt, io::IntoRawHandle};
    // Check the exact connected pipe object, not a second instance that could race it.
    // Identification prevents the server from impersonating this client.
    let file = File::options()
        .access_mode(GENERIC_READ | GENERIC_WRITE | READ_CONTROL)
        .custom_flags(FILE_FLAG_OVERLAPPED | SECURITY_IDENTIFICATION | SECURITY_SQOS_PRESENT)
        .open(address)
        .map_err(|error| {
            if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) {
                io::ErrorKind::WouldBlock.into()
            } else {
                error
            }
        })?;
    if !platform::is_owner_only(&file)? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // SAFETY: the overlapped pipe handle is transferred exactly once to Tokio.
    let client = unsafe { NamedPipeClient::from_raw_handle(file.into_raw_handle()) }?;
    Ok(Stream::Client(client))
}
pub(super) fn pipe_closed(error: &io::Error) -> bool {
    use windows_sys::Win32::Foundation::{
        ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_LISTENING, ERROR_PIPE_NOT_CONNECTED,
    };
    error.raw_os_error().is_some_and(|code| {
        matches!(
            code as u32,
            ERROR_BROKEN_PIPE | ERROR_NO_DATA | ERROR_PIPE_LISTENING | ERROR_PIPE_NOT_CONNECTED
        )
    })
}

pub enum Stream {
    Server(NamedPipeServer),
    Client(NamedPipeClient),
}
impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Server(stream) => Pin::new(stream).poll_read(cx, buffer),
            Self::Client(stream) => Pin::new(stream).poll_read(cx, buffer),
        }
    }
}
impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Server(stream) => Pin::new(stream).poll_write(cx, bytes),
            Self::Client(stream) => Pin::new(stream).poll_write(cx, bytes),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Server(stream) => Pin::new(stream).poll_flush(cx),
            Self::Client(stream) => Pin::new(stream).poll_flush(cx),
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Server(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Client(stream) => Pin::new(stream).poll_shutdown(cx),
        }
    }
}
/// Create a named-pipe instance with the same owner-only security used for private files.
fn private_pipe(
    options: &tokio::net::windows::named_pipe::ServerOptions,
    address: &Path,
) -> io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    let descriptor = artifactize_foundation::platform::private::owner_descriptor()?;
    use std::mem;
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.as_ptr(),
        bInheritHandle: 0,
    };
    // SAFETY: valid SECURITY_ATTRIBUTES and descriptor kept alive through the create call.
    unsafe { options.create_with_security_attributes_raw(address, (&raw mut attributes).cast()) }
}
