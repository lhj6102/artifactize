//! Durable process registrations published before a daemon-owned program can execute.
use crate::platform;
use artifactize_foundation::platform::{
    executable,
    process::{self, Child, ChildIdentity},
};
use std::{
    io,
    path::{Path, PathBuf},
    process::Stdio,
};

pub(crate) struct Registration {
    path: PathBuf,
    identity: ChildIdentity,
}
impl Registration {
    pub(crate) fn new(state: &Path, identity: ChildIdentity) -> io::Result<Self> {
        let directory = state.join("children");
        platform::create_private_dir_all(&directory)?;
        let path = directory.join(format!("{}-{}.json", identity.pid, identity.start_time));
        super::plugins::save_file(&path, &identity)?;
        Ok(Self { path, identity })
    }
}
impl Drop for Registration {
    fn drop(&mut self) {
        // Dropping a direct turn on cancellation must stop the whole group first.
        if process::kill_saved_group(self.identity).is_ok() {
            let _ = platform::paths::remove_regular(&self.path);
        }
    }
}

pub(crate) fn recover(state: &Path) -> io::Result<()> {
    let directory = state.join("children");
    let handle = match platform::open_directory(&directory) {
        Ok(handle) => handle,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in platform::read_dir(&handle)? {
        let path = directory.join(entry?.file_name());
        if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
            continue;
        }
        let Some(identity) = super::plugins::read_file::<ChildIdentity>(&path)? else {
            continue;
        };
        process::kill_saved_group(identity)?;
        platform::paths::remove_regular(&path)?;
    }
    Ok(())
}

/// Keep the death record, and any verified-image lease, for the life of the native child.
pub(crate) struct ChildLease {
    pub child: Child,
    _image: Option<executable::Lease>,
    _registration: Registration,
}

pub(crate) async fn spawn_verified(
    state: &Path,
    launch: executable::Launch<'_>,
) -> io::Result<ChildLease> {
    let ((child, registration), image) = launch.spawn_with(|command| admit(state, command)).await?;
    Ok(ChildLease {
        child,
        _image: Some(image),
        _registration: registration,
    })
}

/// Owner-configured MCP servers run from their installed location so they can open adjacent
/// resources and launch themselves again. They still use the same gated crash registration.
pub(crate) async fn spawn_plugin(
    state: &Path,
    path: &Path,
    workspace: &Path,
    args: &[String],
    environment: &std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>,
) -> io::Result<ChildLease> {
    let mut command = tokio::process::Command::new(path);
    command
        .args(args)
        .current_dir(workspace)
        .env_clear()
        .envs(environment)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let (child, registration) = admit(state, command).await?;
    Ok(ChildLease {
        child,
        _image: None,
        _registration: registration,
    })
}

async fn admit(
    state: &Path,
    command: tokio::process::Command,
) -> io::Result<(Child, Registration)> {
    let (gate, spawning) = process::spawn_gated(command)?;
    let gate = gate.identify().await?;
    let registration = Registration::new(state, process::child_identity(gate.pid())?)?;
    gate.admit()?;
    let child = spawning.await.map_err(io::Error::other)??;
    Ok((child, registration))
}
