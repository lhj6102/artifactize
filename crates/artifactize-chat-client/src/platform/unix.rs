use artifactize_foundation::platform::private as platform;
use std::{
    fs, io,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};
use tokio::net::{UnixListener, UnixStream};
pub const DEFAULT_CASE_SENSITIVE: bool = true;
pub type Stream = UnixStream;
pub struct Listener {
    listener: UnixListener,
}
pub fn user() -> io::Result<String> {
    Ok(current_user().to_string())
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

/// Compute and validate the parent namespace of this endpoint.
fn directory(identity: &str, user: &str) -> io::Result<PathBuf> {
    let namespace = &identity[..NAMESPACE_HEX_CHARS];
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
    Ok(root.join(format!("artifactize-chat-{user}-{namespace}")))
}
pub fn address(identity: &str, user: &str) -> io::Result<PathBuf> {
    Ok(directory(identity, user)?.join("chat.sock"))
}
fn validate_socket(address: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(address)?;
    if !metadata.file_type().is_socket() || metadata.uid().to_string() != user()? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}
pub fn listen(address: &Path) -> io::Result<Listener> {
    let parent = address.parent().expect("socket has a runtime directory");
    match platform::create_private_dir(parent) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    validate_directory(parent)?;
    // Only an elected owner reaches here; a crashed predecessor's socket can be removed.
    match validate_socket(address) {
        Ok(()) => fs::remove_file(address)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = Listener {
        listener: UnixListener::bind(address)?,
    };
    fs::set_permissions(address, fs::Permissions::from_mode(OWNER_READ_WRITE))?;
    Ok(listener)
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
pub fn peer(stream: &Stream, owner: &str) -> io::Result<String> {
    let principal = stream.peer_cred()?.uid().to_string();
    if principal != owner {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(principal)
}

/// The socket is not accessible to any other user even if its directory mode changes.
const OWNER_READ_WRITE: u32 = 0o600;
const GROUP_OTHER_WRITE_BITS: u32 = 0o022;
fn current_user() -> u32 {
    // SAFETY: geteuid needs no arguments and only reads the current OS principal.
    unsafe { libc::geteuid() }
}
impl Drop for Listener {
    fn drop(&mut self) {
        if let Ok(addr) = self.listener.local_addr()
            && let Some(path) = addr.as_pathname()
        {
            let _ = fs::remove_file(path);
            if let Some(parent) = path.parent() {
                let _ = fs::remove_dir(parent);
            }
        }
    }
}
