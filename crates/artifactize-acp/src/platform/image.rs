//! Native process images, independent of an agent's ACP messages.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

use super::{FileIdentity, file_identity, launch_source::open_absolute};

/// Keep the image identity of the command handed to the native supervisor, not the original
/// pathname. Linux uses a sealed copy, macOS a private staged copy, and Windows a pinned
/// native image section for `.exe` paths.
pub(crate) struct Image {
    identity: FileIdentity,
    // Keep the file identity from being recycled while the child is reusable.
    _file: File,
}

impl Image {
    pub fn for_command(path: &Path) -> io::Result<Self> {
        // On Linux this is the still-open sealed image under the descriptor filesystem.
        let file = admitted_file(path)?;
        Ok(Self {
            identity: file_identity(&file)?,
            _file: file,
        })
    }

    /// Bind an existing image by its running bytes, which may live at a different
    /// installation path than the CLI binary that was granted Workspace Trust.
    pub fn for_peer(
        owner: artifactize_foundation::platform::process::ChildIdentity,
        expected: &str,
    ) -> io::Result<Self> {
        use sha2::{Digest, Sha256};
        let mut file = peer_image(owner.pid.get())?;
        let identity = file_identity(&file)?;
        let mut hasher = Sha256::new();
        // Keep the image read bounded in memory, including large native installations.
        const HASH_CHUNK: usize = 64 * 1024;
        let mut buffer = [0; HASH_CHUNK];
        loop {
            let size = file.read(&mut buffer)?;
            if size == 0 {
                break;
            }
            hasher.update(&buffer[..size]);
        }
        let digest = crate::trust::hex_digest(&hasher.finalize());
        if expected != digest {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let image = Self {
            identity,
            _file: file,
        };
        if !image.is_current_peer(owner) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(image)
    }

    pub fn is_current_peer(
        &self,
        owner: artifactize_foundation::platform::process::ChildIdentity,
    ) -> bool {
        self.is_current(owner) && self.verify_mapping(owner.pid.get()).is_ok()
    }

    #[cfg(target_os = "macos")]
    fn verify_mapping(&self, pid: u32) -> io::Result<()> {
        mapped_executable(i32::try_from(pid).map_err(io::Error::other)?, self.identity)
            .then_some(())
            .ok_or_else(|| io::ErrorKind::PermissionDenied.into())
    }

    #[cfg(windows)]
    fn verify_mapping(&self, pid: u32) -> io::Result<()> {
        super::codex_daemon::verify_peer_image(pid, &self._file)
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn verify_mapping(&self, _: u32) -> io::Result<()> {
        // Linux's running_image opens the kernel's actual executable directly.
        Ok(())
    }

    pub fn is_current(
        &self,
        owner: artifactize_foundation::platform::process::ChildIdentity,
    ) -> bool {
        running_identity(owner.pid.get()).is_ok_and(|identity| identity == self.identity)
            && matches!(
                artifactize_foundation::platform::process::is_alive(Some(owner)),
                Ok(true)
            )
    }
}

/// The supervisor has already prepared this exact command path. Linux's descriptor
/// alias is deliberate; on Windows keep a read-only lease that refuses writes and renames.
#[cfg(target_os = "linux")]
fn admitted_file(path: &Path) -> io::Result<File> {
    File::open(path)
}

#[cfg(not(target_os = "linux"))]
fn admitted_file(path: &Path) -> io::Result<File> {
    super::open_executable(path)
}

pub(crate) fn native(file: &mut File) -> io::Result<bool> {
    let mut magic = [0; 4];
    file.seek(SeekFrom::Start(0))?;
    let native = match file.read_exact(&mut magic) {
        Ok(()) => native_magic(magic),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => false,
        Err(error) => return Err(error),
    };
    file.seek(SeekFrom::Start(0))?;
    Ok(native)
}

pub(crate) fn program_name(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    // File-stem would strip `.12` from a versioned `python3.12`.
    Some(if cfg!(windows) {
        name.strip_suffix(".exe").unwrap_or(&name).to_owned()
    } else {
        name
    })
}

pub(crate) fn batch(path: &Path) -> bool {
    cfg!(windows)
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

pub(crate) fn node_filename() -> &'static str {
    if cfg!(windows) { "node.exe" } else { "node" }
}

/// Other general-purpose interpreters cannot run with a verified script plan. Also catch
/// common code operands passed to a renamed interpreter, instead of treating it as a CLI.
/// A command wrapper (`sudo`, `nohup`, ...) runs another program named in its arguments,
/// so the image it attests is not the agent's: it is refused like an interpreter.
pub(crate) fn unresolved_runner(path: &Path, args: &[String]) -> bool {
    let Some(name) = program_name(path) else {
        return false;
    };
    let wrapper = [
        "sudo",
        "doas",
        "pkexec",
        "su",
        "runuser",
        "runas",
        "wsl",
        "wslhost",
        "nohup",
        "nice",
        "ionice",
        "taskset",
        "chrt",
        "timeout",
        "stdbuf",
        "setsid",
        "chroot",
        "flock",
        "xargs",
        "systemd-run",
        "unshare",
        "nsenter",
        "firejail",
        "bwrap",
        "strace",
        "ltrace",
        "gdb",
        "valgrind",
        "time",
        "caffeinate",
        "arch",
        "script",
    ];
    if wrapper.contains(&name.as_str()) {
        return true;
    }
    let runner = [
        "sh",
        "bash",
        "dash",
        "ash",
        "zsh",
        "fish",
        "ksh",
        "csh",
        "tcsh",
        "busybox",
        "env",
        "deno",
        "bun",
        "npm",
        "npx",
        "uv",
        "uvx",
        "ruby",
        "perl",
        "php",
        "lua",
        "luajit",
        "java",
        "dotnet",
        "cmd",
        "powershell",
        "pwsh",
        "wscript",
        "cscript",
    ];
    let versioned = ["ruby", "perl", "php", "lua", "ld-linux", "ld-musl"];
    runner.contains(&name.as_str())
        || versioned.iter().any(|prefix| {
            name.strip_prefix(prefix).is_some_and(|rest| {
                rest.is_empty()
                    || rest.starts_with(|c: char| c.is_ascii_digit() || c == '.' || c == '-')
            })
        })
        || args.iter().any(|arg| {
            let (flag, operand) = arg.split_once('=').unwrap_or((arg.as_str(), arg.as_str()));
            matches!(
                flag,
                "-c" | "-e" | "-m" | "--eval" | "--require" | "--import" | "--loader" | "-jar"
            ) || Path::new(operand)
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    [
                        "sh", "bash", "cmd", "bat", "ps1", "py", "pyw", "rb", "pl", "lua", "php",
                        "js", "mjs", "cjs", "jsx", "ts", "tsx", "jar", "vbs", "wasm",
                    ]
                    .contains(&ext.to_ascii_lowercase().as_str())
                })
        })
}

