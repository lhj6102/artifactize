//! Owned, empty probe directories outside caller-specified locations.

use std::{
    io,
    path::{Path, PathBuf},
};

use super::{
    files::{open_directory, path_text},
    paths::{canonical_target, is_within},
    private::{PrivateTempDir, private_tempdir_in},
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("temporary probe directory would be inside {}", path_text(.0))]
    Enclosed(PathBuf),
}

/// Allocate under `parent` only if neither an excluded root nor a caller-detected
/// enclosure contains it. The lease removes the directory whenever it is dropped.
pub fn directory(
    prefix: &str,
    parent: &Path,
    excluded: Option<&Path>,
    mut encloses: impl FnMut(&Path) -> io::Result<bool>,
) -> Result<PrivateTempDir, Error> {
    let parent = canonical_target(parent)?;
    open_directory(&parent)?;
    if let Some(root) = excluded {
        let root = canonical_target(root)?;
        if is_within(&parent, &root) {
            return Err(Error::Enclosed(root));
        }
    }
    for ancestor in parent.ancestors() {
        if encloses(ancestor)? {
            return Err(Error::Enclosed(ancestor.to_path_buf()));
        }
    }
    Ok(private_tempdir_in(prefix, &parent)?)
}

#[cfg(test)]
mod tests;
