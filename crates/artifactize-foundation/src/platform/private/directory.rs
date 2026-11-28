use std::{
    io,
    path::{Path, PathBuf},
};

use super::{create_private_dir, remove_tree};

/// A new temporary directory owner-only from creation, even when
/// `parent` grants access to other users.
pub fn private_tempdir_in(prefix: &str, parent: &Path) -> io::Result<PrivateTempDir> {
    // 128 bits of OS entropy make guessing names impractical; a bounded retry also handles
    // an existing name without ever opening or changing that existing directory.
    const RANDOM_BYTES: usize = 16;
    const CREATE_ATTEMPTS: usize = 128;
    if prefix.contains(['/', '\\', '\0']) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // Match TempDir's absolute paths so a later working-directory change cannot redirect
    // cleanup to a different relative parent.
    let parent = super::super::paths::canonical_target(parent)?;
    for _ in 0..CREATE_ATTEMPTS {
        let mut random = [0_u8; RANDOM_BYTES];
        getrandom::fill(&mut random).map_err(io::Error::other)?;
        let name = format!("{prefix}{:032x}", u128::from_ne_bytes(random));
        if !super::is_basename(&name) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let path = parent.join(name);
        match create_private_dir(&path) {
            Ok(()) => return Ok(PrivateTempDir(Some(path))),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not create a unique private temporary directory",
    ))
}

/// A protected scratch directory whose basename is already reserved by its lease.
pub fn private_named_dir(parent: &Path, name: &str) -> io::Result<PrivateTempDir> {
    if !super::is_basename(name) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let path = super::super::paths::canonical_target(parent)?.join(name);
    create_private_dir(&path)?;
    Ok(PrivateTempDir(Some(path)))
}

/// Own the directory until dropped, or transfer cleanup responsibility with `keep`.
pub struct PrivateTempDir(Option<PathBuf>);

impl PrivateTempDir {
    pub fn path(&self) -> &Path {
        self.0
            .as_deref()
            .expect("temporary directory is still owned")
    }

    pub fn close(self) -> io::Result<()> {
        remove_tree(&self.keep())
    }

    pub fn keep(mut self) -> PathBuf {
        self.0.take().expect("temporary directory is still owned")
    }
}

impl Drop for PrivateTempDir {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = remove_tree(path);
        }
    }
}