/// A Windows Python console script commonly embeds a shebang and a self-extracting zip.
/// Run the pinned zip through the selected Python, not the native redirector executable.
#[cfg(windows)]
pub(crate) fn python_zip(file: &mut File) -> io::Result<Option<String>> {
    // A generated console wrapper's __main__.py and central directory fit comfortably here.
    const ZIP_TAIL_BYTES: u64 = 64 * 1024;
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(ZIP_TAIL_BYTES)))?;
    let mut tail = Vec::new();
    file.take(ZIP_TAIL_BYTES).read_to_end(&mut tail)?;
    file.seek(SeekFrom::Start(0))?;
    let path = tail
        .windows(4)
        .position(|part| part == b"PK\x03\x04")
        .and_then(|zip| {
            let prefix = tail.get(..zip)?;
            let mut entry = std::str::from_utf8(
                prefix.get(prefix.windows(2).rposition(|part| part == b"#!")? + 2..)?,
            )
            .ok()?
            .trim();
            if entry.starts_with('"') {
                entry = entry.strip_prefix('"')?.strip_suffix('"')?;
            }
            (Path::new(entry).is_absolute() && !entry.chars().any(char::is_control))
                .then(|| entry.to_owned())
        });
    Ok(path)
}

#[cfg(not(windows))]
pub(crate) fn python_zip(_: &mut File) -> io::Result<Option<String>> {
    Ok(None)
}

/// Do not execute a Windows venv redirector, which would hand off to its base interpreter.
/// Read its layout once and bind those bytes into the launcher fingerprint.
pub(crate) fn runtime_image<E: From<io::Error>>(
    declared: &Path,
    resolved: std::path::PathBuf,
    resolve_input: impl Fn(&Path) -> Result<std::path::PathBuf, E>,
) -> Result<(std::path::PathBuf, Vec<u8>), E> {
    let Some(venv) = declared.parent().and_then(Path::parent) else {
        return Ok((resolved, Vec::new()));
    };
    let config = venv.join("pyvenv.cfg");
    if !super::entry_exists(&config)? {
        return Ok((resolved, Vec::new()));
    }
    let config = resolve_input(&config)?;
    let mut bytes = Vec::new();
    // A venv descriptor has only a few text lines, not executable code.
    const CONFIG_BYTES: u64 = 16 * 1024;
    open_absolute(&config)?
        .take(CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > CONFIG_BYTES {
        return Err(io::Error::from(io::ErrorKind::InvalidData).into());
    }
    if !cfg!(windows) {
        return Ok((resolved, bytes));
    }
    let contents = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
    let home = contents
        .lines()
        .filter_map(|line| line.split_once('='))
        .find_map(|(key, value)| (key.trim() == "home").then(|| Path::new(value.trim())))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Python runtime has no base installation",
            )
        })?;
    if !home.is_absolute() {
        return Err(io::Error::from(io::ErrorKind::InvalidData).into());
    }
    let image = home.join(
        declared
            .file_name()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?,
    );
    Ok((resolve_input(&image)?, bytes))
}

