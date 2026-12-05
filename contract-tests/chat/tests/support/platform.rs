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
    assert_eq!(socket.uid(), expected_uid);
    // A protected search path OR a protected socket keeps each non-owner class out.
    // The modes of the socket and directory need not match.
    const GROUP_OR_OTHER_SEARCH: [u32; 2] = [0o010, 0o001];
    const GROUP_OR_OTHER_WRITE: [u32; 2] = [0o020, 0o002];
    for (search, write) in GROUP_OR_OTHER_SEARCH.into_iter().zip(GROUP_OR_OTHER_WRITE) {
        assert!(
            dir.mode() & search == 0 || socket.mode() & write == 0,
            "CD-LOCAL-ONLY-USER: a non-owner cannot traverse and write to the endpoint"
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
            ACCESS_ALLOWED_ACE, ACCESS_DENIED_ACE, ACL,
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
    // SAFETY: GetSecurityInfo returned a live descriptor. Examine only the layouts of
    // rules whose header identifies them; the descriptor owns all their SIDs.
    let owner_only = unsafe {
        let mut denied: Vec<(*mut c_void, u32)> = Vec::new();
        let owner_only = !dacl.is_null()
            && (0..u32::from((*dacl).AceCount)).all(|index| {
                let mut entry: *mut c_void = ptr::null_mut();
                if GetAce(dacl, index, &mut entry) == 0 {
                    return false;
                }
                let entry = &*entry.cast::<ACCESS_ALLOWED_ACE>();
                // ACEs inherited by descendants only do not grant access to this pipe.
                const INHERIT_ONLY: u8 = 0x08;
                if entry.Header.AceFlags & INHERIT_ONLY != 0 {
                    return true;
                }
                match entry.Header.AceType {
                    0 => {
                        let sid = (&raw const entry.SidStart).cast_mut().cast();
                        const PIPE_DATA: u32 = 0x0001 | 0x0002 | GENERIC_READ | GENERIC_WRITE;
                        let allow = entry.Mask & PIPE_DATA;
                        let deny = denied
                            .iter()
                            .filter(|(denied_sid, _)| EqualSid(sid, *denied_sid) != 0)
                            .fold(0, |bits, (_, mask)| bits | mask);
                        EqualSid(owner, sid) != 0 || allow & !deny == 0
                    }
                    1 => {
                        let entry = &*(std::ptr::from_ref(entry).cast::<ACCESS_DENIED_ACE>());
                        denied.push(((&raw const entry.SidStart).cast_mut().cast(), entry.Mask));
                        true
                    }
                    // Refuse unknown granting layouts, but audit-only ACEs confer no rights.
                    2 | 3 => true,
                    _ => false,
                }
            });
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
    // With an unprivileged runner the effective mode check covers the endpoint; no
    // secondary uid can be issued. Root runners can also try a real foreign uid.
    if std::fs::metadata(scratch).unwrap().uid() != 0 {
        return;
    }
    let probe = scratch.join(executable_name("peer-probe"));
    std::fs::copy(super::native_fixture(), &probe).unwrap();
    let paths = [(scratch, 0o755), (&probe, 0o755)];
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
pub fn assert_no_network_listener(pid: u32) {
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
    for (kind, stream) in [
        ("tcp", true),
        ("tcp6", true),
        ("udp", false),
        ("udp6", false),
        ("udplite", false),
        ("udplite6", false),
    ] {
        let table = match std::fs::read_to_string(format!("/proc/{pid}/net/{kind}")) {
            Ok(table) => table,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => panic!("observe daemon network sockets: {error}"),
        };
        assert!(
            !table.lines().skip(1).any(|row| {
                let fields: Vec<_> = row.split_whitespace().collect();
                let listening = if stream {
                    fields.get(3) == Some(&"0A")
                } else {
                    fields
                        .get(1)
                        .and_then(|local| local.rsplit_once(':'))
                        .is_some_and(|(_, port)| port != "0000")
                };
                listening
                    && fields
                        .get(9)
                        .is_some_and(|inode| descriptors.contains(*inode))
            }),
            "CD-SSH: Chat has no {kind} network listener"
        );
    }
}

#[cfg(target_os = "macos")]
pub fn assert_no_network_listener(pid: u32) {
    for filters in [&["-iTCP", "-sTCP:LISTEN"][..], &["-iUDP"][..]] {
        let output = std::process::Command::new("/usr/sbin/lsof")
            .args(["-nP", "-a", "-p", &pid.to_string()])
            .args(filters)
            .output()
            .unwrap();
        // lsof exits 1 with no matches. Do not treat a diagnostic as a clean result.
        assert!(
            output.status.code() == Some(1) && output.stdout.is_empty() && output.stderr.is_empty(),
            "CD-SSH: Chat has no network listener: {output:?}"
        );
    }
}

#[cfg(windows)]
pub fn assert_no_network_listener(pid: u32) {
    let output = std::process::Command::new("netstat")
        .args(["-a", "-n", "-o"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let pid = pid.to_string();
    assert!(
        !String::from_utf8_lossy(&output.stdout).lines().any(|row| {
            let fields: Vec<_> = row.split_whitespace().collect();
            let listening = match fields.first() {
                Some(&"TCP") => matches!(fields.get(2), Some(&"0.0.0.0:0" | &"[::]:0")),
                // Windows lists IPv4 and IPv6 UDP endpoints with the same protocol label.
                Some(&"UDP") => true,
                _ => false,
            };
            listening && fields.last() == Some(&pid.as_str())
        }),
        "CD-SSH: Chat has no network listener"
    );
}

#[cfg(target_os = "linux")]
pub struct FileWatch(std::fs::File);

#[cfg(target_os = "linux")]
pub fn observe_reads(path: &Path) -> FileWatch {
    watch(path, libc::IN_OPEN | libc::IN_ACCESS)
}

#[cfg(target_os = "linux")]
pub fn observe_writes(path: &Path) -> FileWatch {
    watch(
        path,
        libc::IN_MODIFY
            | libc::IN_ATTRIB
            | libc::IN_CREATE
            | libc::IN_DELETE
            | libc::IN_MOVED_FROM
            | libc::IN_MOVED_TO,
    )
}

#[cfg(target_os = "linux")]
fn watch(path: &Path, mask: u32) -> FileWatch {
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
    let result = unsafe { libc::inotify_add_watch(watch.as_raw_fd(), path.as_ptr(), mask) };
    assert!(
        result >= 0,
        "inotify watch: {}",
        std::io::Error::last_os_error()
    );
    FileWatch(watch)
}
#[cfg(target_os = "linux")]
impl FileWatch {
    pub fn assert_unread(self) {
        self.assert_no_event(
            "CD-OWN-STORE / CD-NO-ARTIFACTIZE: an out-of-domain process opened the watched file",
        );
    }

    pub fn assert_unchanged(self) {
        self.assert_no_event("CD-OWN-STORE: a client modified the decoy state directory");
    }

    fn assert_no_event(self, reason: &str) {
        use std::io::{self, Read};
        let mut watch = self.0;
        let mut event = [0u8; 1024];
        assert!(
            matches!(watch.read(&mut event), Err(error) if error.kind() == io::ErrorKind::WouldBlock),
            "{reason}"
        );
    }
}

pub fn kill_before_cleanup(child: &mut tokio::process::Child) {
    let _ = child.start_kill();
    #[cfg(windows)]
    if let Some(handle) = child.raw_handle() {
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        // TerminateProcess is asynchronous. The fixture directory cannot be removed until
        // the daemon exits and Windows closes the handles pinning its state.
        // SAFETY: the borrowed process handle remains live through this bounded wait.
        unsafe { WaitForSingleObject(handle, super::LIMIT.as_millis() as u32) };
        let _ = child.try_wait();
    }
}

pub fn remove_fixture_directory(path: &Path) -> std::io::Result<()> {
    let remove = || match std::fs::remove_dir_all(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    };
    #[cfg(unix)]
    return remove();
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{
            ERROR_ACCESS_DENIED, ERROR_DIR_NOT_EMPTY, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
        };
        let deadline = std::time::Instant::now() + super::LIMIT;
        loop {
            match remove() {
                Err(error)
                    if matches!(
                        error.raw_os_error().map(|code| code as u32),
                        Some(
                            ERROR_ACCESS_DENIED
                                | ERROR_DIR_NOT_EMPTY
                                | ERROR_LOCK_VIOLATION
                                | ERROR_SHARING_VIOLATION
                        )
                    ) && std::time::Instant::now() < deadline =>
                {
                    // A retiring peer can briefly retain its executable or working directory.
                    std::thread::sleep(super::READY_CHECK);
                }
                result => return result,
            }
        }
    }
}

pub async fn shutdown(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: pid is the owned, unreaped fixture child.
        let _ = unsafe { libc::kill(pid as i32, libc::SIGTERM) };
        if tokio::time::timeout(super::LIMIT, child.wait())
            .await
            .is_ok()
        {
            return;
        }
    }
    child.kill().await.unwrap();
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
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(path).unwrap();
    }
    #[cfg(windows)]
    std::fs::create_dir(path).unwrap();
}

pub struct RuntimeAlias(Option<(PathBuf, PathBuf)>);
impl Drop for RuntimeAlias {
    fn drop(&mut self) {
        if let Some((endpoint, moved)) = self.0.as_ref() {
            // Remove any residue the duplicate created before restoring the real owner's address.
            retire_endpoint(endpoint);
            std::fs::rename(moved, endpoint.parent().unwrap())
                .expect("restore fixture socket namespace");
        }
    }
}

#[cfg(unix)]
pub fn relocate_runtime(endpoint: &Path) -> RuntimeAlias {
    let original = endpoint.parent().unwrap();
    // Move within the same volume even when TMPDIR and the runtime root differ.
    let moved = original.with_extension("contract-moved");
    std::fs::rename(original, &moved).unwrap();
    RuntimeAlias(Some((endpoint.to_owned(), moved)))
}

#[cfg(windows)]
pub fn relocate_runtime(_endpoint: &Path) -> RuntimeAlias {
    // Named pipe addresses do not depend on a runtime directory.
    RuntimeAlias(None)
}

#[cfg(unix)]
pub async fn assert_no_duplicate_endpoint(endpoint: &Path, _owner: u32) {
    assert!(
        tokio::net::UnixStream::connect(endpoint).await.is_err(),
        "CD-SINGLE-OWNER: no endpoint answers at the displaced address"
    );
}

#[cfg(windows)]
pub async fn assert_no_duplicate_endpoint(endpoint: &Path, owner: u32) {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::{
        Foundation::ERROR_PIPE_BUSY,
        Storage::FileSystem::{SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT},
        System::Pipes::GetNamedPipeServerProcessId,
    };

    // The address cannot be displaced on Windows. Inspect the live connection's server PID.
    let pipe = super::wait_for(|| {
        match std::fs::File::options()
            .read(true)
            .write(true)
            .custom_flags(SECURITY_IDENTIFICATION | SECURITY_SQOS_PRESENT)
            .open(endpoint)
        {
            Ok(pipe) => Some(pipe),
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => None,
            Err(error) => panic!("CD-SINGLE-OWNER: connect to the live owner's pipe: {error}"),
        }
    })
    .await;
    let mut server = 0;
    // SAFETY: the connected pipe handle is live and `server` is a writable process ID output.
    assert_ne!(
        unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut server) },
        0
    );
    assert_eq!(
        server, owner,
        "CD-SINGLE-OWNER: only the first daemon answers the pipe"
    );
}

