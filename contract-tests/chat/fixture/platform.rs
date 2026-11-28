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

#[cfg(unix)]
pub fn connect(address: &Path) -> std::io::Result<impl std::io::Read + std::io::Write> {
    std::os::unix::net::UnixStream::connect(address)
}
#[cfg(windows)]
pub fn connect(address: &Path) -> std::io::Result<impl std::io::Read + std::io::Write> {
    std::fs::File::options()
        .read(true)
        .write(true)
        .open(address)
}

#[cfg(unix)]
pub fn probe(address: &Path) -> super::Result<()> {
    use serde_json::json;
    use std::{
        io::{self, Read},
        os::unix::net::UnixStream,
    };
    let mut socket = UnixStream::connect(address)?;
    socket.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
    let _ = super::send_frame(&mut socket, &json!({"minimum":1,"maximum":1}));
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

/// A server installed next to its resources must see that installation when re-launching
/// itself. Check before answering initialize, as the Artifactize MCP server does.
pub fn initialize_installed_plugin() -> super::Result<std::path::PathBuf> {
    let executable = std::env::current_exe()?.canonicalize()?;
    let resource = executable.with_file_name("mcp-adjacent-resource");
    let outcome = super::Process(
        Command::new(&executable)
            .arg("self-probe")
            .arg(resource)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?,
    )
    .0
    .wait()?;
    if !outcome.success() {
        return Err("MCP server could not start a worker from its installed executable".into());
    }
    Ok(executable)
}

pub fn self_probe(resource: &Path) -> super::Result<()> {
    if std::fs::read_to_string(resource)? != "resource next to the installed executable" {
        return Err("MCP server worker did not find its installed resource".into());
    }
    Ok(())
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