/// A Windows isolated path descriptor can override the command-line isolation flags and
/// import `site` before the verified entry. Do not hand one to the native Python loader.
#[cfg(windows)]
pub(crate) fn reject_python_path_override(runtime: &Path) -> io::Result<()> {
    if let Some(parent) = runtime.parent() {
        for entry in std::fs::read_dir(parent)? {
            let name = entry?.file_name();
            if name
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with("._pth")
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "ACP Python cannot use an interpreter with an isolated path descriptor",
                ));
            }
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn reject_python_path_override(_: &Path) -> io::Result<()> {
    Ok(())
}

pub(crate) struct PythonLibrary {
    pub root: std::path::PathBuf,
    pub installation: std::path::PathBuf,
}

/// Python under venv/bin or venv/Scripts has a private installation root. Give the staged
/// entry point those libraries explicitly, instead of invoking site startup from the venv.
pub(crate) fn python_libraries<E: From<io::Error>>(
    declared: &Path,
    resolved: &Path,
    configuration: &[u8],
    resolve_input: impl Fn(&Path) -> Result<std::path::PathBuf, E>,
) -> Result<Vec<PythonLibrary>, E> {
    let system_site = configuration.is_empty()
        || std::str::from_utf8(configuration)
            .map_err(io::Error::other)?
            .lines()
            .filter_map(|line| line.split_once('='))
            .any(|(key, value)| {
                key.trim() == "include-system-site-packages"
                    && value.trim().eq_ignore_ascii_case("true")
            });
    let prefixes = std::iter::once(declared)
        .chain(system_site.then_some(resolved))
        .filter_map(|path| path.parent().and_then(Path::parent));
    let mut libraries: Vec<PythonLibrary> = Vec::new();
    for prefix in prefixes {
        let installation = super::canonicalize(prefix)?;
        for library in site_libraries(&installation)? {
            let root = resolve_input(&library)?;
            if !super::is_within(&root, &installation) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Python package directory is outside its installation",
                )
                .into());
            }
            if !libraries.iter().any(|element| element.root == root) {
                libraries.push(PythonLibrary {
                    root,
                    installation: installation.clone(),
                });
            }
        }
    }
    Ok(libraries)
}

#[cfg(windows)]
fn site_libraries(prefix: &Path) -> io::Result<Vec<std::path::PathBuf>> {
    let path = prefix.join("Lib/site-packages");
    Ok(path.is_dir().then_some(path).into_iter().collect())
}

#[cfg(unix)]
fn site_libraries(prefix: &Path) -> io::Result<Vec<std::path::PathBuf>> {
    let mut result = Vec::new();
    for parent in [prefix.join("lib"), prefix.join("lib64")] {
        let entries = match std::fs::read_dir(parent) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("python"))
            {
                for child in ["site-packages", "dist-packages"] {
                    let path = entry.path().join(child);
                    if path.is_dir() {
                        result.push(path);
                    }
                }
            }
        }
    }
    result.sort_unstable();
    result.dedup();
    Ok(result)
}

/// Preserve whether a bundled native tool is executable in the source installation.
#[cfg(unix)]
pub(crate) fn executable(file: &File) -> io::Result<bool> {
    use std::os::unix::fs::PermissionsExt;
    const EXECUTE: u32 = 0o111;
    Ok(file.metadata()?.permissions().mode() & EXECUTE != 0)
}