pub fn poison_relay_environment(command: &mut tokio::process::Command, root: &Path) {
    command.env("ARTIFACTIZE_STATE_HOME", root.join("verify"));
    for name in ["XDG_STATE_HOME", "HOME", "LOCALAPPDATA", "USERPROFILE"] {
        command.env(name, root);
    }
    #[cfg(windows)]
    command.env("CHAT_CONTRACT_EXPECTED_NATIVE_HOME", windows_token_home());
}

#[cfg(unix)]
pub fn install_remote_account(root: &Path, daemon: &Path) {
    std::fs::copy(
        daemon,
        root.join(executable_name("artifactize-chat-daemon")),
    )
    .unwrap();
    build_native_fixture(root, "account", include_bytes!("../../fixture/account.c"));
}

#[cfg(unix)]
fn build_native_fixture(root: &Path, name: &str, source: &[u8]) -> PathBuf {
    let fixture = root.join(format!("{name}.c"));
    let library = root.join(format!("{name}.so"));
    std::fs::write(&fixture, source).unwrap();
    let mut compile = std::process::Command::new("cc");
    #[cfg(target_os = "macos")]
    compile.arg("-dynamiclib");
    #[cfg(not(target_os = "macos"))]
    compile.args(["-shared", "-fPIC", "-ldl"]);
    let output = compile
        .arg(fixture)
        .arg("-o")
        .arg(&library)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "compile native fixture: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    library
}

