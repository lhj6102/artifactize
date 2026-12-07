//! Native paths, environment and command preparation for the adapter.
use std::{
    io,
    path::{Path, PathBuf},
};

#[doc(hidden)]
pub mod e2e_trace;
pub mod environment;
pub(crate) mod image;
pub(crate) mod launch_source;
pub(crate) mod mcp;
pub(crate) mod owned_codex;
pub mod path_serde;
pub mod paths;
mod process_start;
pub mod program;
pub(crate) mod runtime_inputs;
mod script_parent;
pub(crate) mod script_stage;

pub(crate) use process_start::process_start_token;
pub(crate) use std::env::home_dir as home_directory;

pub use artifactize_foundation::platform::{
    executable::{
        open_executable, open_verified_directory as open_verified_worktree, same_directory,
        same_file,
    },
    files::{
        self, FileKind, canonicalize, entry_kind, open_directory, open_no_follow, open_regular,
        path_text, read_dir,
    },
    paths::{is_within, paths_equal},
    private::{
        self, FileIdentity, PRIVATE_DIRECTORY, PRIVATE_FILE, PrivateTempDir,
        create_private_dir_all, file_identity, is_owner_only, is_private_dir, is_private_file,
        private_options, private_tempdir_in, restrict_file, sync_dir,
    },
    process::{Child, hide_console_window},
    text::{os_text, os_unicode, output_text},
};

/// Interval for asynchronously retrying a contended configuration file lock.
pub const FILE_LOCK_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(25);

#[cfg(unix)]
const ENV_NAMES_IGNORE_CASE: bool = false;
#[cfg(windows)]
const ENV_NAMES_IGNORE_CASE: bool = true;

#[cfg(unix)]
pub fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::OsStr::from_bytes(bytes).into()
}
#[cfg(windows)]
pub fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    String::from_utf8_lossy(bytes).as_ref().into()
}

pub fn temporary_directory() -> PathBuf {
    std::env::temp_dir()
}

pub fn entry_exists(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub fn clean_program_text(bytes: &[u8]) -> String {
    clean_text(&output_text(bytes))
}

pub(crate) fn clean_text(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

#[cfg(unix)]
fn restrict_executable_file(file: &std::fs::File) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    // Installed binaries are executable only by their owner.
    const OWNER_RWX: u32 = 0o700;
    file.set_permissions(std::fs::Permissions::from_mode(OWNER_RWX))
}
#[cfg(windows)]
fn restrict_executable_file(file: &std::fs::File) -> io::Result<()> {
    restrict_file(file)
}

#[cfg(unix)]
pub(crate) fn venv_bin_dir(venv: &Path) -> PathBuf {
    venv.join("bin")
}
#[cfg(windows)]
pub(crate) fn venv_bin_dir(venv: &Path) -> PathBuf {
    venv.join("Scripts")
}

#[cfg(windows)]
pub(crate) fn runtime_install_restriction() -> Option<&'static str> {
    // SAFETY: the null output asks whether this process has a package name.
    let status = unsafe {
        windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName(
            &mut 0,
            std::ptr::null_mut(),
        )
    };
    (status == windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER).then_some(
        "Microsoft Store (MSIX) installations restrict dynamic runtime execution under state directories; install the agent CLI onto PATH instead.",
    )
}
#[cfg(unix)]
pub(crate) fn runtime_install_restriction() -> Option<&'static str> {
    None
}

/// Official ACP Registry platform key for the current OS and CPU architecture (`P-ONE-LAYER`).
pub fn registry_platform() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "darwin-aarch64",
        ("macos", "x86_64") => "darwin-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        ("linux", "x86_64") => "linux-x86_64",
        ("windows", "aarch64") => "windows-aarch64",
        ("windows", "x86_64") => "windows-x86_64",
        _ => "unknown",
    }
}

/// Write an owner-only executable binary atomically into `target_dir` through the platform layer
/// (`P-FILES`), setting execute permissions on Unix and owner-only DACL on Windows.
pub fn install_executable(
    target_dir: &std::path::Path,
    name: &str,
    bytes: &[u8],
) -> std::io::Result<std::path::PathBuf> {
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new_in(target_dir)?;
    restrict_executable_file(file.as_file())?;
    file.write_all(bytes)?;
    file.flush()?;
    file.as_file().sync_all()?;
    // Use the native executable suffix even when the Registry URL has none.
    let final_path = target_dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    paths::replace_open_file(file, &final_path)?;
    sync_dir(target_dir)?;
    Ok(final_path)
}

/// Decode one native tool path line. Unix paths may end in a literal carriage return;
/// only Windows accepts CRLF as the line terminator rather than part of the path.
pub fn path_from_line(bytes: &[u8]) -> std::path::PathBuf {
    let path = if cfg!(windows) {
        bytes
            .strip_suffix(b"\r\n")
            .or_else(|| bytes.strip_suffix(b"\n"))
            .unwrap_or(bytes)
    } else {
        bytes.strip_suffix(b"\n").unwrap_or(bytes)
    };
    path_from_bytes(path)
}

/// Strip one platform-supported script line ending and name the accepted endings.
pub fn fingerprint_line_ending(stdout: &[u8]) -> (&[u8], &'static str) {
    if cfg!(windows) {
        (
            stdout
                .strip_suffix(b"\r\n")
                .or_else(|| stdout.strip_suffix(b"\n"))
                .unwrap_or(stdout),
            "LF or CRLF",
        )
    } else {
        (stdout.strip_suffix(b"\n").unwrap_or(stdout), "LF")
    }
}

/// Decode an authored program before path inspection or native lookup.
pub fn program_path(text: &str) -> io::Result<PathBuf> {
    external_path(text)
}

/// Read portable path text or a native external spelling. A native verbatim path's
/// literal slashes must not be translated.
pub(crate) fn external_path(text: &str) -> io::Result<PathBuf> {
    #[cfg(windows)]
    if text.starts_with(r"\\?\") {
        return Ok(text.into());
    }
    files::path_from_text(text)
}

/// Keep absolute interpreter paths in a trusted namespace, even when a caller redirected
/// its temp directory somewhere other OS users can rename entries.
pub(crate) fn script_directory(workspace: &Path) -> io::Result<PrivateTempDir> {
    const PREFIX: &str = "artifactize-acp-script-";
    let allocate = |parent: PathBuf| {
        let parent = canonicalize(&parent)?;
        script_parent::verify(&parent)?;
        crate::workspace::isolated_probe_in(PREFIX, &parent, Some(workspace))
            .map_err(io::Error::other)
    };
    allocate(temporary_directory())
        .or_else(|error| std::env::home_dir().map_or(Err(error), allocate))
}
