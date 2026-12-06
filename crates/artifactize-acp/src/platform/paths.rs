pub use artifactize_foundation::platform::paths::{
    PathInspection, canonical_target, resolve_target,
};
use std::{
    io,
    path::{Path, PathBuf},
};
/// Serialize a native search path for a program's argument or environment.
pub(crate) fn join_search_path(
    paths: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>>,
) -> Result<std::ffi::OsString, std::env::JoinPathsError> {
    std::env::join_paths(paths)
}

/// The lossless native spelling used only in this host's launcher fingerprint.
pub(crate) fn fingerprint_bytes(path: &Path) -> &[u8] {
    path.as_os_str().as_encoded_bytes()
}

pub fn target_exists(path: &Path) -> io::Result<bool> {
    path.try_exists()
}

/// Pi derives its default session directory from the native cwd spelling, including the
/// drive or UNC prefix if present. Match Pi's replacement on every host, even for literal
/// backslashes and colons in Unix names.
pub(crate) fn pi_session_directory_name(cwd: &Path) -> Option<String> {
    let cwd = super::os_unicode(cwd.as_os_str())?;
    let slug = cwd
        .strip_prefix(['/', '\\'])
        .unwrap_or(cwd)
        .replace(['/', '\\', ':'], "-");
    Some(format!("--{slug}--"))
}

/// Publish a file snapshot while a reader may still hold the old file open.
/// On Windows std's rename supports that case, unlike tempfile's MoveFileEx persistence.
pub fn replace_open_file(file: tempfile::NamedTempFile, destination: &Path) -> io::Result<()> {
    let temporary = file.into_temp_path().keep().map_err(|error| error.error)?;
    if let Err(error) = std::fs::rename(&temporary, destination) {
        let _ = std::fs::remove_file(temporary);
        return Err(error);
    }
    Ok(())
}

pub fn try_lock(file: &std::fs::File) -> Result<(), std::fs::TryLockError> {
    file.try_lock()
}

pub fn remove_regular(path: &Path) -> io::Result<()> {
    match super::open_regular(path) {
        Ok(_) => std::fs::remove_file(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

pub fn relative_beneath(path: &Path, root: &Path) -> Option<PathBuf> {
    let path = resolve_target(path).unwrap_or_else(|_| path.to_owned());
    let root = canonical_target(root).unwrap_or_else(|_| root.to_owned());
    let ancestor = path
        .ancestors()
        .find(|candidate| super::paths_equal(candidate, &root))?;
    path.strip_prefix(ancestor).ok().map(Path::to_owned)
}
