//! Chat's local endpoint and literal process launches.
use artifactize_foundation::platform::{
    executable, files, paths,
    private::{self, PinnedDir, PinnedFile},
    process, program,
};
use sha2::{Digest, Sha256};
use std::{
    io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::io::{AsyncRead, AsyncWrite};

pub mod path_serde;
pub mod terminal;
#[cfg(test)]
mod tests;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(unix)]
use unix as native;
#[cfg(windows)]
use windows as native;

pub use files::{path_from_text, path_text};

/// Endpoint identity is derived from the canonical state directory and the OS principal.
/// The transport authenticates the principal, not knowledge of this digest.
pub struct Endpoint(PathBuf);

/// The lease covers both the directory object and its canonical name, independently
/// of the listener. Moving either the state directory or the endpoint cannot let
/// a replacement start writing under the same configured name.
#[derive(Clone)]
pub struct Owner(Arc<OwnedState>);
struct OwnedState {
    path: PathBuf,
    principal: String,
    directory: PinnedDir,
    _lease: std::fs::File,
    _directory_claim: native::DirectoryClaim,
    _claim: native::StateClaim,
}

/// How long a claim released a moment ago may still read as held. A child that any thread of
/// this process forks shares the process's open files, and with them the claims' locks, until
/// it starts its program; a state released here and taken again here can wait for that.
const RELEASE_GRACE: Duration = Duration::from_secs(1);

impl Owner {
    /// Acquire ownership of a Chat state directory disjoint from the caller's profile, if known.
    /// A state another owner holds is refused once it is still held after the release grace.
    pub fn take(state: &Path, profile: Option<&Path>) -> io::Result<Self> {
        let refuse_at = Instant::now() + RELEASE_GRACE;
        loop {
            match Self::claim(state, profile) {
                Err(error)
                    if error.kind() == io::ErrorKind::AddrInUse && Instant::now() < refuse_at =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                taken => return taken,
            }
        }
    }

    fn claim(state: &Path, profile: Option<&Path>) -> io::Result<Self> {
        let path = paths::resolve_target(state)?;
        if let Some(profile) = profile {
            exclusive_path(&path, profile)?;
        }
        let principal = native::user()?;
        private::create_private_dir_all(&path)?;
        let directory = PinnedDir::open(&path)?;
        let directory_claim = native::claim_directory(&directory)?;
        let claim = native::claim_state(&state_identity(&path, &principal), &principal)?;
        check_state_name(&directory, &path)?;
        let lease = lock_owner(&directory)?;
        directory.file(STATE_MARKER.as_ref(), PinnedFile::OpenOrCreate)?;
        check_state_name(&directory, &path)?;
        Ok(Self(Arc::new(OwnedState {
            path,
            principal,
            directory,
            _lease: lease,
            _directory_claim: directory_claim,
            _claim: claim,
        })))
    }

    pub fn state(&self) -> &Path {
        &self.0.path
    }

    pub fn directory(&self) -> &PinnedDir {
        &self.0.directory
    }

    /// A missing or replaced path no longer names this leased directory.
    pub fn state_is_present(&self) -> bool {
        check_state_name(self.directory(), self.state()).is_ok()
    }

    /// Only this state's owner can bind, and the listener itself pins the lease.
    pub fn listen(&self) -> io::Result<Listener> {
        let endpoint = Endpoint::for_principal(self.state(), &self.0.principal)?;
        Ok(Listener {
            socket: native::listen(&endpoint.0)?,
            address: endpoint.0,
            owner: self.clone(),
        })
    }

    pub fn authorize(&self, caller: &Caller) -> io::Result<()> {
        if self.0.principal == caller.principal && Arc::ptr_eq(&self.0, &caller.owner.0) {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "This caller does not own the Chat state.",
            ))
        }
    }
}

fn check_state_name(directory: &PinnedDir, path: &Path) -> io::Result<()> {
    if executable::same_directory(directory.handle(), path)? {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            "The Chat state directory moved while taking ownership.",
        ))
    }
}

/// Issued only by the owned listener after OS peer authentication.
pub struct Caller {
    principal: String,
    owner: Owner,
}

impl Endpoint {
    pub fn for_state(state: &Path) -> io::Result<Self> {
        Self::for_principal(&paths::canonical_target(state)?, &native::user()?)
    }

    fn for_principal(state: &Path, user: &str) -> io::Result<Self> {
        native::address(&state_identity(state, user), user).map(Self)
    }

    pub async fn connect(&self) -> io::Result<Stream> {
        native::connect(&self.0)
            .await
            .map(|stream| Box::new(stream) as Stream)
    }
}

