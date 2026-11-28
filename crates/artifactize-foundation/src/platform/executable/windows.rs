use super::super::private::{create_private_file, file_identity, private_tempdir_in};
use super::{DigestBytes, Launch, Lease, Prepared, file_digest};
use std::{
    ffi::OsStr,
    fs::{File, OpenOptions},
    io::{self, Seek, SeekFrom},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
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

pub(in crate::platform) mod batch;

pub(in crate::platform) fn extension_is(path: &Path, suffix: &str) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(suffix))
}

fn is_batch(path: &Path) -> bool {
    extension_is(path, "cmd") || extension_is(path, "bat")
}

/// An image opened without sharing writes or deletes, under pinned ancestors.
pub struct Program {
    path: PathBuf,
    canonical: PathBuf,
    image: File,
    ancestors: Vec<File>,
}

impl Program {
    pub(in crate::platform) fn open(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "launch requires a resolved absolute program",
            ));
        }
        // Bind the caller's spelling first; canonicalization must not change which
        // file is selected if an alias or ancestor is replaced before it is pinned.
        let selected = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(path)?;
        let canonical = std::fs::canonicalize(path)?;
        let ancestors = pin_ancestors(&canonical)?;
        let image = open_verified_executable(&canonical)?;
        if file_identity(&selected)? != file_identity(&image)? {
            return Err(changed());
        }
        Ok(Self {
            path: path.to_owned(),
            canonical,
            image,
            ancestors,
        })
    }

    /// The selected spelling, before reparse point expansion.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The pinned name of the selected image.
    pub fn canonical_path(&self) -> &Path {
        &self.canonical
    }

    /// Execute an exact `.exe` name, dispatch a pinned script, or stage an extensionless
    /// native image so Rust's appended `.exe` search never selects a different file.
    pub fn command(
        self,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    ) -> io::Result<super::super::process::ResolvedCommand> {
        use super::super::process::ResolvedCommand;
        let Self {
            canonical,
            image,
            mut ancestors,
            ..
        } = self;
        if extension_is(&canonical, "exe") {
            ancestors.push(image);
            let mut command = Command::new(canonical);
            command.args(args);
            return Ok(ResolvedCommand::native(
                command,
                Lease::default(),
                false,
                ancestors,
            ));
        }
        let args = args
            .into_iter()
            .map(|arg| arg.as_ref().to_owned())
            .collect::<Vec<_>>();
        if is_batch(&canonical) {
            ancestors.push(image);
            let (command, interpreter_guards) = batch::command(&canonical, &args)?;
            return Ok(ResolvedCommand::native(
                command,
                Lease::pinned(ancestors),
                true,
                interpreter_guards,
            ));
        }
        let (command, stage, staged_guards) = stage_native(image, &args, None)?;
        Ok(ResolvedCommand::native(
            command,
            Lease::staged(stage, staged_guards),
            false,
            Vec::new(),
        ))
    }
}

pub(super) fn prepare(launch: Launch<'_>, digest: DigestBytes) -> io::Result<Prepared> {
    let Launch {
        path,
        file,
        cwd,
        directory,
        args,
        environment,
        ..
    } = launch;
    let path = std::fs::canonicalize(path)?;
    let cwd = super::super::files::canonicalize(cwd)?;
    let mut executable_guards = pin_ancestors(&path)?;
    let mut until_spawn = pin_ancestors(&cwd)?;
    let mut pinned_file = open_verified_executable(&path)?;
    let pinned_cwd = open_verified_directory(&cwd)?;
    if file_identity(&pinned_file)? != file_identity(&file)?
        || file_identity(&pinned_cwd)? != file_identity(&directory)?
        || file_digest(&mut pinned_file)? != digest
    {
        return Err(changed());
    }
    until_spawn.push(pinned_cwd);

    let (mut command, lease) = if extension_is(&path, "exe") {
        executable_guards.push(pinned_file);
        until_spawn.extend(executable_guards);
        let mut command = Command::new(&path);
        command.args(args);
        (command, Lease::default())
    } else if is_batch(&path) {
        batch::check_working_directory(&cwd)?;
        // The interpreter opens the pinned script after process creation, potentially more
        // than once. Retain its file and ancestor handles through the child lifetime.
        executable_guards.push(pinned_file);
        let (command, mut interpreter_guards) = batch::command(&path, args)?;
        until_spawn.append(&mut interpreter_guards);
        (command, Lease::pinned(executable_guards))
    } else {
        let (command, stage, guards) = stage_native(pinned_file, args, Some(digest))?;
        until_spawn.extend(guards);
        (command, Lease::staged(stage, Vec::new()))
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

fn stage_native(
    mut source: File,
    args: &[std::ffi::OsString],
    digest: Option<DigestBytes>,
) -> io::Result<(Command, super::PrivateTempDir, Vec<File>)> {
    let stage = private_tempdir_in("artifactize-image-", &std::env::temp_dir())?;
    let target = std::fs::canonicalize(stage.path())?.join("exec.exe");
    let mut guards = pin_ancestors(&target)?;
    let mut staged = create_private_file(&target)?;
    source.seek(SeekFrom::Start(0))?;
    io::copy(&mut source, &mut staged)?;
    let identity = file_identity(&staged)?;
    drop(staged);
    let mut pinned = open_verified_executable(&target)?;
    if file_identity(&pinned)? != identity {
        return Err(changed());
    }
    if let Some(digest) = digest {
        super::verify_image(&mut pinned, digest)?;
    }
    guards.push(pinned);
    let mut command = Command::new(&target);
    command.args(args);
    Ok((command, stage, guards))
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
