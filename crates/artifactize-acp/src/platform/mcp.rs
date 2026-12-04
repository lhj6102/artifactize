//! Run an MCP command at the host when the agent cannot execute it directly.

use std::{io, path::Path, process::Stdio};

use artifactize_foundation::platform::process;

/// A Windows Store package's executables cannot be started by an unpackaged CLI. Only the
/// protected binaries in this host's own package need the host to launch the MCP subprocess.
#[cfg(windows)]
pub(crate) fn requires_host(command: &Path) -> bool {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf, ptr};
    use windows_sys::Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS},
        Storage::Packaging::Appx::GetCurrentPackagePath,
    };

    let mut length = 0;
    // SAFETY: a null buffer asks for the required count, which is written to length.
    if unsafe { GetCurrentPackagePath(&mut length, ptr::null_mut()) } != ERROR_INSUFFICIENT_BUFFER {
        return false;
    }
    let mut path = vec![0; length as usize];
    // SAFETY: the buffer is writable for the given UTF-16 count.
    if unsafe { GetCurrentPackagePath(&mut length, path.as_mut_ptr()) } != ERROR_SUCCESS {
        return false;
    }
    path.truncate(length as usize);
    path.strip_suffix(&[0])
        .is_some_and(|path| super::is_within(command, &PathBuf::from(OsString::from_wide(path))))
}

#[cfg(unix)]
pub(crate) fn requires_host(_command: &Path) -> bool {
    false
}

pub(crate) async fn spawn(
    command: &Path,
    cwd: &Path,
    args: &[String],
    env: &std::collections::BTreeMap<String, String>,
) -> io::Result<process::Child> {
    let mut command = process::resolved_command(command, args)?;
    command
        .current_dir(cwd)
        .env_clear()
        .envs(env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    process::spawn_windowless(command).await
}