/// The real daemon owns all store I/O during a turn, including work delegated to peers.
/// The process-attributed filesystem observation is Linux-only; the same ACP and MCP
/// traffic is driven on the other platforms without tracing the individual processes.
pub struct StoreAudit {
    #[cfg(target_os = "linux")]
    program: PathBuf,
    #[cfg(target_os = "linux")]
    state: PathBuf,
    #[cfg(target_os = "linux")]
    log: PathBuf,
}
impl StoreAudit {
    pub fn start(_root: &Path, _state: &Path) -> Self {
        #[cfg(target_os = "linux")]
        {
            let source = _root.join("store-audit.c");
            let program = _root.join("store-audit");
            std::fs::write(&source, include_bytes!("../../fixture/store-audit.c")).unwrap();
            let output = std::process::Command::new("cc")
                .args(["-Wall", "-Wextra", "-Werror"])
                .arg(source)
                .arg("-o")
                .arg(&program)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "compile store observer: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            Self {
                program,
                state: _root
                    .canonicalize()
                    .unwrap()
                    .join(_state.file_name().unwrap()),
                log: _root.join("store-audit.log"),
            }
        }
        #[cfg(not(target_os = "linux"))]
        Self {}
    }

    pub fn wrap(&self, daemon: tokio::process::Command) -> tokio::process::Command {
        #[cfg(target_os = "linux")]
        {
            let daemon = daemon.as_std();
            let mut trace = tokio::process::Command::new(&self.program);
            trace
                .args([&self.state, &self.log])
                .arg(daemon.get_program())
                .args(daemon.get_args())
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .kill_on_drop(true);
            for (name, value) in daemon.get_envs() {
                match value {
                    Some(value) => trace.env(name, value),
                    None => trace.env_remove(name),
                };
            }
            trace
        }
        #[cfg(not(target_os = "linux"))]
        daemon
    }

    pub fn assert_owned(&self, _observations: &[serde_json::Value]) {
        #[cfg(target_os = "linux")]
        {
            let log = std::fs::read_to_string(&self.log).unwrap();
            assert!(
                log.lines().any(|row| row.starts_with("daemon ")),
                "store observer saw the daemon access the real Chat store"
            );
            for peer in _observations
                .iter()
                .filter(|row| matches!(row["role"].as_str(), Some("agent" | "plugin")))
            {
                let expected = format!("exec {}", peer["pid"].as_u64().unwrap());
                assert!(
                    log.lines().any(|row| row == expected),
                    "store observer traced the {}: {expected}",
                    peer["role"]
                );
            }
            let violations: Vec<_> = log.lines().filter(|row| row.starts_with("peer ")).collect();
            assert!(
                violations.is_empty(),
                "CD-OWN-STORE: a non-daemon process accessed Chat state: {violations:?}"
            );
        }
    }
}

