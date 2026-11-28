use std::{
    fs::{self, DirBuilder, File, OpenOptions, Permissions},
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
};

pub use tempfile::TempDir as PrivateTempDir;

/// Owner-only directory mode (rwx------): only their owner may list or enter them.
const PRIVATE_DIR_MODE: u32 = 0o700;

/// Owner-only file mode (rw-------): only their owner may read or write them.
const PRIVATE_FILE_MODE: u32 = 0o600;

/// How a private directory and file are described in messages.
pub const PRIVATE_DIRECTORY: &str = "owner-only (mode 0700)";
pub const PRIVATE_FILE: &str = "readable by their owner only (mode 0600)";

/// The permission bits of a mode, without the file type and set-id bits, so a file can be
/// compared with [`PRIVATE_FILE_MODE`] exactly.
const PERMISSION_BITS: u32 = 0o777;

/// Create a directory and its missing parents as 0700; existing ones keep their mode.
pub fn create_private_dir_all(path: &Path) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(PRIVATE_DIR_MODE)
        .create(path)
}

/// Create one directory as exactly 0700, whatever the umask.
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().mode(PRIVATE_DIR_MODE).create(path)?;
    fs::set_permissions(path, Permissions::from_mode(PRIVATE_DIR_MODE))
}

/// A new 0700 temporary directory below `parent`.
pub fn private_tempdir_in(prefix: &str, parent: &Path) -> io::Result<PrivateTempDir> {
    let directory = tempfile::Builder::new()
        .prefix(prefix)
        .permissions(Permissions::from_mode(PRIVATE_DIR_MODE))
        .tempdir_in(parent)?;
    fs::set_permissions(directory.path(), Permissions::from_mode(PRIVATE_DIR_MODE))?;
    Ok(directory)
}

/// A private scratch directory that shares its exact basename with an existing lease.
pub fn private_named_dir(parent: &Path, name: &str) -> io::Result<PrivateTempDir> {
    let directory = tempfile::Builder::new()
        .prefix(name)
        .rand_bytes(0)
        .permissions(Permissions::from_mode(PRIVATE_DIR_MODE))
        .tempdir_in(parent)?;
    fs::set_permissions(directory.path(), Permissions::from_mode(PRIVATE_DIR_MODE))?;
    Ok(directory)
}

/// Whether a directory grants nothing to its group or others.
pub fn is_private_dir(path: &Path) -> io::Result<bool> {
    let metadata = fs::symlink_metadata(path)?;
    Ok(metadata.is_dir()
        && metadata.uid() == current_user()
        && metadata.mode() & GROUP_OTHER_BITS == 0)
}

/// Whether an open file is a regular, single-link 0600 file.
pub fn is_private_file(file: &File) -> io::Result<bool> {
    let metadata = file.metadata()?;
    Ok(metadata.is_file()
        && metadata.mode() & PERMISSION_BITS == PRIVATE_FILE_MODE
        && metadata.uid() == current_user()
        && metadata.nlink() == 1)
}

/// Options that create files as 0600.
pub fn private_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.mode(PRIVATE_FILE_MODE);
    options
}

/// Create a new owner-only read/write file, including in a shared directory.
pub fn create_private_file(path: &Path) -> io::Result<File> {
    private_options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)
}

/// Make an open file 0600.
pub fn restrict_file(file: &File) -> io::Result<()> {
    file.set_permissions(Permissions::from_mode(PRIVATE_FILE_MODE))
}

const GROUP_OTHER_BITS: u32 = 0o077;

/// Persist a directory's entries, such as a file just renamed into it.
pub fn sync_dir(path: &Path) -> io::Result<()> {
    File::open(path).and_then(|directory| directory.sync_all())
}

/// A file's identity on its volume: its device and inode.
pub fn file_identity(file: &File) -> io::Result<super::FileIdentity> {
    let metadata = file.metadata()?;
    Ok(super::FileIdentity {
        volume: metadata.dev(),
        index: metadata.ino(),
    })
}

/// The effective user, the owner that private paths must have.
fn current_user() -> u32 {
    // SAFETY: geteuid has no preconditions and does not mutate process identity.
    unsafe { libc::geteuid() }
}

/// Whether an open file or directory belongs to the current user and grants nothing to its
/// group or others.
pub fn is_owner_only(file: &File) -> io::Result<bool> {
    let metadata = file.metadata()?;
    Ok(metadata.mode() & GROUP_OTHER_BITS == 0 && metadata.uid() == current_user())
}

/// No Windows-style pending sharing disposition survives group cleanup.
pub fn remove_tree(path: &Path) -> io::Result<()> {
    std::fs::remove_dir_all(path)
}
