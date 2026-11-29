//! Native fixture setup and independent filesystem observations.

use std::{fs, path::Path};

// Unix uses an execute mode bit; Windows reserves a suffix instead.
#[cfg(unix)]
pub fn executable(path: &Path) {
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt;

    // An ordinary executable readable by and writable only to its owner.
    const OWNER_EXECUTABLE: u32 = 0o700;
    fs::set_permissions(path, Permissions::from_mode(OWNER_EXECUTABLE)).unwrap();
}

// The fixture name already has the native executable suffix on Windows.
#[cfg(windows)]
pub fn executable(_: &Path) {}

// Unix inheritance of access is expressed with mode bits, not Windows ACEs.
#[cfg(unix)]
pub fn share(path: &Path) {
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt;

    // Intentionally give others access to expose an owner-only regression.
    const ALL_DIRECTORY_ACCESS: u32 = 0o777;
    const ALL_FILE_ACCESS: u32 = 0o666;
    let mode = if path.is_dir() {
        ALL_DIRECTORY_ACCESS
    } else {
        ALL_FILE_ACCESS
    };
    fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
}

// Windows uses inheritable access rules to expose a private-create regression.
#[cfg(windows)]
pub fn share(path: &Path) {
    use std::process::Command;

    // Use the well-known Everyone SID rather than its localized display name.
    let grant = if path.is_dir() {
        "*S-1-1-0:(OI)(CI)(RD,WD,AD,DC)"
    } else {
        "*S-1-1-0:(M)"
    };
    let output = Command::new(system_program("icacls.exe"))
        .arg(path)
        .args(["/grant", grant])
        .output()
        .expect("run Windows ACL fixture setup");
    assert!(output.status.success(), "icacls: {output:?}");
}

#[cfg(unix)]
pub fn share_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;

    // Shared with other users, while remaining executable by the test runner.
    const SHARED_EXECUTABLE: u32 = 0o777;
    fs::set_permissions(path, fs::Permissions::from_mode(SHARED_EXECUTABLE)).unwrap();
}

#[cfg(windows)]
pub fn share_executable(path: &Path) {
    share(path);
}

// Unix has group/other mode bits; independent Windows ACL checks are below.
#[cfg(unix)]
pub fn assert_owner_only(path: &Path) {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    // Ignore execute bits on files; they do not grant read or write access.
    const OTHER_FILE_ACCESS: u32 = 0o066;
    const OTHER_DIRECTORY_ACCESS: u32 = 0o077;
    const OWNER_FILE: u32 = 0o600;
    const OWNER_DIR: u32 = 0o700;
    let metadata = fs::symlink_metadata(path).unwrap();
    let parent = path.parent().expect("fixture is not a filesystem root");
    assert_eq!(
        metadata.uid(),
        fs::metadata(parent).unwrap().uid(),
        "{path:?}"
    );
    let (owner_access, other_access) = if metadata.is_dir() {
        (OWNER_DIR, OTHER_DIRECTORY_ACCESS)
    } else {
        (OWNER_FILE, OTHER_FILE_ACCESS)
    };
    let mode = metadata.permissions().mode();
    assert_eq!(mode & owner_access, owner_access, "{path:?}");
    assert_eq!(mode & other_access, 0, "{path:?}");
}

// Windows permissions are access rules, not mode bits; inspect the ACL independently of Base.
#[cfg(windows)]
pub fn assert_owner_only(path: &Path) {
    use std::process::Command;

    let output = Command::new(system_program("WindowsPowerShell/v1.0/powershell.exe"))
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
        .arg(
            r#"
$ErrorActionPreference = 'Stop'
$sidType = [Security.Principal.SecurityIdentifier]
$user = [Security.Principal.WindowsIdentity]::GetCurrent().User
$acl = Get-Acl -LiteralPath $env:BASE_CONTRACT_ACL_PATH
# Default ownership may be administrative on an elevated token; check access grants.
$other = $acl.GetAccessRules($true, $true, $sidType) | Where-Object {
    $rights = [Security.AccessControl.FileSystemRights]::ReadData -bor
        [Security.AccessControl.FileSystemRights]::WriteData -bor
        [Security.AccessControl.FileSystemRights]::AppendData -bor
        [Security.AccessControl.FileSystemRights]::Delete -bor
        [Security.AccessControl.FileSystemRights]::DeleteSubdirectoriesAndFiles -bor
        [Security.AccessControl.FileSystemRights]::ChangePermissions -bor
        [Security.AccessControl.FileSystemRights]::TakeOwnership
    $_.AccessControlType -eq 'Allow' -and $_.IdentityReference -ne $user -and ($_.FileSystemRights -band $rights)
}
if ($other) { throw 'Non-owner allow rule on a private path' }
"#,
        )
        .env("BASE_CONTRACT_ACL_PATH", path)
        .output()
        .expect("read native Windows ACL");
    assert!(output.status.success(), "{path:?}: {output:?}");
}

// Unix can always create a directory alias without special privileges.
#[cfg(unix)]
pub fn directory_alias(path: &Path, alias: &Path) -> std::path::PathBuf {
    std::os::unix::fs::symlink(path, alias).unwrap();
    alias.to_owned()
}

// Unix can create a symbolic file alias without extra privileges.
#[cfg(unix)]
pub fn file_alias(target: &Path, link: &Path) -> std::path::PathBuf {
    std::os::unix::fs::symlink(target, link).unwrap();
    link.to_owned()
}

