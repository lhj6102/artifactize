//! Native paths, environment and command preparation for the adapter.
use std::{
    io,
    path::{Path, PathBuf},
};

pub mod environment;
pub(crate) mod image;
pub(crate) mod launch_source;
pub mod path_serde;
pub mod paths;
pub mod program;
mod script_parent;
pub(crate) mod script_stage;

pub use artifactize_foundation::platform::{
    executable::{
        open_verified_directory as open_verified_worktree, open_verified_executable,
        same_directory, same_file,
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

pub fn profile_directory() -> Option<PathBuf> {
    let path = |name: &str| {
        environment::var(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    path("ARTIFACTIZE_STATE_HOME")
        .or_else(|| path("XDG_STATE_HOME").map(|dir| dir.join("artifactize")))
        .or_else(|| native_state_directory(path))
}

#[cfg(unix)]
fn native_state_directory(path: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    path("HOME").map(|home| home.join(".local/state/artifactize"))
}
#[cfg(windows)]
fn native_state_directory(path: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    path("LOCALAPPDATA")
        .map(|dir| dir.join("artifactize"))
        .or_else(|| {
            path("HOME")
                .or_else(|| path("USERPROFILE"))
                .map(|dir| dir.join(".local/state/artifactize"))
        })
}

/// Chat, provider credentials and the caller's data live in sibling directories.
pub fn chat_state(profile: &Path) -> Result<PathBuf, String> {
    let mut name = profile
        .file_name()
        .ok_or("State requires a named directory.")?
        .to_owned();
    name.push(".chat");
    paths::canonical_target(&profile.with_file_name(name)).map_err(|error| error.to_string())
}

pub(crate) fn state_dir(state: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(state) = state {
        return paths::canonical_target(state).map_err(|error| error.to_string());
    }
    chat_state(&profile_directory().ok_or("Could not locate user state directory.")?)
}

pub fn credentials(profile: Option<&Path>) -> Option<artifactize_provider::auth::Location> {
    let fallback;
    let profile = if let Some(profile) = profile {
        profile
    } else {
        fallback = profile_directory()?;
        &fallback
    };
    artifactize_provider::auth::Location::beside(profile).ok()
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

pub(crate) fn open_regular_input(path: &Path) -> io::Result<Option<std::fs::File>> {
    let file = files::open_nonblocking(path)?;
    Ok(file.metadata()?.is_file().then_some(file))
}

pub fn output_text(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(bytes)
}

pub fn clean_program_text(bytes: &[u8]) -> String {
    output_text(bytes)
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

pub(crate) fn normalize_external_path(text: &str) -> String {
    files::path_from_text(text).map_or_else(|_| text.to_owned(), |path| path_text(&path))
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
pub(crate) fn is_msix() -> bool {
    // SAFETY: the null output asks whether this process has a package name.
    (unsafe {
        windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName(
            &mut 0,
            std::ptr::null_mut(),
        )
    }) == windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER
}
#[cfg(unix)]
pub(crate) fn is_msix() -> bool {
    false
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
    let final_path = target_dir.join(name);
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

/// Decode an authored program before path inspection or native lookup. Legacy declarations
/// can use a native Windows verbatim spelling, whose literal slashes must not be translated.
pub fn program_path(command: &str) -> std::io::Result<std::path::PathBuf> {
    #[cfg(windows)]
    if command.starts_with(r"\\?\") {
        return Ok(command.into());
    }
    files::path_from_text(command)
}

#[cfg(windows)]
pub(crate) async fn spawn_windowless_verified(
    command: tokio::process::Command,
) -> io::Result<Child> {
    use artifactize_foundation::platform::process;
    use std::process::Stdio;

    // `Launch` has already pinned the exact native application and directory. The Windows
    // supervisor's handoff entry takes a resolved command so it can apply CREATE_NO_WINDOW
    // when it also sets CREATE_SUSPENDED. Do not perform another PATH lookup.
    let prepared = command.as_std();
    let mut windowless =
        process::resolved_command(Path::new(prepared.get_program()), prepared.get_args())?;
    windowless.env_clear();
    for (key, value) in prepared
        .get_envs()
        .filter_map(|(key, value)| value.map(|value| (key, value)))
    {
        windowless.env(key, value);
    }
    windowless
        .current_dir(
            prepared
                .get_current_dir()
                .ok_or(io::ErrorKind::InvalidInput)?,
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    process::spawn_windowless(windowless).await
}

#[cfg(unix)]
pub(crate) use artifactize_foundation::platform::process::spawn_windowless as spawn_windowless_verified;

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
