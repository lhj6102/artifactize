//! Normalize a location, including a suffix not yet present on disk.

use std::{
    io,
    path::{Component, Path, PathBuf},
};

pub fn canonical_target(path: &Path) -> io::Result<PathBuf> {
    let mut resolved = PathBuf::new();
    for component in std::path::absolute(path)?.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            // A Windows prefix alone, such as `\\?\C:`, names the volume device, not a folder.
            Component::Prefix(_) | Component::RootDir => resolved.push(component),
            Component::Normal(_) => {
                resolved.push(component);
                match resolved.symlink_metadata() {
                    Ok(_) => resolved = super::files::canonicalize(&resolved)?,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
        }
    }
    Ok(resolved)
}

/// Compare opened identities, not aliases or spellings. Unavailable paths compare lexically.
pub fn paths_equal(left: &Path, right: &Path) -> bool {
    let identity = |path: &Path| {
        super::files::open_directory(path)
            .or_else(|_| super::files::open_regular(path))
            .and_then(|file| super::private::file_identity(&file))
    };
    match (identity(left), identity(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

/// Include the root itself; match native equivalence of each ancestor.
pub fn is_within(path: &Path, root: &Path) -> bool {
    path.ancestors().any(|ancestor| paths_equal(ancestor, root))
}
