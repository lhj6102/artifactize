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
        "*S-1-1-0:(OI)(CI)(M)"
    } else {
        "*S-1-1-0:(M)"
    };
    let output = Command::new("icacls.exe")
        .arg(path)
        .args(["/grant", grant])
        .output()
        .expect("run Windows ACL fixture setup");
    assert!(output.status.success(), "icacls: {output:?}");
}

// Unix has group/other mode bits; independent Windows ACL checks are below.
#[cfg(unix)]
pub fn assert_owner_only(path: &Path) {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    // Ignore file type and set-id bits, and require exactly rw or rwx for the owner.
    const MODE_BITS: u32 = 0o777;
    const OWNER_FILE: u32 = 0o600;
    const OWNER_DIR: u32 = 0o700;
    let metadata = fs::symlink_metadata(path).unwrap();
    let parent = path.parent().expect("fixture is not a filesystem root");
    assert_eq!(
        metadata.uid(),
        fs::metadata(parent).unwrap().uid(),
        "{path:?}"
    );
    let owner_mode = if metadata.is_dir() {
        OWNER_DIR
    } else {
        OWNER_FILE
    };
    assert_eq!(
        metadata.permissions().mode() & MODE_BITS,
        owner_mode,
        "{path:?}"
    );
}

// Windows permissions are access rules, not mode bits; inspect the ACL independently of Base.
#[cfg(windows)]
pub fn assert_owner_only(path: &Path) {
    use std::process::Command;

    let output = Command::new("powershell.exe")
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
        .arg(
            r#"
$ErrorActionPreference = 'Stop'
$sidType = [Security.Principal.SecurityIdentifier]
$user = [Security.Principal.WindowsIdentity]::GetCurrent().User
$acl = Get-Acl -LiteralPath $env:BASE_CONTRACT_ACL_PATH
# Default ownership may be administrative on an elevated token; check access grants.
$other = $acl.GetAccessRules($true, $true, $sidType) | Where-Object {
    $_.AccessControlType -eq 'Allow' -and $_.IdentityReference -ne $user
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

// Windows symlink creation can require elevation. Native verbatim spelling needs no privilege.
#[cfg(windows)]
pub fn directory_alias(path: &Path, _: &Path) -> std::path::PathBuf {
    fs::canonicalize(path).unwrap()
}

/// Provider model discovery must leave these fixture commands untouched.
#[cfg(unix)] // Unix invokes a shebang, not `.cmd`.
pub fn agent_shims(directory: &Path, names: &[&str]) {
    for name in names {
        let path = directory.join(name);
        fs::write(&path, "#!/bin/sh\n: > \"${0%/*}/agent-invoked\"\n").unwrap();
        executable(&path);
    }
}

/// Provider model discovery must leave these fixture commands untouched.
#[cfg(windows)] // A batch command on PATH avoids relying on installed agent executables.
pub fn agent_shims(directory: &Path, names: &[&str]) {
    for name in names {
        let path = directory.join(name).with_extension("cmd");
        fs::write(path, "@type nul > \"%~dp0agent-invoked\"\r\n").unwrap();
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
