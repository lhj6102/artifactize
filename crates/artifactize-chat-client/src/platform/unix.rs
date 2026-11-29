use artifactize_foundation::platform::{files, private as platform};
use std::{
    fs::{self, File},
    io,
    os::unix::{
        ffi::OsStrExt,
        fs::{FileTypeExt, MetadataExt, PermissionsExt},
    },
    path::{Path, PathBuf},
};
use tokio::net::{UnixListener, UnixStream};
pub const DEFAULT_CASE_SENSITIVE: bool = true;
pub type Stream = UnixStream;
pub struct Listener {
    listener: UnixListener,
    _runtime: Runtime,
}
pub fn user() -> io::Result<String> {
    artifactize_foundation::platform::private::user_identity()
}
pub struct DirectoryClaim;

pub fn claim_directory(directory: &platform::PinnedDir) -> io::Result<DirectoryClaim> {
    lock_state(directory)?;
    Ok(DirectoryClaim)
}

fn lock_state(directory: &platform::PinnedDir) -> io::Result<()> {
    // Lock the directory object as well as the legacy file. Unlinking owner.lock while
    // serving cannot let a second current daemon acquire the same state by name.
    directory.handle().try_lock().map_err(|error| match error {
        fs::TryLockError::WouldBlock => io::Error::new(
            io::ErrorKind::AddrInUse,
            "A Chat daemon already owns this state directory.",
        ),
        fs::TryLockError::Error(error) => error,
    })
}

// A bound Linux abstract name cannot be unlinked and leaves no filesystem entry
// when an owner dies. This stream socket is never listened on or connectable.
#[cfg(target_os = "linux")]
pub struct StateClaim {
    _socket: std::os::fd::OwnedFd,
}