/// The listener disappeared or a connected transport closed before protocol admission.
pub(crate) fn disconnected(error: &io::Error) -> bool {
    #[cfg(windows)]
    if native::pipe_closed(error) {
        return true;
    }
    matches!(
        error.kind(),
        io::ErrorKind::NotFound
            | io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::NotConnected
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::UnexpectedEof
    )
}

fn state_identity(state: &Path, user: &str) -> String {
    let path = canonical_key(state);
    let mut hash = Sha256::new();
    hash.update(user.as_bytes());
    const IDENTITY_SEPARATOR: [u8; 1] = [0]; // Domain-separate principal and path.
    hash.update(IDENTITY_SEPARATOR);
    hash.update(path.as_bytes());
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn canonical_key(path: &Path) -> String {
    let sensitive = path
        .ancestors()
        .skip(1)
        .find_map(|ancestor| {
            files::open_directory(ancestor)
                .ok()
                .and_then(|file| files::case_sensitive(&file).ok())
        })
        .unwrap_or(native::DEFAULT_CASE_SENSITIVE);
    let text = path_text(path);
    if sensitive { text } else { text.to_lowercase() }
}

pub struct Listener {
    socket: native::Listener,
    address: PathBuf,
    owner: Owner,
}
impl Listener {
    pub fn address(&self) -> &Path {
        &self.address
    }

    pub async fn accept(&mut self) -> io::Result<(Caller, Stream)> {
        loop {
            match self.incoming().await?.authenticate().await {
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => continue,
                result => return result,
            }
        }
    }

    /// Accept into a per-client task before authenticating; a silent pipe cannot delay
    /// accepting other clients. No stream is exposed until the OS peer was verified.
    pub async fn incoming(&mut self) -> io::Result<Pending> {
        Ok(Pending {
            stream: self.socket.accept().await?,
            owner: self.owner.clone(),
        })
    }
}

pub struct Pending {
    stream: native::Stream,
    owner: Owner,
}
impl Pending {
    pub async fn authenticate(self) -> io::Result<(Caller, Stream)> {
        let (principal, stream) =
            native::authenticate(self.stream, &self.owner.0.principal).await?;
        Ok((
            Caller {
                principal,
                owner: self.owner,
            },
            stream,
        ))
    }
}

pub trait Duplex: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Duplex for T {}
pub type Stream = Box<dyn Duplex>;

pub use artifactize_foundation::platform::text::{os_text, os_unicode};

pub fn arguments() -> impl Iterator<Item = std::ffi::OsString> {
    std::env::args_os().skip(1)
}

/// MCP file URLs are constructed on the host where the directory is native.
pub fn directory_url(path: &Path) -> Option<url::Url> {
    url::Url::from_directory_path(path).ok()
}

pub fn is_directory(path: &Path) -> bool {
    path.is_dir()
}

pub fn current_executable() -> io::Result<PathBuf> {
    std::env::current_exe()
}

pub fn is_absolute(path: &Path) -> bool {
    path.is_absolute()
}

pub(crate) fn absolute(path: &Path) -> io::Result<PathBuf> {
    std::path::absolute(path)
}

/// State for SSH's authenticated identity. Login environment overrides used by local
/// profiles are intentionally not part of this computation.
pub fn account_profile() -> Result<PathBuf, String> {
    native::account_profile().map_err(|error| error.to_string())
}

pub fn default_state() -> Result<PathBuf, String> {
    state_beside(&default_profile().ok_or("Could not locate the user state directory.")?)
}

/// The local profile selected by the user's environment.
pub fn default_profile() -> Option<PathBuf> {
    let path = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    path("ARTIFACTIZE_STATE_HOME")
        .or_else(|| path("XDG_STATE_HOME").map(|dir| dir.join("artifactize")))
        .or_else(|| native_profile(path))
}

pub fn state_beside(profile: &Path) -> Result<PathBuf, String> {
    let mut name = profile
        .file_name()
        .ok_or("State requires a named directory.")?
        .to_owned();
    name.push(".chat");
    let state =
        paths::resolve_target(&profile.with_file_name(name)).map_err(|error| error.to_string())?;
    exclusive_path(&state, profile).map_err(|error| error.to_string())?;
    Ok(state)
}

fn exclusive_path(state: &Path, profile: &Path) -> io::Result<()> {
    let state = paths::canonical_target(state)?;
    let profile = paths::canonical_target(profile)?;
    if paths::is_within(&state, &profile) || paths::is_within(&profile, &state) {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Chat state must resolve outside the profile directory.",
        ))
    } else {
        Ok(())
    }
}

#[cfg(unix)]
fn native_profile(path: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    path("HOME").map(|home| home.join(".local/state/artifactize"))
}
#[cfg(windows)]
fn native_profile(path: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    path("LOCALAPPDATA")
        .map(|dir| dir.join("artifactize"))
        .or_else(|| {
            path("HOME")
                .or_else(|| path("USERPROFILE"))
                .map(|dir| dir.join(".local/state/artifactize"))
        })
}

