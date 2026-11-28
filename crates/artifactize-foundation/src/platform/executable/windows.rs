use super::super::private::{create_private_file, file_identity, private_tempdir_in};
use super::{Launch, Lease, Prepared};
use std::{
    fs::{File, OpenOptions},
    io::{self, Seek, SeekFrom},
    os::windows::fs::OpenOptionsExt,
    path::Path,
    process::Stdio,
};
use tokio::process::Command;
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ};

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
        .share_mode(FILE_SHARE_READ)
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

mod batch;

/// A native `.exe` is already an exact absolute application name. The Rust Windows
/// launcher otherwise tries an appended `.exe` first, even for paths with an extension.
/// Invoke batch files explicitly; give other native images a pinned `.exe` staging name.
pub(super) fn prepare(launch: Launch<'_>) -> io::Result<Prepared> {
    let Launch {
        path,
        mut file,
        sha256,
        cwd,
        directory,
        args,
        environment,
    } = launch;
    let path = std::fs::canonicalize(path)?;
    let cwd = super::super::files::canonicalize(cwd)?;
    let mut executable_guards = pin_ancestors(&path)?;
    let mut until_spawn = pin_ancestors(&cwd)?;
    let mut pinned_file = open_verified_executable(&path)?;
    let pinned_cwd = open_verified_directory(&cwd)?;
    if file_identity(&pinned_file)? != file_identity(&file)?
        || file_identity(&pinned_cwd)? != file_identity(&directory)?
        || super::hash(&mut pinned_file)? != sha256
    {
        return Err(changed());
    }
    executable_guards.push(pinned_file);
    until_spawn.push(pinned_cwd);

    let has_extension = |suffix| {
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(suffix))
    };
    let (mut command, lease) = if has_extension("exe") {
        until_spawn.extend(executable_guards);
        let mut command = Command::new(&path);
        command.args(args);
        (command, Lease::default())
    } else if has_extension("cmd") || has_extension("bat") {
        // The interpreter opens the pinned script after process creation, potentially more
        // than once. Retain its file and ancestor handles through the child lifetime.
        let command = batch::command(&path, args)?;
        (
            command,
            Lease {
                _files: executable_guards,
                ..Lease::default()
            },
        )
    } else {
        let stage = private_tempdir_in("artifactize-verified-", &std::env::temp_dir())?;
        let target = std::fs::canonicalize(stage.path())?.join("exec.exe");
        let mut guards = pin_ancestors(&target)?;
        let mut staged = create_private_file(&target)?;
        file.seek(SeekFrom::Start(0))?;
        io::copy(&mut file, &mut staged)?;
        let identity = file_identity(&staged)?;
        drop(staged);
        let mut pinned = open_verified_executable(&target)?;
        if file_identity(&pinned)? != identity || super::hash(&mut pinned)? != sha256 {
            return Err(changed());
        }
        guards.push(pinned);
        until_spawn.extend(guards);
        let mut command = Command::new(&target);
        command.args(args);
        (
            command,
            Lease {
                _staged: Some(stage),
                ..Lease::default()
            },
        )
    };
    command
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

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "verified executable or working directory changed before spawn",
    )
}

fn pin_ancestors(path: &Path) -> io::Result<Vec<File>> {
    // Start at the root: pinning from the leaf would accept an ancestor substituted
    // between opening its child and opening the ancestor itself.
    let ancestors = path.ancestors().skip(1).collect::<Vec<_>>();
    ancestors
        .into_iter()
        .rev()
        .map(open_verified_directory)
        .collect()
}