#[cfg(target_os = "linux")]
pub fn claim_state(identity: &str, _user: &str) -> io::Result<StateClaim> {
    use std::{
        mem,
        os::fd::{AsRawFd, FromRawFd, OwnedFd},
        ptr,
    };

    let name = format!("artifactize-chat-owner-{identity}");
    // SAFETY: a zeroed Unix socket address is valid storage. The leading zero
    // in sun_path selects the abstract namespace instead of a path.
    let mut address: libc::sockaddr_un = unsafe { mem::zeroed() };
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    let Some(bytes) = address.sun_path.get_mut(1..=name.len()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    for (slot, byte) in bytes.iter_mut().zip(name.bytes()) {
        *slot = byte as libc::c_char;
    }
    let len = mem::offset_of!(libc::sockaddr_un, sun_path) + 1 + name.len();
    // SAFETY: socket returns a new descriptor or a negative error; CLOEXEC is atomic.
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: this is the sole owner of the new descriptor.
    let socket = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: the address covers the family, initial zero and exactly the name bytes.
    if unsafe {
        libc::bind(
            socket.as_raw_fd(),
            ptr::from_ref(&address).cast(),
            len as libc::socklen_t,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(StateClaim { _socket: socket })
}

// Unix without abstract sockets uses a private, separately locked directory under the
// stable system temporary root. It does not share a name or a lifetime with the listener.
#[cfg(not(target_os = "linux"))]
pub struct StateClaim {
    path: PathBuf,
    directory: platform::PinnedDir,
}

#[cfg(not(target_os = "linux"))]
pub fn claim_state(identity: &str, user: &str) -> io::Result<StateClaim> {
    let path = sticky_runtime_root()?.join(format!("artifactize-chat-owner-{user}-{identity}"));
    match platform::create_private_dir(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let directory = platform::PinnedDir::open(&path)?;
    lock_state(&directory)?;
    if !artifactize_foundation::platform::executable::same_directory(directory.handle(), &path)? {
        return Err(io::ErrorKind::AddrNotAvailable.into());
    }
    Ok(StateClaim { path, directory })
}

#[cfg(not(target_os = "linux"))]
impl Drop for StateClaim {
    fn drop(&mut self) {
        if artifactize_foundation::platform::executable::same_directory(
            self.directory.handle(),
            &self.path,
        )
        .unwrap_or(false)
        {
            let _ = fs::remove_dir(&self.path);
        }
    }
}

pub fn account_profile() -> io::Result<PathBuf> {
    use std::{
        ffi::{CStr, OsStr},
        mem::MaybeUninit,
        ptr,
    };
    // NSS-backed installations can require more than a typical passwd record.
    const FIRST_RECORD_BYTES: usize = 1024;
    const MAX_RECORD_BYTES: usize = 1024 * 1024;
    let mut bytes = vec![0; FIRST_RECORD_BYTES];
    loop {
        let mut passwd = MaybeUninit::<libc::passwd>::uninit();
        let mut result = ptr::null_mut();
        // SAFETY: records and the buffer outlive the call and any use of pointers it returns.
        let code = unsafe {
            libc::getpwuid_r(
                current_user(),
                passwd.as_mut_ptr(),
                bytes.as_mut_ptr(),
                bytes.len(),
                &mut result,
            )
        };
        match code {
            0 if !result.is_null() => {
                // SAFETY: a non-null successful result points to the initialized record,
                // and pw_dir is a NUL-terminated field in the live buffer.
                let home = unsafe { CStr::from_ptr((*result).pw_dir).to_bytes() };
                let home = Path::new(OsStr::from_bytes(home));
                if home.is_absolute() {
                    return Ok(home.join(".local/state/artifactize"));
                }
                return Err(io::ErrorKind::InvalidData.into());
            }
            0 => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "No home directory for the Chat account",
                ));
            }
            libc::ERANGE if bytes.len() < MAX_RECORD_BYTES => bytes.resize(bytes.len() * 2, 0),
            error => return Err(io::Error::from_raw_os_error(error)),
        }
    }
}

pub fn validate_directory(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir()
        || metadata.uid().to_string() != user()?
        || !platform::is_private_dir(path)?
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}
// MetadataExt reports u32 modes, while macOS libc uses u16 mode_t.
const STICKY_BIT: u32 = 0o1000;

/// Use 96 bits of the full digest in the runtime directory name to fit Unix socket paths.
/// It is not authentication; ownership and the complete registration identity still apply.
const NAMESPACE_HEX_CHARS: usize = 24;

/// Prefer a system-managed runtime directory rather than accepting an environment-chosen
/// path that a relay caller can inject. Short names preserve sockaddr_un room on macOS.
fn directory(identity: &str, user: &str) -> io::Result<PathBuf> {
    let namespace = &identity[..NAMESPACE_HEX_CHARS];
    if let Some(root) = private_runtime(user) {
        let directory = root.join(format!("afz-chat-{namespace}"));
        // Leave room for the final slash, socket filename and the terminating NUL.
        if directory.join(SOCKET).as_os_str().as_bytes().len() < socket_path_limit() {
            return Ok(directory);
        }
    }
    Ok(sticky_runtime_root()?.join(format!("artifactize-chat-{user}-{namespace}")))
}

fn sticky_runtime_root() -> io::Result<&'static Path> {
    // The standard OS temporary root is shared but sticky. The 0700 child is both short
    // enough for sockaddr_un and owned by this user. No environment-chosen endpoint path.
    // macOS's /tmp is a link. Use its fixed physical target, not a canonicalized path
    // chosen by following an arbitrary link, and check its non-replaceable parents too.
    #[cfg(target_os = "macos")]
    let root = Path::new("/private/tmp");
    #[cfg(not(target_os = "macos"))]
    let root = Path::new("/tmp");
    for parent in root.ancestors().skip(1) {
        let metadata = fs::symlink_metadata(parent)?;
        if !metadata.is_dir()
            || metadata.uid() != 0
            || metadata.mode() & GROUP_OTHER_WRITE_BITS != 0
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    let metadata = fs::symlink_metadata(root)?;
    if !metadata.is_dir() || metadata.uid() != 0 || metadata.mode() & STICKY_BIT == 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(root)
}
pub fn address(identity: &str, user: &str) -> io::Result<PathBuf> {
    Ok(directory(identity, user)?.join(SOCKET))
}
const SOCKET: &str = "chat.sock";

fn socket_path_limit() -> usize {
    // SAFETY: the C sockaddr structure is valid when zeroed; only the array length is used.
    let address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    address.sun_path.len()
}

#[cfg(target_os = "linux")]
fn private_runtime(user: &str) -> Option<PathBuf> {
    let path = Path::new("/run/user").join(user);
    runtime_root(path)
}

#[cfg(target_os = "macos")]
fn private_runtime(_user: &str) -> Option<PathBuf> {
    use std::ffi::{CStr, OsStr};
    // SAFETY: confstr with a null buffer asks only for the number of bytes required.
    let size = unsafe { libc::confstr(libc::_CS_DARWIN_USER_TEMP_DIR, std::ptr::null_mut(), 0) };
    if size == 0 {
        return None;
    }
    let mut bytes = vec![0u8; size];
    // SAFETY: confstr will write at most `size` bytes to the allocated buffer.
    let written = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_TEMP_DIR,
            bytes.as_mut_ptr().cast(),
            size,
        )
    };
    if written == 0 || written > size {
        return None;
    }
    let path = Path::new(OsStr::from_bytes(
        CStr::from_bytes_until_nul(&bytes).ok()?.to_bytes(),
    ));
    runtime_root(path.canonicalize().ok()?)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn private_runtime(_user: &str) -> Option<PathBuf> {
    None
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn runtime_root(path: PathBuf) -> Option<PathBuf> {
    validate_directory(&path).ok()?;
    for parent in path.ancestors().skip(1) {
        let metadata = fs::symlink_metadata(parent).ok()?;
        if !metadata.is_dir()
            || !matches!(metadata.uid(), 0) && metadata.uid() != current_user()
            || metadata.mode() & GROUP_OTHER_WRITE_BITS != 0
        {
            return None;
        }
    }
    Some(path)
}

fn validate_socket(address: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(address)?;
    if !metadata.file_type().is_socket() || metadata.uid().to_string() != user()? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}
pub fn listen(address: &Path) -> io::Result<Listener> {
    let mut runtime = Runtime::take(address)?;
    // The runtime directory has its own lease: even a different state directory moved
    // into the old pathname cannot retire a live listener's name.
    match validate_socket(address) {
        Ok(()) => fs::remove_file(address)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(address)?;
    let bound = fs::symlink_metadata(address)?;
    runtime.socket = Some((bound.dev(), bound.ino()));
    fs::set_permissions(address, fs::Permissions::from_mode(OWNER_READ_WRITE))?;
    Ok(Listener {
        listener,
        _runtime: runtime,
    })
}

struct Runtime {
    directory: File,
    address: PathBuf,
    socket: Option<(u64, u64)>,
}
impl Runtime {
    fn take(address: &Path) -> io::Result<Self> {
        let parent = address.parent().expect("socket has a runtime directory");
        match platform::create_private_dir(parent) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let directory = files::open_no_follow(File::options().read(true), parent)?;
        if !directory.metadata()?.is_dir() || !platform::is_owner_only(&directory)? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        directory.try_lock().map_err(|error| match error {
            fs::TryLockError::WouldBlock => io::ErrorKind::AddrInUse.into(),
            fs::TryLockError::Error(error) => error,
        })?;
        let runtime = Self {
            directory,
            address: address.to_owned(),
            socket: None,
        };
        if !runtime.still_named() {
            return Err(io::ErrorKind::AddrNotAvailable.into());
        }
        Ok(runtime)
    }
    fn parent(&self) -> &Path {
        self.address
            .parent()
            .expect("socket has a runtime directory")
    }
    fn still_named(&self) -> bool {
        artifactize_foundation::platform::executable::same_directory(&self.directory, self.parent())
            .unwrap_or(false)
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        if self.still_named() {
            if let Ok(metadata) = fs::symlink_metadata(&self.address)
                && metadata.file_type().is_socket()
                && self.socket == Some((metadata.dev(), metadata.ino()))
            {
                let _ = fs::remove_file(&self.address);
            }
            // Remove only an empty directory. Never traverse unknown or inserted entries.
            let _ = fs::remove_dir(self.parent());
        }
    }
}

pub async fn connect(address: &Path) -> io::Result<Stream> {
    validate_directory(address.parent().expect("socket has a runtime directory"))?;
    validate_socket(address)?;
    let stream = UnixStream::connect(address).await?;
    if stream.peer_cred()?.uid().to_string() != user()? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(stream)
}
impl Listener {
    pub async fn accept(&mut self) -> io::Result<Stream> {
        let (stream, _) = self.listener.accept().await?;
        Ok(stream)
    }
}
pub async fn authenticate(stream: Stream, owner: &str) -> io::Result<(String, super::Stream)> {
    let principal = stream.peer_cred()?.uid().to_string();
    if principal != owner {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok((principal, Box::new(stream)))
}

/// The socket is not accessible to any other user even if its directory mode changes.
const OWNER_READ_WRITE: u32 = 0o600;
const GROUP_OTHER_WRITE_BITS: u32 = 0o022;
fn current_user() -> u32 {
    // SAFETY: geteuid needs no arguments and only reads the current OS principal.
    unsafe { libc::geteuid() }
}
