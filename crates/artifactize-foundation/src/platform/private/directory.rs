use std::{
    io,
    path::{Path, PathBuf},
};

pub(in crate::platform) struct ScratchParent {
    path: PathBuf,
    #[cfg(windows)]
    guards: std::sync::Arc<[std::fs::File]>,
}

impl ScratchParent {
    pub(in crate::platform) fn open(path: &Path) -> io::Result<Self> {
        let path = super::super::paths::canonical_target(path)?;
        #[cfg(unix)]
        super::unix::require_safe_parent(&path)?;
        #[cfg(windows)]
        let guards = super::windows::pin_scratch_parent(&path)?.into();
        Ok(Self {
            path,
            #[cfg(windows)]
            guards,
        })
    }

    pub(in crate::platform) fn path(&self) -> &Path {
        &self.path
    }

    fn create(&self, name: &str) -> io::Result<PrivateTempDir> {
        let path = self.path().join(name);
        #[cfg(unix)]
        super::create_private_dir(&path)?;
        #[cfg(windows)]
        let directory = {
            let directory = super::pinned::create_scratch(
                self.guards.last().expect("parent has a pinned root"),
                name.as_ref(),
            )?;
            // Until the child exists, a pre-existing writable handle could turn an empty
            // parent into a reparse point. Verify the pathname after relative creation;
            // the now nonempty ancestors cannot acquire new name-surrogate reparse points.
            let by_path = super::super::files::open_directory(&path)?;
            if super::file_identity(&directory)? != super::file_identity(&by_path)? {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            directory
        };
        Ok(PrivateTempDir {
            path: Some(path),
            #[cfg(windows)]
            guards: Box::new(ScratchGuards {
                child: Some(directory),
                parents: self.guards.clone(),
            }),
        })
    }
}

/// A new owner-only temporary directory with a path other users cannot replace.
pub fn private_tempdir_in(prefix: &str, parent: &Path) -> io::Result<PrivateTempDir> {
    ScratchParent::open(parent)?.create_temp(prefix)
}

impl ScratchParent {
    pub(in crate::platform) fn create_temp(&self, prefix: &str) -> io::Result<PrivateTempDir> {
        super::checked_prefix(prefix)?;
        // 128 bits of OS entropy make guessing names impractical; bounded retries handle
        // collisions without opening or changing pre-existing directories.
        const RANDOM_BYTES: usize = 16;
        const CREATE_ATTEMPTS: usize = 128;
        for _ in 0..CREATE_ATTEMPTS {
            let mut random = [0_u8; RANDOM_BYTES];
            getrandom::fill(&mut random).map_err(io::Error::other)?;
            let name = format!("{prefix}{:032x}", u128::from_ne_bytes(random));
            match self.create(&name) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                result => return result,
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not create a unique private temporary directory",
        ))
    }
}

/// A protected scratch directory whose basename is already reserved by its lease.
pub fn private_named_dir(parent: &Path, name: &str) -> io::Result<PrivateTempDir> {
    super::checked_basename(name)?;
    ScratchParent::open(parent)?.create(name)
}

/// Own the directory until dropped, or transfer cleanup responsibility with `keep`.
pub struct PrivateTempDir {
    path: Option<PathBuf>,
    #[cfg(windows)]
    guards: Box<ScratchGuards>,
}

// The lease is embedded in process/launcher enums; don't inline a variable-size chain of
// native guards in every variant.
#[cfg(windows)]
struct ScratchGuards {
    child: Option<std::fs::File>,
    parents: std::sync::Arc<[std::fs::File]>,
}

impl PrivateTempDir {
    /// The directory's absolute path, stable against other users while this lease is held.
    pub fn path(&self) -> &Path {
        self.path
            .as_deref()
            .expect("temporary directory is still owned")
    }

    pub fn close(mut self) -> io::Result<()> {
        self.cleanup()
    }

    /// Relinquish cleanup only when the returned owner-only directory can keep its
    /// pathname protection without this lease.
    pub fn keep(mut self) -> io::Result<PathBuf> {
        #[cfg(windows)]
        super::windows::require_persistent_parent(&self.guards.parents)?;
        Ok(self
            .path
            .take()
            .expect("temporary directory is still owned"))
    }

    fn cleanup(&mut self) -> io::Result<()> {
        let Some(path) = self.path.take() else {
            return Ok(());
        };
        #[cfg(unix)]
        return super::remove_tree(&path);
        #[cfg(windows)]
        {
            // Empty only the directory we still hold, never a replacement directory.
            // After releasing its name, only an empty-directory removal is allowed.
            super::windows::empty_scratch(&path)?;
            drop(self.guards.child.take());
            std::fs::remove_dir(&path)
        }
    }
}

impl Drop for PrivateTempDir {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}