pub struct ListenerAudit {
    #[cfg(unix)]
    library: PathBuf,
    #[cfg(unix)]
    log: PathBuf,
}
impl ListenerAudit {
    pub fn start(_root: &Path) -> Self {
        Self {
            #[cfg(unix)]
            library: build_native_fixture(
                _root,
                "listener",
                include_bytes!("../../fixture/listener.c"),
            ),
            #[cfg(unix)]
            log: _root.join("listener.log"),
        }
    }

    pub fn observe(&self, _daemon: &mut tokio::process::Command) {
        #[cfg(unix)]
        _daemon.env("CHAT_FIXTURE_LISTENER_AUDIT", &self.log);
        #[cfg(target_os = "macos")]
        _daemon.env("DYLD_INSERT_LIBRARIES", &self.library);
        #[cfg(all(unix, not(target_os = "macos")))]
        _daemon.env("LD_PRELOAD", &self.library);
    }

    pub fn observe_all(&self, daemon: &mut tokio::process::Command) {
        self.observe(daemon);
        #[cfg(unix)]
        daemon.env("CHAT_FIXTURE_AUDIT_LOCAL_LISTENERS", "1");
    }

    pub fn assert_never_listened(&self, _reason: &str) {
        #[cfg(unix)]
        match std::fs::read_to_string(&self.log) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            observation => panic!("{_reason}: {observation:?}"),
        }
    }
}

#[cfg(unix)]
pub fn ssh_account_state(home: &Path) -> PathBuf {
    home.join(".local/state/artifactize.chat")
}

/// Independent native oracle for the account profile before replacing login environment
/// variables in the SSH subprocess. Only reads the current token and its home name.
#[cfg(windows)]
fn windows_token_home() -> std::path::PathBuf {
    use std::{
        ffi::OsString,
        os::windows::{
            ffi::OsStringExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
    };
    use windows_sys::Win32::{
        Security::TOKEN_QUERY,
        System::Threading::{GetCurrentProcess, OpenProcessToken},
        UI::Shell::GetUserProfileDirectoryW,
    };
    let mut token = std::ptr::null_mut();
    // SAFETY: the pseudo-handle is our process's and token is live writable storage.
    assert_ne!(
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) },
        0
    );
    // SAFETY: a successful OpenProcessToken transfers ownership of the returned handle.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    // Also accommodates a long Windows profile path; the native API updates this capacity.
    let mut size = u16::MAX.into();
    let mut home = vec![0; size as usize];
    // SAFETY: token is live, and the initialized UTF-16 buffer has the specified capacity.
    assert_ne!(
        unsafe { GetUserProfileDirectoryW(token.as_raw_handle(), home.as_mut_ptr(), &mut size) },
        0
    );
    let end = home
        .iter()
        .position(|&ch| ch == 0)
        .expect("NUL-terminated profile name");
    OsString::from_wide(&home[..end]).into()
}

#[cfg(windows)]
pub fn install_remote_account(root: &Path, daemon: &Path) {
    std::fs::copy(
        daemon,
        root.join(executable_name("artifactize-chat-daemon")),
    )
    .unwrap();
}

#[cfg(windows)]
pub fn ssh_account_state(home: &Path) -> PathBuf {
    home.join("AppData/Local/artifactize.chat")
}
