use crate::platform;
pub(crate) use platform::paths::canonical_target;
use std::{
    io,
    path::{Path, PathBuf},
};

pub(crate) fn prepare_directory(path: &Path, workspace: &Path) -> io::Result<PathBuf> {
    let outside = |path: &Path| {
        if platform::is_within(path, workspace) {
            return Err(io::Error::other(
                "Private Chat state cannot be inside the workspace.",
            ));
        }
        for ancestor in path.ancestors() {
            if platform::entry_exists(&ancestor.join(".git"))? {
                return Err(io::Error::other(
                    "Private Chat state cannot be inside a repository.",
                ));
            }
        }
        Ok(())
    };
    let path = canonical_target(path)?;
    outside(&path)?;
    platform::create_private_dir_all(&path)?;
    let path = platform::canonicalize(&path)?;
    outside(&path)?;
    if !platform::is_private_dir(&path)? {
        return Err(io::Error::other("Chat state directory must be owner-only."));
    }
    Ok(path)
}
