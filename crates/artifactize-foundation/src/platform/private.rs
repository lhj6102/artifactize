//! Owner-only files and directories, with native file identity.

#[cfg(any(windows, target_os = "macos"))]
mod directory;
#[cfg(any(windows, target_os = "macos"))]
pub use directory::{PrivateTempDir, private_named_dir, private_tempdir_in};
#[cfg(target_os = "macos")]
pub(super) mod macos;
mod pinned;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
pub use pinned::{PinnedDir, PinnedFile, open_workspace_file};

#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::{
    PRIVATE_DIRECTORY, PRIVATE_FILE, create_private_dir, create_private_dir_all,
    create_private_file, file_identity, is_owner_only, is_private_dir, is_private_file,
    private_options, remove_tree, restrict_file, sync_dir, user_identity,
};

#[cfg(windows)]
pub use windows::Local as OwnerDescriptor;

#[cfg(windows)]
pub fn owner_descriptor() -> std::io::Result<OwnerDescriptor> {
    windows::owner_only(false)
}

/// A file's stable identity on its volume, independent of path spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct FileIdentity {
    volume: u64,
    index: u64,
}

/// Accept exactly one native component, without allowing hidden trailing separators.
fn is_basename(name: &str) -> bool {
    use std::{
        ffi::OsStr,
        path::{Component, Path},
    };

    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(part)) if part == OsStr::new(name))
        && components.next().is_none()
        && !name.contains('\0')
}
