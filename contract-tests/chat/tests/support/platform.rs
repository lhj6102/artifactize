//! Observe real process lifetime without depending on target-specific child status codes.

#[cfg(target_os = "linux")]
pub fn running(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| {
            stat.rsplit_once(") ")
                .and_then(|(_, rest)| rest.chars().next())
        })
        .is_some_and(|status| !matches!(status, 'Z' | 'X'))
}

#[cfg(target_os = "macos")]
pub fn running(pid: u32) -> bool {
    std::process::Command::new("ps")
        .args(["-o", "state=", "-p", &pid.to_string()])
        .output()
        .is_ok_and(|output| {
            output.status.success()
                && !String::from_utf8_lossy(&output.stdout)
                    .trim()
                    .starts_with('Z')
        })
}

#[cfg(windows)]
pub fn running(pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_TIMEOUT},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    // SAFETY: the handle, if valid, is an observed process with synchronization access only.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return false;
        }
        let waiting = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
        CloseHandle(handle);
        waiting
    }
}

use std::path::{Path, PathBuf};

pub fn executable_name(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

pub fn native_path(text: &str) -> PathBuf {
    #[cfg(windows)]
    return PathBuf::from(text.replace('/', "\\"));
    #[cfg(unix)]
    PathBuf::from(text)
}

#[cfg(unix)]
pub fn retire_endpoint(address: &Path) {
    let _ = std::fs::remove_file(address);
    let _ = std::fs::remove_dir(address.parent().unwrap());
}
#[cfg(windows)]
pub fn retire_endpoint(_address: &Path) {
    // The last handle closes the pipe; there is no filesystem entry to remove.
}

#[cfg(unix)]
pub fn assert_private_endpoint(address: &Path, owner_directory: &Path) {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let expected_uid = std::fs::metadata(owner_directory).unwrap().uid();
    let dir = std::fs::symlink_metadata(address.parent().unwrap()).unwrap();
    let socket = std::fs::symlink_metadata(address).unwrap();
    assert!(dir.is_dir() && socket.file_type().is_socket());
    for metadata in [dir, socket] {
        assert_eq!(
            metadata.uid(),
            expected_uid,
            "CD-LOCAL-ONLY-USER: endpoint belongs to the daemon's user"
        );
        assert_eq!(
            metadata.mode() & 0o077,
            0,
            "CD-LOCAL-ONLY-USER: nobody else can reach the endpoint"
        );
    }
}

#[cfg(windows)]
pub fn assert_private_endpoint(address: &Path, _owner_directory: &Path) {
    use std::{
        ffi::c_void,
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::{GENERIC_READ, GENERIC_WRITE, LocalFree},
        Security::{
            ACCESS_ALLOWED_ACE, ACL,
            Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
            DACL_SECURITY_INFORMATION, EqualSid, GetAce, OWNER_SECURITY_INFORMATION,
        },
        Storage::FileSystem::{READ_CONTROL, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT},
    };
    let file = std::fs::File::options()
        .access_mode(GENERIC_READ | GENERIC_WRITE | READ_CONTROL)
        .custom_flags(SECURITY_IDENTIFICATION | SECURITY_SQOS_PRESENT)
        .open(address)
        .unwrap();
    let mut owner = ptr::null_mut();
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut descriptor = ptr::null_mut();
    // SAFETY: live pipe handle and writable outputs; GetSecurityInfo allocates descriptor.
    let status = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut descriptor,
        )
    };
    assert_eq!(status, 0);
    // SAFETY: the descriptor owns the DACL and ACEs until LocalFree. Read the SID only after
    // checking the ACE is the single access-allowed entry (ACE type 0).
    let owner_only = unsafe {
        let mut entry: *mut c_void = ptr::null_mut();
        let owner_only = !dacl.is_null()
            && (*dacl).AceCount == 1
            && GetAce(dacl, 0, &mut entry) != 0
            && (*entry.cast::<ACCESS_ALLOWED_ACE>()).Header.AceType == 0
            && EqualSid(
                owner,
                (&raw const (*entry.cast::<ACCESS_ALLOWED_ACE>()).SidStart)
                    .cast_mut()
                    .cast(),
            ) != 0;
        LocalFree(descriptor.cast());
        owner_only
    };
    assert!(
        owner_only,
        "CD-LOCAL-ONLY-USER: the named pipe grants access only to its owner"
    );
}