#[cfg(unix)]
pub(crate) fn set_executable(file: &File, executable: bool) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    const OWNER_RWX: u32 = 0o700;
    if executable {
        file.set_permissions(std::fs::Permissions::from_mode(OWNER_RWX))?;
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn executable(_: &File) -> io::Result<bool> {
    Ok(false)
}

#[cfg(windows)]
pub(crate) fn set_executable(_: &File, _: bool) -> io::Result<()> {
    Ok(())
}

#[cfg(target_os = "linux")]
fn native_magic(magic: [u8; 4]) -> bool {
    magic == *b"\x7fELF"
}

#[cfg(target_os = "macos")]
fn native_magic(magic: [u8; 4]) -> bool {
    // Mach-O and universal (fat) images, in either byte order.
    matches!(
        u32::from_be_bytes(magic),
        0xfeedface
            | 0xcefaedfe
            | 0xfeedfacf
            | 0xcffaedfe
            | 0xcafebabe
            | 0xbebafeca
            | 0xcafebabf
            | 0xbfbafeca
    )
}

#[cfg(windows)]
fn native_magic(magic: [u8; 4]) -> bool {
    magic.starts_with(b"MZ")
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn native_magic(_: [u8; 4]) -> bool {
    false
}

fn running_identity(pid: u32) -> io::Result<FileIdentity> {
    file_identity(&running_image(pid)?)
}

#[cfg(unix)]
fn peer_image(pid: u32) -> io::Result<File> {
    running_image(pid)
}

#[cfg(windows)]
fn peer_image(pid: u32) -> io::Result<File> {
    super::codex_daemon::open_peer_image(pid)
}

#[cfg(target_os = "linux")]
fn running_image(pid: u32) -> io::Result<File> {
    // Read the kernel's live image link, including a nameless or unlinked image.
    File::open(format!("/proc/{pid}/exe"))
}

#[cfg(target_os = "macos")]
fn running_image(pid: u32) -> io::Result<File> {
    use std::os::unix::ffi::OsStrExt;
    unsafe extern "C" {
        fn proc_pidpath(pid: i32, buffer: *mut std::ffi::c_void, size: u32) -> i32;
    }
    // libproc's documented PROC_PIDPATHINFO_MAXSIZE includes the terminating NUL.
    const PATH_BYTES: usize = 4096;
    let mut bytes = [0_u8; PATH_BYTES];
    let pid = i32::try_from(pid).map_err(io::Error::other)?;
    // SAFETY: the writable fixed buffer remains valid for the call and its size is passed.
    let count = unsafe { proc_pidpath(pid, bytes.as_mut_ptr().cast(), PATH_BYTES as u32) };
    if count <= 0 {
        return Err(io::Error::last_os_error());
    }
    let name = std::ffi::CStr::from_bytes_until_nul(&bytes).map_err(io::Error::other)?;
    super::open_executable(Path::new(std::ffi::OsStr::from_bytes(name.to_bytes())))
}

#[cfg(target_os = "macos")]
fn mapped_executable(pid: i32, image: FileIdentity) -> bool {
    // sys/proc_info.h's PROC_PIDREGIONPATHINFO returns a region followed by its vnode.
    // Keep just the region fields and the vnode device/inode; the tail reserves the
    // rest of vinfo_stat, vnode_info and MAXPATHLEN bytes for the path.
    #[repr(C)]
    struct RegionVnode {
        protection: u32,
        region_prefix: [u32; 19],
        address: u64,
        size: u64,
        dev: u32,
        mode: u16,
        links: u16,
        inode: u64,
        vnode_tail: [u8; 136],
        path: [u8; 1024],
    }
    const PROC_PIDREGIONPATHINFO: i32 = 8;
    const EXECUTE: u32 = 4;
    // The executable's text is near the front; bound the walk for an unrelated peer.
    const REGIONS: usize = 4096;
    let (volume, index) = image.parts();
    let mut address = 0;
    for _ in 0..REGIONS {
        let mut region = std::mem::MaybeUninit::<RegionVnode>::zeroed();
        let size = std::mem::size_of::<RegionVnode>() as i32;
        // SAFETY: a writable, correctly aligned kernel result buffer remains alive for the call.
        let read = unsafe {
            libc::proc_pidinfo(
                pid,
                PROC_PIDREGIONPATHINFO,
                address,
                region.as_mut_ptr().cast(),
                size,
            )
        };
        if read != size {
            return false;
        }
        // SAFETY: exactly a RegionVnode was written; all fields are integer values or bytes.
        let region = unsafe { region.assume_init() };
        if region.protection & EXECUTE != 0
            && u64::from(region.dev) == volume
            && u128::from(region.inode) == index
        {
            return true;
        }
        let next = region.address.saturating_add(region.size);
        if next <= address {
            break;
        }
        address = next;
    }
    false
}

#[cfg(windows)]
fn running_image(pid: u32) -> io::Result<File> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    // SAFETY: OpenProcess has no buffer inputs. On success this function owns the handle.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: non-null owned Win32 process handle, closed once on drop.
    let owned = unsafe { OwnedHandle::from_raw_handle(process) };
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    // NT's extended path limit includes the terminating NUL.
    const PATH_UNITS: usize = 32_768;
    let mut bytes = vec![0_u16; PATH_UNITS];
    let mut len = PATH_UNITS as u32;
    // SAFETY: process handle is live and both outputs are writable for the given size.
    if unsafe {
        QueryFullProcessImageNameW(
            owned.as_raw_handle(),
            PROCESS_NAME_WIN32,
            bytes.as_mut_ptr(),
            &mut len,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let path = std::ffi::OsString::from_wide(&bytes[..len as usize]);
    let path = super::canonicalize(Path::new(&path))?;
    super::open_executable(&path)
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn running_image(_: u32) -> io::Result<File> {
    Err(io::ErrorKind::Unsupported.into())
}
