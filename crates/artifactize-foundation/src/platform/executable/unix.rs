use super::super::private::file_identity;
#[cfg(not(target_os = "linux"))]
use super::super::private::private_tempdir_in;
use super::{Launch, Lease, Prepared};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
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

/// Open a verified working directory directory without following a link in its final component so the
/// subsequent child binds directly to the verified directory inode via `fchdir`
///.
pub fn open_verified_directory(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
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
/// On Linux, the bytes are streamed from `verified_file` into a sealed, immutable `memfd`
/// (`MFD_CLOEXEC | MFD_ALLOW_SEALING` + `F_SEAL_WRITE | F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL`)
/// while recomputing and checking `expected_sha256`, then executed directly via
/// `/proc/self/fd/<memfd>` with `arg0` set to `path` (clearing `FD_CLOEXEC` in `pre_exec` only
/// for `#!` scripts so the interpreter reads the exact sealed inode).
/// On non-Linux Unix platforms (such as macOS), the verified bytes are streamed into a private
/// `0700` directory as a read/execute-only (`0500`) file while checking `expected_sha256`,
/// executed with `arg0` set to `path`, and kept alive on the returned `Child` until drop.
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
    use sha2::{Digest, Sha256};

    let cwd_fd = verified_cwd.as_raw_fd();

    #[cfg(target_os = "linux")]
    let (mut std_cmd, _held_fd, staged_dir): (
        std::process::Command,
        Option<File>,
        Option<super::PrivateTempDir>,
    ) = {
        use std::os::fd::FromRawFd;

        // SAFETY: `memfd_create` with a NUL-terminated static name and valid flags returns a new
        // owned descriptor on success or -1 on error.
        let memfd_raw = unsafe {
            libc::memfd_create(
                c"artifactize-verified".as_ptr(),
                libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
            )
        };
        if memfd_raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `memfd_raw` is a newly created, valid owned file descriptor.
        let mut memfd = unsafe { File::from_raw_fd(memfd_raw) };

        verified_file.seek(SeekFrom::Start(0))?;
        let mut hasher = Sha256::new();
        let mut buffer = [0u8; super::COPY_BUFFER];
        let mut first_two = [0u8; 2];
        let mut first_len = 0usize;
        loop {
            let count = verified_file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            if first_len < 2 {
                let take = (2 - first_len).min(count);
                first_two[first_len..first_len + take].copy_from_slice(&buffer[..take]);
                first_len += take;
            }
            hasher.update(&buffer[..count]);
            memfd.write_all(&buffer[..count])?;
        }
        memfd.flush()?;
        memfd.seek(SeekFrom::Start(0))?;

        let digest = hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        if digest != expected_sha256 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "verified executable changed before exec",
            ));
        }

        // Permanently seal the memfd against any write, shrink, grow, or further seal changes so
        // the exact hashed bytes cannot be mutated in-place before or during `execve`.
        let seals =
            libc::F_SEAL_WRITE | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL;
        // SAFETY: `memfd` is a valid owned memfd created with `MFD_ALLOW_SEALING`.
        if unsafe { libc::fcntl(memfd.as_raw_fd(), libc::F_ADD_SEALS, seals) } == -1 {
            return Err(io::Error::last_os_error());
        }

        let is_script = first_len == 2 && first_two == *b"#!";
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
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

        let staged_dir = private_tempdir_in("artifactize-verified-", &std::env::temp_dir())?;
        let staged_path = staged_dir.path().join("exec");
        let mut staged = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&staged_path)?;
        verified_file.seek(SeekFrom::Start(0))?;
        let mut hasher = Sha256::new();
        let mut buffer = [0u8; super::COPY_BUFFER];
        loop {
            let count = verified_file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            hasher.update(&buffer[..count]);
            staged.write_all(&buffer[..count])?;
        }
        staged.flush()?;
        staged.set_permissions(std::fs::Permissions::from_mode(0o500))?;
        drop(staged);
        let digest = hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        if digest != expected_sha256 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "verified executable changed before exec",
            ));
        }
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
