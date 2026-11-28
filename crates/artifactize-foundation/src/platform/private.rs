//! Owner-only files and directories, with native file identity.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::{
    PRIVATE_DIRECTORY, PRIVATE_FILE, PrivateTempDir, create_private_dir, create_private_dir_all,
    create_private_file, file_identity, is_owner_only, is_private_dir, is_private_file,
    private_named_dir, private_options, private_tempdir_in, remove_tree, restrict_file, sync_dir,
    user_identity,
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