#[cfg(unix)]
pub async fn other_peer_is_rejected(address: &Path, scratch: &Path) {
    use std::os::unix::{
        fs::{MetadataExt, PermissionsExt},
        process::CommandExt,
    };
    // With an unprivileged runner, verify the owner/mode above; forging another UID is not
    // available. Root runners can also test the independent peer check behind those modes.
    if std::fs::metadata(scratch).unwrap().uid() != 0 {
        return;
    }
    let probe = scratch.join(executable_name("peer-probe"));
    std::fs::copy(super::native_fixture(), &probe).unwrap();
    let paths = [
        (scratch, 0o755),
        (&probe, 0o755),
        (address.parent().unwrap(), 0o755),
        (address, 0o666),
    ];
    let original = paths.map(|(path, _)| (path, std::fs::metadata(path).unwrap().permissions()));
    for (path, mode) in paths {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    // An unused unprivileged numeric credential; no extra OS or Chat account to provision.
    const FOREIGN_UID: u32 = 65_534;
    let mut probe = tokio::process::Command::new(&probe);
    probe.arg("peer").arg(address).kill_on_drop(true);
    probe.as_std_mut().uid(FOREIGN_UID).gid(FOREIGN_UID);
    let output = tokio::time::timeout(super::LIMIT, probe.output())
        .await
        .unwrap()
        .unwrap();
    for (path, mode) in original {
        std::fs::set_permissions(path, mode).unwrap();
    }
    assert!(
        output.status.success(),
        "CD-LOCAL-ONLY-USER: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(windows)]
pub async fn other_peer_is_rejected(_address: &Path, _scratch: &Path) {
    // CI has no secondary Windows token. The actual connected pipe's ACL is inspected above.
}

#[cfg(target_os = "linux")]
pub fn assert_no_network(pid: u32) {
    let descriptors: std::collections::BTreeSet<_> = std::fs::read_dir(format!("/proc/{pid}/fd"))
        .unwrap()
        .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
        .filter_map(|link| {
            link.to_str()?
                .strip_prefix("socket:[")?
                .strip_suffix(']')
                .map(str::to_owned)
        })
        .collect();
    for kind in ["tcp", "tcp6", "udp", "udp6"] {
        let table = match std::fs::read_to_string(format!("/proc/{pid}/net/{kind}")) {
            Ok(table) => table,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => panic!("observe daemon network sockets: {error}"),
        };
        assert!(
            !table.lines().skip(1).any(|row| row
                .split_whitespace()
                .nth(9)
                .is_some_and(|inode| descriptors.contains(inode))),
            "CD-SSH: Chat has no network listener"
        );
    }
}

#[cfg(target_os = "macos")]
pub fn assert_no_network(pid: u32) {
    let output = std::process::Command::new("/usr/sbin/lsof")
        .args(["-nP", "-a", "-p", &pid.to_string(), "-i"])
        .output()
        .unwrap();
    // lsof exits 1 with no matches. Do not treat a diagnostic as a clean result.
    assert!(
        output.status.code() == Some(1) && output.stdout.is_empty() && output.stderr.is_empty(),
        "CD-SSH: Chat has no network listener"
    );
}

#[cfg(windows)]
pub fn assert_no_network(pid: u32) {
    let output = std::process::Command::new("netstat")
        .args(["-a", "-n", "-o"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let pid = pid.to_string();
    assert!(
        !String::from_utf8_lossy(&output.stdout).lines().any(|row| {
            let mut fields = row.split_whitespace();
            matches!(fields.next(), Some("TCP" | "UDP")) && fields.last() == Some(&pid)
        }),
        "CD-SSH: Chat has no network listener"
    );
}

#[cfg(target_os = "linux")]
pub struct ReadWatch(std::fs::File);

#[cfg(target_os = "linux")]
pub fn observe_reads(path: &Path) -> ReadWatch {
    use std::{
        ffi::CString,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::ffi::OsStrExt,
        },
    };
    // SAFETY: flags are valid; a nonnegative result is a new, owned descriptor.
    let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    assert!(fd >= 0, "inotify: {}", std::io::Error::last_os_error());
    // SAFETY: fd was returned to us by inotify_init1 exactly once.
    let watch = unsafe { std::fs::File::from_raw_fd(fd) };
    let path = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: the inotify descriptor and terminated path are valid through the call.
    let result = unsafe {
        libc::inotify_add_watch(
            watch.as_raw_fd(),
            path.as_ptr(),
            libc::IN_OPEN | libc::IN_ACCESS,
        )
    };
    assert!(
        result >= 0,
        "inotify watch: {}",
        std::io::Error::last_os_error()
    );
    ReadWatch(watch)
}
#[cfg(target_os = "linux")]
impl ReadWatch {
    pub fn assert_unread(self) {
        use std::io::{self, Read};
        let mut watch = self.0;
        let mut event = [0u8; 1024];
        assert!(
            matches!(watch.read(&mut event), Err(error) if error.kind() == io::ErrorKind::WouldBlock),
            "CD-OWN-STORE / CD-NO-ARTIFACTIZE: an out-of-domain process opened the watched file"
        );
    }
}

pub async fn shutdown(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    {
        let pid = child.id().expect("fixture daemon is live");
        // SAFETY: pid is the owned, unreaped fixture child.
        assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGTERM) }, 0);
        let exit = tokio::time::timeout(super::LIMIT, child.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(exit.success(), "Chat did not exit gracefully: {exit}");
    }
    #[cfg(windows)]
    child.kill().await.unwrap(); // The kernel closes all named pipe instances on exit.
}

#[cfg(unix)]
pub fn assert_endpoint_retired(address: &Path) {
    assert!(
        !address.parent().unwrap().exists(),
        "CD-LIFECYCLE: graceful exit removes the whole runtime directory"
    );
}
#[cfg(windows)]
pub fn assert_endpoint_retired(address: &Path) {
    assert!(
        std::fs::File::options()
            .read(true)
            .write(true)
            .open(address)
            .is_err(),
        "CD-LIFECYCLE: daemon exit closes the named pipe"
    );
}

pub fn seed_private_file(path: &Path, bytes: &[u8]) {
    use std::io::Write;
    let mut options = std::fs::File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).unwrap().write_all(bytes).unwrap();
}

pub fn seed_private_folder(path: &Path) {
    let mut options = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        options.mode(0o700);
    }
    options.create(path).unwrap();
}

