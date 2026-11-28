use super::super::private::file_identity;
#[cfg(not(target_os = "linux"))]
use super::super::private::{create_private_file, private_tempdir_in};
use super::{Launch, Lease, Prepared};
use std::{
    fs::File,
    io::{self, Seek, SeekFrom},
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::Path,
    process::Stdio,
};
use tokio::process::Command;

/// Open a canonical executable path for direct byte hashing without following a link in its last
/// component, returning the open handle to bind the subsequent spawn to the verified file.
pub fn open_verified_executable(path: &Path) -> io::Result<File> {
    super::super::files::open_regular(path)
}

/// Open a verified working directory without following a final link, so the child can bind to
/// that exact directory via `fchdir`.
pub fn open_verified_directory(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(super::super::files::terminal_component(path).0)?;
    if file.metadata()?.is_dir() {
        Ok(file)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a directory",
        ))
    }
}

/// Whether `path` currently resolves (without following a link in its final component) to the
/// exact same regular file inode as `file`.
pub fn same_file(file: &File, path: &Path) -> io::Result<bool> {
    let current = open_verified_executable(path)?;
    Ok(file_identity(file)? == file_identity(&current)?)
}

/// Whether `path` currently resolves (without following a link in its final component) to the
/// exact same directory inode as `dir`.
pub fn same_directory(dir: &File, path: &Path) -> io::Result<bool> {
    let current = open_verified_directory(path)?;
    Ok(file_identity(dir)? == file_identity(&current)?)
}

/// Spawn a previously hashed executable directly without re-resolving `PATH` or `cwd` and
/// without pathname-replacement or in-place-modification TOCTOU.
///
/// The child's working directory is bound directly to the already-verified directory descriptor
/// `verified_cwd` via POSIX async-signal-safe `fchdir` in `pre_exec` (never re-resolving the
/// working directory pathname).
/// Linux executes an immutable memfd through its descriptor. Other Unix hosts execute a
/// private staged image under the user's protected home directory.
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
    let _ = cwd;

    let cwd_fd = verified_cwd.as_raw_fd();

    #[cfg(target_os = "linux")]
    let (mut std_cmd, _held_fd, staged_dir): (
        std::process::Command,
        Option<File>,
        Option<super::PrivateTempDir>,
    ) = {
        use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};

        let mut memfd = File::from(memfd_create(
            c"artifactize-verified",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?);
        verified_file.seek(SeekFrom::Start(0))?;
        io::copy(&mut verified_file, &mut memfd)?;

        // Permanently seal the memfd against writes, resizing and further seal changes.
        fcntl_add_seals(
            &memfd,
            SealFlags::WRITE | SealFlags::SHRINK | SealFlags::GROW | SealFlags::SEAL,
        )?;

        // Verify the actual image after sealing, including anything written to the memfd
        // by another process that had access to it before the seals took effect.
        verify_image(&mut memfd, expected_sha256)?;
        use std::os::unix::fs::FileExt;
        let mut magic = [0; 2];
        let is_script = memfd.read_at(&mut magic, 0)? == magic.len() && magic == *b"#!";
        let raw_fd = memfd.as_raw_fd();
        let mut cmd = std::process::Command::new(format!("/proc/self/fd/{raw_fd}"));
        cmd.arg0(path);
        // SAFETY: `fchdir` and `fcntl` are POSIX async-signal-safe; `verified_cwd` and `memfd`
        // remain open in the parent until the process is spawned.
        unsafe {
            cmd.pre_exec(move || {
                if libc::fchdir(cwd_fd) == -1 {
                    return Err(io::Error::last_os_error());
                }
                if is_script && libc::fcntl(raw_fd, libc::F_SETFD, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        (cmd, Some(memfd), None)
    };
    #[cfg(not(target_os = "linux"))]
    let (mut std_cmd, _held_fd, staged_dir): (
        std::process::Command,
        Option<File>,
        Option<super::PrivateTempDir>,
    ) = {
        use std::os::unix::fs::PermissionsExt;

        // Other OS users cannot replace the stage: its ancestors are protected, and the
        // fresh stage and image are owner-only. Hash the copy so a changed source cannot run.
        // A process running as this same user is not a separate trust boundary.
        let staged_dir = private_tempdir_in("artifactize-verified-", &staging_parent()?)?;
        let staged_path = staged_dir.path().join("exec");
        let mut staged = create_private_file(&staged_path)?;
        verified_file.seek(SeekFrom::Start(0))?;
        io::copy(&mut verified_file, &mut staged)?;
        const OWNER_READ_EXECUTE: u32 = 0o500;
        staged.set_permissions(std::fs::Permissions::from_mode(OWNER_READ_EXECUTE))?;
        drop(staged);
        verify_image(
            &mut open_verified_executable(&staged_path)?,
            expected_sha256,
        )?;
        let mut cmd = std::process::Command::new(&staged_path);
        cmd.arg0(path);
        // SAFETY: `fchdir` is POSIX async-signal-safe; `verified_cwd` stays open in the parent
        // until the process is spawned.
        unsafe {
            cmd.pre_exec(move || {
                if libc::fchdir(cwd_fd) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        (cmd, None, Some(staged_dir))
    };

    std_cmd
        .args(args)
        .env_clear()
        .envs(environment.iter())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut command = Command::from(std_cmd);
    command.kill_on_drop(true);
    Ok(Prepared {
        command,
        lease: Lease {
            _staged: staged_dir,
            ..Lease::default()
        },
        until_spawn: vec![verified_file, verified_cwd]
            .into_iter()
            .chain(_held_fd)
            .collect(),
    })
}

fn verify_image(image: &mut File, expected: &str) -> io::Result<()> {
    if super::hash(image)? != expected {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "verified executable changed before exec",
        ));
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn staging_parent() -> io::Result<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt;

    // A writable ancestor could let a different user replace a whole staging subtree.
    // Canonicalize first, then walk from the filesystem root without following links.
    let home = std::env::home_dir()
        .ok_or(io::ErrorKind::NotFound)?
        .canonicalize()?;
    let components = home.ancestors().collect::<Vec<_>>();
    let user = rustix::process::geteuid().as_raw();
    // No group/other write bit; the superuser (including system-owned roots) is trusted.
    const SHARED_WRITE: u32 = 0o022;
    const ROOT_USER: u32 = 0;
    for path in components.into_iter().rev() {
        let directory = open_verified_directory(path)?;
        let metadata = directory.metadata()?;
        if (metadata.uid() != user && (metadata.uid() != ROOT_USER || path == home))
            || metadata.mode() & SHARED_WRITE != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "executable staging requires protected home directory ancestors",
            ));
        }
        #[cfg(target_os = "macos")]
        if !super::super::private::macos::has_no_grants(&directory)? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "executable staging requires protected home directory ACLs",
            ));
        }
    }
    Ok(home)
}
