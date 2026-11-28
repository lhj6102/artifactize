use std::{
    fs::{self, File, OpenOptions, Permissions},
    io,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
};

#[cfg(not(target_os = "macos"))]
use std::{fs::DirBuilder, os::unix::fs::DirBuilderExt};

#[cfg(target_os = "macos")]
use super::macos;

#[cfg(not(target_os = "macos"))]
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

/// Create each missing component with all owner permissions and no inherited grants.
/// Existing parents are untouched.
pub fn create_private_dir_all(path: &Path) -> io::Result<()> {
    match create_private_dir(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists && path.is_dir() => {
            return Ok(());
        }
        result => return result,
    }
    let parent = path.parent().filter(|path| !path.as_os_str().is_empty());
    create_private_dir_all(parent.ok_or(io::ErrorKind::NotFound)?)?;
    match create_private_dir(path) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists && path.is_dir() => Ok(()),
        result => result,
    }
}

/// Create one directory as exactly 0700, whatever the umask.
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        macos::create_dir(path, PRIVATE_DIR_MODE as libc::mode_t)?;
        let directory = macos::open_directory_for_acl(path)?;
        if directory.metadata()?.uid() != rustix::process::geteuid().as_raw() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        directory.set_permissions(Permissions::from_mode(PRIVATE_DIR_MODE))?;
        macos::require_no_grants(&directory)
    }
    #[cfg(not(target_os = "macos"))]
    {
        DirBuilder::new().mode(PRIVATE_DIR_MODE).create(path)?;
        fs::set_permissions(path, Permissions::from_mode(PRIVATE_DIR_MODE))
    }
}

/// A new 0700 temporary directory below `parent`.
#[cfg(not(target_os = "macos"))]
pub fn private_tempdir_in(prefix: &str, parent: &Path) -> io::Result<PrivateTempDir> {
    super::checked_prefix(prefix)?;
    let parent = super::super::paths::canonical_target(parent)?;
    let directory = tempfile::Builder::new()
        .prefix(prefix)
        .permissions(Permissions::from_mode(PRIVATE_DIR_MODE))
        .tempdir_in(parent)?;
    fs::set_permissions(directory.path(), Permissions::from_mode(PRIVATE_DIR_MODE))?;
    Ok(directory)
}

/// A private scratch directory that shares its exact basename with an existing lease.
#[cfg(not(target_os = "macos"))]
pub fn private_named_dir(parent: &Path, name: &str) -> io::Result<PrivateTempDir> {
    super::checked_basename(name)?;
    let parent = super::super::paths::canonical_target(parent)?;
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
    let (path, _) = super::super::files::terminal_component(path);
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || !owner_only_mode(&metadata, rustix::process::geteuid().as_raw()) {
        return Ok(false);
    }
    #[cfg(target_os = "macos")]
    return is_owner_only(&macos::open_directory_for_acl(path)?);
    #[cfg(not(target_os = "macos"))]
    Ok(true)
}

/// Whether an open file is a regular, single-link 0600 file.
pub fn is_private_file(file: &File) -> io::Result<bool> {
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.mode() & PERMISSION_BITS != PRIVATE_FILE_MODE
        || metadata.nlink() != 1
    {
        return Ok(false);
    }
    owner_only(file, &metadata)
}

/// Options for a file already protected by its directory. New files can inherit an ACL
/// on macOS; use `create_private_file` for an explicit owner-only create in a shared path.
pub fn private_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.mode(PRIVATE_FILE_MODE);
    options
}

/// Create a new owner-only read/write file, including in a shared directory.
pub fn create_private_file(path: &Path) -> io::Result<File> {
    #[cfg(target_os = "macos")]
    let file = macos::create_file(path, PRIVATE_FILE_MODE as libc::mode_t)?;
    #[cfg(not(target_os = "macos"))]
    let file = private_options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)?;
    // Creation starts with at most owner access. Restore any owner bits masked by umask.
    restrict_file(&file)?;
    Ok(file)
}

/// Make an open file 0600 and remove access independently granted by ACLs.
pub fn restrict_file(file: &File) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    macos::clear_acl(file)?;
    file.set_permissions(Permissions::from_mode(PRIVATE_FILE_MODE))
}

const GROUP_OTHER_BITS: u32 = 0o077;

/// Persist a directory's entries, such as a file just renamed into it.
pub fn sync_dir(path: &Path) -> io::Result<()> {
    super::super::files::open_directory(path).and_then(|directory| directory.sync_all())
}

/// A file's identity on its volume: its device and inode.
pub fn file_identity(file: &File) -> io::Result<super::FileIdentity> {
    let metadata = file.metadata()?;
    Ok(super::FileIdentity {
        volume: metadata.dev(),
        index: metadata.ino().into(),
    })
}

/// Stable effective UID, not an environment-provided username.
pub fn user_identity() -> io::Result<String> {
    Ok(rustix::process::geteuid().as_raw().to_string())
}

fn owner_only_mode(metadata: &fs::Metadata, user: u32) -> bool {
    metadata.mode() & GROUP_OTHER_BITS == 0 && metadata.uid() == user
}

fn owner_only(_file: &File, metadata: &fs::Metadata) -> io::Result<bool> {
    if !owner_only_mode(metadata, rustix::process::geteuid().as_raw()) {
        return Ok(false);
    }
    #[cfg(target_os = "macos")]
    return macos::has_no_grants(_file);
    #[cfg(not(target_os = "macos"))]
    Ok(true)
}

/// Whether an open file or directory belongs to the current user and grants nothing to its
/// group or others.
pub fn is_owner_only(file: &File) -> io::Result<bool> {
    owner_only(file, &file.metadata()?)
}

/// No Windows-style pending sharing disposition survives group cleanup.
pub fn remove_tree(path: &Path) -> io::Result<()> {
    std::fs::remove_dir_all(path)
}