pub struct RuntimeAlias(Option<(PathBuf, PathBuf)>);
impl Drop for RuntimeAlias {
    fn drop(&mut self) {
        if let Some((original, moved)) = self.0.as_ref() {
            std::fs::rename(moved, original).expect("restore fixture socket namespace");
        }
    }
}

#[cfg(unix)]
pub fn relocate_runtime(endpoint: &Path, _scratch: &Path) -> RuntimeAlias {
    let original = endpoint.parent().unwrap();
    // Move within the same volume even when TMPDIR and the runtime root differ.
    let moved = original.with_extension("contract-moved");
    std::fs::rename(original, &moved).unwrap();
    RuntimeAlias(Some((original.to_owned(), moved)))
}

#[cfg(windows)]
pub fn relocate_runtime(_endpoint: &Path, _scratch: &Path) -> RuntimeAlias {
    // No filesystem directory for a named pipe; vary the second process's temp root instead.
    RuntimeAlias(None)
}

#[cfg(unix)]
pub fn different_temp_root(_command: &mut tokio::process::Command, _scratch: &Path) {}
#[cfg(windows)]
pub fn different_temp_root(command: &mut tokio::process::Command, scratch: &Path) {
    let temp = scratch.join("alternate-temp");
    std::fs::create_dir(&temp).unwrap();
    command.env("TEMP", &temp).env("TMP", &temp);
}

pub fn poison_relay_environment(command: &mut tokio::process::Command, root: &Path) {
    command.env("ARTIFACTIZE_STATE_HOME", root.join("verify"));
    for name in ["XDG_STATE_HOME", "HOME", "LOCALAPPDATA", "USERPROFILE"] {
        command.env(name, root);
    }
}

pub fn install_preset_shim(root: &Path) -> PathBuf {
    let bin = root.join("preset-bin");
    std::fs::create_dir(&bin).unwrap();
    std::fs::write(
        bin.join("agent.cjs"),
        include_bytes!("../../fixture/antigravity.cjs"),
    )
    .unwrap();
    let (shim, text) = preset_shim();
    let path = bin.join(shim);
    std::fs::write(&path, text).unwrap();
    make_executable(&path);
    bin
}

#[cfg(unix)]
fn preset_shim() -> (&'static str, &'static str) {
    (
        "agy",
        "#!/bin/sh\nexec node \"$basedir/agent.cjs\" \"$@\"\n",
    )
}
#[cfg(windows)]
fn preset_shim() -> (&'static str, &'static str) {
    ("agy.cmd", "@\"node\" \"%~dp0\\agent.cjs\" %*\r\n")
}
#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}
#[cfg(windows)]
fn make_executable(_path: &Path) {}
