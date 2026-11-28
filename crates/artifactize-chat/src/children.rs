//! Durable process registrations published before a daemon-owned program can execute.
use crate::platform;
use artifactize_foundation::platform::{
    executable,
    process::{self, Child, ChildIdentity},
};
use std::{
    io,
    path::{Path, PathBuf},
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

/// Keep the exact image lease and death record for the life of the native child.
pub(crate) struct ChildLease {
    pub child: Child,
    _image: executable::Lease,
    _registration: Registration,
}

pub(crate) async fn spawn(state: &Path, launch: executable::Launch<'_>) -> io::Result<ChildLease> {
    let (owned, image) = launch
        .spawn_with(|command| async move {
            let (gate, spawning) = process::spawn_gated(command)?;
            let registration =
                Registration::new(state, process::child_identity(gate.pid().await?)?)?;
            gate.admit()?;
            drop(gate);
            let child = spawning.await.map_err(io::Error::other)??;
            Ok((child, registration))
        })
        .await?;
    Ok(ChildLease {
        child: owned.0,
        _image: image,
        _registration: owned.1,
    })
}
