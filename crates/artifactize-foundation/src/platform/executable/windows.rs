use super::super::private::file_identity;
use super::{Launch, Lease, Prepared};
use std::{
    fs::{File, OpenOptions},
    io,
    os::windows::fs::OpenOptionsExt,
    path::Path,
    process::Stdio,
};
use tokio::process::Command;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

/// Open a canonical executable path for direct byte hashing without following reparse points and
/// with `FILE_SHARE_READ` only, blocking writes, renames, and deletes until the handle closes.
pub fn open_verified_executable(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).share_mode(FILE_SHARE_READ);
    let file = super::super::files::open_no_follow(&mut options, path)?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ))
    }
}

/// Open a verified working directory directory without following reparse points and without
/// `FILE_SHARE_DELETE`, preventing rename or deletion of the directory until the handle closes
///.
pub fn open_verified_directory(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    let file = super::super::files::open_no_follow(&mut options, path)?;
    if file.metadata()?.is_dir() {
        Ok(file)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a directory",
        ))
    }
}

/// Whether `path` currently resolves (without following reparse points) to the exact same
/// regular file identity as `file`.
pub fn same_file(file: &File, path: &Path) -> io::Result<bool> {
    let current = open_verified_executable(path)?;
    Ok(file_identity(file)? == file_identity(&current)?)
}

/// Whether `path` currently resolves (without following reparse points) to the exact same
/// directory identity as `dir`.
pub fn same_directory(dir: &File, path: &Path) -> io::Result<bool> {
    let current = open_verified_directory(path)?;
    Ok(file_identity(dir)? == file_identity(&current)?)
}

/// Spawn a previously hashed executable directly without re-resolving `PATH` or `cwd`, holding
/// the read-only-shared `verified_file` handle and non-delete-shared `verified_cwd` handle until
/// process creation completes so neither executable nor working directory directory can be replaced
/// meanwhile.
pub(super) fn prepare(launch: Launch<'_>) -> io::Result<Prepared> {
    let Launch {
        path,
        file: mut verified_file,
        sha256: expected_sha256,
        cwd,
        directory: verified_cwd,
        args,
        environment,
    } = launch;
    // Keep each ancestor (and the supplied file and cwd) open without delete sharing.
    // Pinning only a leaf would leave its name reachable through a replaceable parent.
    let mut executable_guards = pin_ancestors(path)?;
    let mut until_spawn = pin_ancestors(cwd)?;
    let pinned_file = open_verified_executable(path)?;
    let pinned_cwd = open_verified_directory(cwd)?;
    if file_identity(&pinned_file)? != file_identity(&verified_file)?
        || file_identity(&pinned_cwd)? != file_identity(&verified_cwd)?
        || super::hash(&mut verified_file)? != expected_sha256
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "verified executable or working directory changed before spawn",
        ));
    }
    executable_guards.extend([pinned_file, verified_file]);
    until_spawn.extend([pinned_cwd, verified_cwd]);
    // A batch file is opened by the shell after process creation. Keep its path pinned until
    // the shell exits. A native executable image is already mapped by CreateProcess.
    let script = path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
    });
    let lease = if script {
        Lease {
            _files: executable_guards,
            ..Lease::default()
        }
    } else {
        until_spawn.extend(executable_guards);
        Lease::default()
    };
    let mut command = Command::new(path);
    command
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(environment.iter())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    Ok(Prepared {
        command,
        lease,
        until_spawn,
    })
}

fn pin_ancestors(path: &Path) -> io::Result<Vec<File>> {
    path.ancestors()
        .skip(1)
        .map(open_verified_directory)
        .collect()
}