/// Reserved marker of an owned Chat state directory. Built-in workspace tools do not
/// enter these directories, including ones owned by a different daemon in a plain folder.
pub const STATE_MARKER: &str = ".artifactize-chat-store";

fn lock_owner(directory: &PinnedDir) -> io::Result<std::fs::File> {
    // Compatibility with older daemons. The independent claims allow deletion of this file.
    let file = directory.file("owner.lock".as_ref(), PinnedFile::OpenOrCreate)?;
    file.try_lock().map_err(|error| match error {
        std::fs::TryLockError::WouldBlock => io::Error::new(
            io::ErrorKind::AddrInUse,
            "A Chat daemon already owns this state directory.",
        ),
        std::fs::TryLockError::Error(error) => error,
    })?;
    Ok(file)
}

pub fn installed_daemon() -> Result<PathBuf, String> {
    let current = current_executable().map_err(|err| err.to_string())?;
    let folder = current
        .parent()
        .ok_or("Chat relay has no installation directory")?;
    program::resolve_with(&folder.join("artifactize-chat-daemon"), folder, |key| {
        std::env::var_os(key)
    })
    .map_err(|err| err.to_string())
}

pub fn daemon_executable() -> Result<PathBuf, String> {
    let current = current_executable().map_err(|error| error.to_string())?;
    const NAME: &str = "artifactize-chat-daemon";
    let cwd = files::current_directory().map_err(|error| error.to_string())?;
    let resolve =
        |candidate: &Path| program::resolve_with(candidate, &cwd, |key| std::env::var_os(key));
    current
        .ancestors()
        .skip(1)
        .take(2)
        .find_map(|directory| resolve(&directory.join(NAME)).ok())
        .or_else(|| resolve(Path::new(NAME)).ok())
        .ok_or_else(|| {
            "Cannot locate artifactize-chat-daemon. Install it with the Chat client on this host."
                .into()
        })
}

pub(crate) fn launch_daemon(
    executable: &Path,
    state: &Path,
    environment: Option<&crate::Environment>,
) -> io::Result<tokio::task::JoinHandle<()>> {
    spawn_daemon(executable, state, None, environment)
}

pub(crate) fn launch_account_daemon(
    executable: &Path,
    state: &Path,
    profile: &Path,
) -> io::Result<tokio::task::JoinHandle<()>> {
    spawn_daemon(executable, state, Some(profile), None)
}

fn spawn_daemon(
    executable: &Path,
    state: &Path,
    profile: Option<&Path>,
    environment: Option<&crate::Environment>,
) -> io::Result<tokio::task::JoinHandle<()>> {
    let args = [std::ffi::OsStr::new("__serve"), state.as_os_str()];
    let mut command = process::resolved_command(executable, args)?;
    if let Some(environment) = environment {
        command.env_clear().envs(environment);
    }
    if let Some(profile) = profile {
        command.env("ARTIFACTIZE_STATE_HOME", profile);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = process::spawn_run(command)?;
    Ok(tokio::spawn(async move {
        let _ = child.wait().await;
    }))
}

pub(crate) fn ssh(target: &crate::Host) -> Result<crate::Channel, String> {
    let cwd = files::current_directory().map_err(|error| error.to_string())?;
    let ssh = process::resolve_with(Path::new("ssh"), &cwd, |key| std::env::var_os(key))
        .map_err(|error| format!("Cannot locate OpenSSH: {error}"))?;
    // SSH's remote command is one fixed program invocation. Untrusted URL fields are never
    // interpolated into the remote shell, and option parsing stops before the destination.
    let mut args = ["-T", "-o", "ClearAllForwardings=yes"]
        .map(std::ffi::OsString::from)
        .to_vec();
    if let Some(port) = target.port {
        args.extend(["-p".into(), port.to_string().into()]);
    }
    args.extend([
        "--".into(),
        (&target.destination).into(),
        "artifactize-chat-daemon".into(),
        "__relay".into(),
    ]);
    let mut daemon = ssh.command(args).map_err(|err| err.to_string())?;
    let inventory = artifactize_provider::secret::Inventory::read_keys(None);
    daemon
        .env_clear()
        .envs(std::env::vars_os().filter(|(_, value)| !inventory.contains(&os_text(value))));
    daemon
        .hide_console_window()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    let mut child = daemon
        .spawn()
        .map_err(|error| format!("Cannot start OpenSSH: {error}"))?;
    let stdin = child.stdin.take().expect("SSH stdin is piped");
    let stdout = child.stdout.take().expect("SSH stdout is piped");
    Ok(crate::Channel::new(
        Box::new(tokio::io::join(stdout, stdin)),
        Some(child),
    ))
}
