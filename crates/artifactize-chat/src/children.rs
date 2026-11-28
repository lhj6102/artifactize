//! Durable process registrations published before a daemon-owned program can execute.
use artifactize_chat_client::platform::Owner;
use artifactize_foundation::platform::private::PinnedDir;
use artifactize_foundation::platform::{
    executable,
    process::{self, Child, ChildIdentity},
};
use std::{ffi::OsString, io, path::Path, process::Stdio};

pub(crate) struct Registration {
    directory: PinnedDir,
    name: OsString,
    _owner: Owner,
}
impl Registration {
    pub(crate) fn new(owner: &Owner, identity: ChildIdentity) -> io::Result<Self> {
        let directory = owner.directory().create_child("children".as_ref())?;
        let name = OsString::from(format!("{}-{}.json", identity.pid, identity.start_time));
        super::plugins::save_file(&directory, &name, &identity)?;
        Ok(Self {
            directory,
            name,
            _owner: owner.clone(),
        })
    }
}
impl Drop for Registration {
    fn drop(&mut self) {
        // Live ownership kills the group before reaping. A second numeric signal here
        // would race reuse after that ownership ended; recovery is only for crashes.
        let _ = self.directory.remove(&self.name);
    }
}

pub(crate) fn recover(owner: &Owner) -> io::Result<()> {
    let directory = match owner.directory().child("children".as_ref()) {
        Ok(handle) => handle,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for name in directory.entries()? {
        if Path::new(&name)
            .extension()
            .and_then(|extension| extension.to_str())
            != Some("json")
        {
            continue;
        }
        let Some(identity) = super::plugins::read_file::<ChildIdentity>(&directory, &name)? else {
            continue;
        };
        process::kill_saved_group(identity)?;
        directory.remove(&name)?;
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
    owner: &Owner,
    launch: executable::Launch<'_>,
) -> io::Result<ChildLease> {
    let ((child, registration), image) = launch.spawn_with(|command| admit(owner, command)).await?;
    Ok(ChildLease {
        child,
        _image: Some(image),
        _registration: registration,
    })
}

/// Owner-configured MCP servers run from their installed location so they can open adjacent
/// resources and launch themselves again. They still use the same gated crash registration.
pub(crate) async fn spawn_plugin(
    owner: &Owner,
    path: &Path,
    workspace: &Path,
    args: &[String],
    environment: &std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>,
) -> io::Result<ChildLease> {
    let program = process::resolve_with(path, workspace, |name| {
        environment.get(std::ffi::OsStr::new(name)).cloned()
    })?;
    let mut command = program.command(args)?;
    command
        .current_dir(workspace)
        .env_clear()
        .envs(environment)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let (child, registration) = admit(owner, command).await?;
    Ok(ChildLease {
        child,
        _image: None,
        _registration: registration,
    })
}

async fn admit(
    owner: &Owner,
    command: process::ResolvedCommand,
) -> io::Result<(Child, Registration)> {
    let (gate, spawning) = process::spawn_gated(command)?;
    let gate = gate.identify().await?;
    let registration = Registration::new(owner, process::child_identity(gate.pid())?)?;
    gate.admit()?;
    let child = spawning.await.map_err(io::Error::other)??;
    Ok((child, registration))
}
