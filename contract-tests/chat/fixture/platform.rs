//! Native fixture-only process facilities.
use std::{path::Path, process::Command};

#[cfg(unix)]
pub fn launch_environment(_command: &mut Command) {}
#[cfg(windows)]
pub fn launch_environment(command: &mut Command) {
    // Preserve Windows runtime paths, not the ACP agent's own variables or credentials.
    for key in ["SystemRoot", "WINDIR", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
}

pub enum SshAccount {
    Primary,
    Alternate,
}

#[cfg(unix)]
pub fn ssh_relay(account: SshAccount, arguments: &[std::ffi::OsString]) -> super::Result<()> {
    use std::os::unix::process::CommandExt;
    let root = std::path::PathBuf::from(
        std::env::var_os("CHAT_FIXTURE_SSH_ROOT").ok_or("Missing SSH fixture")?,
    );
    let library = root.join("account.so");
    let name = match account {
        SshAccount::Primary => "fixture-user",
        SshAccount::Alternate => "fixture-other",
    };
    // Only a program installed by this fixture may be run as the remote command.
    let executable = Path::new(&arguments[0]);
    if executable.file_name() != Some(executable.as_os_str()) {
        return Err("SSH must select an installed remote program".into());
    }
    let mut relay = Command::new(root.join(executable));
    relay
        .args(&arguments[1..])
        .env("CHAT_FIXTURE_ACCOUNT_NAME", name)
        .env("CHAT_FIXTURE_ACCOUNT_HOME", root.join(name));
    // Model the native account database supplied by the remote host, not client profile
    // variables. The real relay derives the profile, state and IPC endpoint on its own.
    #[cfg(target_os = "macos")]
    relay.env("DYLD_INSERT_LIBRARIES", library);
    #[cfg(not(target_os = "macos"))]
    relay.env("LD_PRELOAD", library);
    Err(relay.exec().into())
}

#[cfg(windows)]
pub fn ssh_relay(account: SshAccount, arguments: &[std::ffi::OsString]) -> super::Result<()> {
    let root = std::path::PathBuf::from(
        std::env::var_os("CHAT_FIXTURE_SSH_ROOT").ok_or("Missing SSH fixture")?,
    );
    let name = match account {
        SshAccount::Primary => "fixture-user",
        SshAccount::Alternate => "fixture-other",
    };
    let executable = Path::new(&arguments[0]);
    if executable.file_name() != Some(executable.as_os_str()) {
        return Err("SSH must select an installed remote program".into());
    }
    // Run the real fixed relay, inheriting SSH's streams. Its test-only OS boundary first
    // verifies its real token profile, then maps the authenticated fixture account to its own
    // home. No endpoint is passed; the relay resolves and authenticates the named pipe itself.
    let status = Command::new(root.join(executable).with_extension("exe"))
        .args(&arguments[1..])
        .env("CHAT_CONTRACT_REMOTE_HOME", root.join(name))
        .status()?;
    if !status.success() {
        return Err(format!("The real Windows relay returned {status}").into());
    }
    Ok(())
}

#[cfg(unix)]
pub fn probe(address: &Path) -> super::Result<()> {
    use std::{
        io::{self, Read},
        os::unix::net::UnixStream,
    };
    let mut socket = match UnixStream::connect(address) {
        Ok(socket) => socket,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    socket.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
    match socket.read(&mut [0u8]) {
        Ok(0) => Ok(()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe
            ) =>
        {
            Ok(())
        }
        _ => Err("another OS identity was not rejected at the socket".into()),
    }
}

#[cfg(windows)]
pub fn probe(_address: &Path) -> super::Result<()> {
    Err("The fixture has no secondary Windows token".into())
}

#[cfg(unix)]
pub fn retire_endpoint(address: &Path) {
    let _ = std::fs::remove_file(address);
    if let Some(parent) = address.parent() {
        let _ = std::fs::remove_dir(parent);
    }
}
#[cfg(windows)]
pub fn retire_endpoint(_address: &Path) {
    // The last handle closes the pipe; there is no filesystem entry to remove.
}