// Windows hard links share an identity but are not alternate spellings of one pathname.
// A junction provides a true alternate pathname without requiring symlink privileges.
#[cfg(windows)]
pub fn file_alias(target: &Path, link: &Path) -> std::path::PathBuf {
    let directory = directory_alias(target.parent().unwrap(), link);
    let name = target.file_name().unwrap().to_str().unwrap();
    let alternate_case = directory.join(name.to_ascii_uppercase());
    if alternate_case.is_file() {
        alternate_case
    } else {
        // A directory may opt into case-sensitive file names.
        directory.join(name)
    }
}

// Native symlinks exercise alias normalization on Unix.
#[cfg(unix)]
pub use directory_alias as native_alias;

// A Windows junction requires no symlink privilege and can spell a path outside a workspace
// that actually enters it. Both names come from the owned test fixture.
#[cfg(windows)]
pub fn directory_alias(path: &Path, alias: &Path) -> std::path::PathBuf {
    use std::os::windows::process::CommandExt;
    // Keep paths out of shell syntax. A quoted env expansion is data even if the native
    // temp path contains &, %, spaces, or parentheses. Windows filenames cannot contain quotes.
    let output = std::process::Command::new(system_program("cmd.exe"))
        .env("BASE_CONTRACT_LINK", alias)
        .env("BASE_CONTRACT_LINK_TARGET", path)
        .raw_arg(
            r#"/d /v:off /s /c "mklink /j "%BASE_CONTRACT_LINK%" "%BASE_CONTRACT_LINK_TARGET%"""#,
        )
        .output()
        .expect("create the Windows junction fixture");
    assert!(output.status.success(), "mklink: {output:?}");
    alias.to_owned()
}

// Windows' ordinary and verbatim spellings name the same existing directory.
#[cfg(windows)]
pub fn native_alias(path: &Path, alias: &Path) -> std::path::PathBuf {
    let verbatim = fs::canonicalize(path).unwrap();
    if verbatim.as_os_str() != path.as_os_str() {
        verbatim
    } else {
        directory_alias(path, alias)
    }
}

// Resolve declared native fixture utilities in the Windows system directory, never PATH.
#[cfg(windows)]
fn system_program(name: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("Windows system directory"))
        .join("System32")
        .join(name)
}

/// For fresh private creation, remove the runner's umask in a disposable Unix process.
/// The shell is the Unix standard program and receives the test name as an argument.
#[cfg(unix)]
pub fn privacy_process() -> std::process::Command {
    let mut command = std::process::Command::new("/bin/sh");
    command
        .args(["-c", "umask 000; exec \"$@\"", "base-privacy"])
        .arg(std::env::current_exe().unwrap());
    command
}

// Windows has no umask; the fixture gives its parent an inheritable ACL instead.
#[cfg(windows)]
pub fn privacy_process() -> std::process::Command {
    std::process::Command::new(std::env::current_exe().unwrap())
}

/// Install the actual test binary as a nonstandard native program, with a neighboring
/// `.exe` decoy as well as a same-name decoy in the child's search environment.
pub fn launch_program(bin: &Path, decoy: &Path) -> (String, std::path::PathBuf) {
    let name = "contract-child.native";
    let selected = bin.join(name);
    fs::copy(env!("CARGO_BIN_EXE_base-fixture-child"), &selected).unwrap();
    executable(&selected);
    for path in [bin.join(format!("{name}.exe")), decoy.join(name)] {
        fs::write(&path, b"not the resolved program").unwrap();
        executable(&path);
    }
    (name.to_owned(), selected)
}

/// Install actual copies of a test-owned executable, including explicit executable names
/// on Windows. A provider that launches one leaves a marker next to it.
pub fn agent_shims(directory: &Path, names: &[&str]) {
    for name in names {
        let path = directory.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        fs::copy(env!("CARGO_BIN_EXE_base-fixture-agent"), &path).unwrap();
        executable(&path);
    }
}

// No inherited variables are needed for native socket initialization on Unix.
#[cfg(unix)]
pub fn socket_environment(_: &mut std::process::Command) {}

// Winsock locates its system provider DLLs through SystemRoot, even for a loopback socket.
#[cfg(windows)]
pub fn socket_environment(command: &mut std::process::Command) {
    let root = std::env::var_os("SystemRoot").expect("Windows system directory");
    command.env("SystemRoot", root);
}

// Give process discovery a test-owned user installation in addition to PATH.
#[cfg(unix)]
pub fn user_environment(command: &mut std::process::Command, home: &Path) {
    command.env("HOME", home);
}

#[cfg(windows)]
pub fn user_environment(command: &mut std::process::Command, home: &Path) {
    command.env("USERPROFILE", home);
}

// Unix sticky directories allow untrusted create, but deny replacing another user's entry.
#[cfg(unix)]
pub fn share_scratch(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o1777)).unwrap();
}

// Windows accepts writable scratch parents by denying delete sharing at native creation.
#[cfg(windows)]
pub use share as share_scratch;

// Unix cannot pin the pathname against a user with write permission on a non-sticky parent.
#[cfg(unix)]
pub fn assert_scratch_is_not_replaceable(parent: &Path) {
    use artifactize_foundation::platform::private::private_tempdir_in;
    let result = private_tempdir_in("protected-", parent);
    assert!(matches!(result, Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied));
    assert_eq!(fs::read_dir(parent).unwrap().count(), 0);
}

// Windows deny-delete sharing applies even to an owner who could otherwise rename it.
#[cfg(windows)]
pub fn assert_scratch_is_not_replaceable(parent: &Path) {
    let lease = super::temp_in(parent);
    let name = lease.path().to_owned();
    let sibling = parent.with_extension("old");
    assert!(fs::rename(parent, &sibling).is_err());
    assert!(fs::rename(&name, parent.join("replaced")).is_err());
    fs::write(name.join("record"), "protected output").unwrap();
    lease.close().unwrap();
    assert!(!name.exists());
}
