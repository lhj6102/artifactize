//! Chat's local endpoint and literal process launches.
use artifactize_foundation::platform::{files, paths, private, process, program};
use sha2::{Digest, Sha256};
use std::{
    io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
};
use tokio::io::{AsyncRead, AsyncWrite};

pub mod path_serde;
pub mod terminal;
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

/// The lease is stored with the canonical state, independently of any IPC runtime directory.
#[derive(Clone)]
pub struct Owner(Arc<OwnedState>);
struct OwnedState {
    path: PathBuf,
    principal: String,
    _lease: std::fs::File,
}

impl Owner {
    pub fn take(state: &Path) -> io::Result<Self> {
        let path = paths::canonical_target(state)?;
        if let Some(profile) = default_profile() {
            exclusive_path(&path, &paths::canonical_target(&profile)?)?;
        }
        private::create_private_dir_all(&path)?;
        if !private::is_private_dir(&path)? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Chat state must be owner-only",
            ));
        }
        let principal = native::user()?;
        let lease = lock_owner(&path.join("owner.lock"))?;
        Ok(Self(Arc::new(OwnedState {
            path,
            principal,
            _lease: lease,
        })))
    }

    pub fn state(&self) -> &Path {
        &self.0.path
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
        let path = canonical_key(state);
        let mut hash = Sha256::new();
        hash.update(user.as_bytes());
        hash.update([0]);
        hash.update(path.as_bytes());
        let identity = hash
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        native::address(&identity, user).map(Self)
    }

    pub async fn connect(&self) -> io::Result<Stream> {
        native::connect(&self.0)
            .await
            .map(|stream| Box::new(stream) as Stream)
    }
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
            let stream = self.socket.accept().await?;
            match native::peer(&stream, &self.owner.0.principal) {
                Ok(principal) => {
                    return Ok((
                        Caller {
                            principal,
                            owner: self.owner.clone(),
                        },
                        Box::new(stream),
                    ));
                }
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => continue,
                Err(error) => return Err(error),
            }
        }
    }
}

pub trait Duplex: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Duplex for T {}
pub type Stream = Box<dyn Duplex>;

pub fn os_text(value: &std::ffi::OsStr) -> std::borrow::Cow<'_, str> {
    value.to_string_lossy()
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

pub fn default_state() -> Result<PathBuf, String> {
    state_beside(&default_profile().ok_or("Could not locate the user state directory.")?)
}

fn default_profile() -> Option<PathBuf> {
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
    let rooted = paths::canonical_target(profile).map_err(|error| error.to_string())?;
    let state = paths::canonical_target(&profile.with_file_name(name))
        .map_err(|error| error.to_string())?;
    exclusive_path(&state, &rooted).map_err(|error| error.to_string())?;
    Ok(state)
}

fn exclusive_path(state: &Path, profile: &Path) -> io::Result<()> {
    if paths::is_within(state, profile) || paths::is_within(profile, state) {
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

fn lock_owner(path: &Path) -> io::Result<std::fs::File> {
    let file = files::open_no_follow(
        private::private_options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false),
        path,
    )?;
    if !private::is_private_file(&file)? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    file.try_lock().map_err(|error| match error {
        std::fs::TryLockError::WouldBlock => io::Error::new(
            io::ErrorKind::AddrInUse,
            "A Chat daemon already owns this state directory.",
        ),
        std::fs::TryLockError::Error(error) => error,
    })?;
    Ok(file)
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

pub fn launch_daemon(executable: &Path, state: &Path) -> io::Result<()> {
    let args = [std::ffi::OsStr::new("__serve"), state.as_os_str()];
    let mut command = process::resolved_command(executable, args)?;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = process::spawn_detached(command)?;
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    Ok(())
}

pub(crate) fn ssh(target: &crate::Host) -> Result<crate::Channel, String> {
    let cwd = files::current_directory().map_err(|error| error.to_string())?;
    let ssh = program::resolve_with(Path::new("ssh"), &cwd, |key| std::env::var_os(key))
        .map_err(|error| format!("Cannot locate OpenSSH: {error}"))?;
    let mut daemon = std::process::Command::new(ssh);
    // SSH's remote command is one fixed program invocation. Untrusted URL fields are never
    // interpolated into the remote shell, and option parsing stops before the destination.
    daemon.args(["-T", "-o", "ClearAllForwardings=yes"]);
    if let Some(port) = target.port {
        daemon.arg("-p").arg(port.to_string());
    }
    daemon
        .arg("--")
        .arg(&target.destination)
        .args(["artifactize-chat-daemon", "__relay"]);
    let inventory = artifactize_provider::secret::Inventory::read(None, None);
    daemon.env_clear().envs(
        std::env::vars_os().filter(|(_, value)| !inventory.contains(&value.to_string_lossy())),
    );
    process::hide_console_window(&mut daemon);
    let mut child = tokio::process::Command::from(daemon)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("Cannot start OpenSSH: {error}"))?;
    let stdin = child.stdin.take().expect("SSH stdin is piped");
    let stdout = child.stdout.take().expect("SSH stdout is piped");
    Ok(crate::Channel::new(
        Box::new(tokio::io::join(stdout, stdin)),
        Some(child),
    ))
}
