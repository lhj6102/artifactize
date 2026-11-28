//! Normalize a location, including a suffix not yet present on disk.

use std::{
    io,
    path::{Component, Path, PathBuf},
};

pub fn canonical_target(path: &Path) -> io::Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let (base, tail) = anchor(path)?;
    let mut resolved = base;
    for component in tail.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            // A Windows prefix alone names a volume device, not a directory.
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

// Keep the input as a separate component iterator. Windows absolute()/verbatim join
// can otherwise eliminate a `..` before the preceding link has been resolved.
#[cfg(unix)]
fn anchor(path: &Path) -> io::Result<(PathBuf, &Path)> {
    if path.is_absolute() {
        return Ok((PathBuf::new(), path));
    }
    Ok((super::files::canonicalize(&std::env::current_dir()?)?, path))
}

#[cfg(windows)]
fn anchor(path: &Path) -> io::Result<(PathBuf, &Path)> {
    if path.is_absolute() {
        return Ok((PathBuf::new(), path));
    }
    let mut components = path.components();
    let (base, tail) = match components.next() {
        Some(Component::Prefix(prefix)) => {
            // Ask Windows only for the drive's working directory, never to normalize the tail.
            let mut drive = prefix.as_os_str().to_owned();
            drive.push(".");
            (std::path::absolute(drive)?, components.as_path())
        }
        Some(Component::RootDir) => {
            let cwd = std::env::current_dir()?;
            let root = cwd.ancestors().last().ok_or(io::ErrorKind::InvalidInput)?;
            (root.to_owned(), components.as_path())
        }
        _ => (std::env::current_dir()?, path),
    };
    Ok((super::files::canonicalize(&base)?, tail))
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
