//! Native setup shared by the contract scenarios.
use std::{
    path::{Path, PathBuf},
    process::Command,
};

pub fn executable_name(stem: &str) -> String {
    format!("{stem}{}", std::env::consts::EXE_SUFFIX)
}

pub fn redirect_temporary_directory(child: &mut Command, directory: &Path) {
    #[cfg(unix)]
    child.env("TMPDIR", directory);
    #[cfg(windows)]
    child.env("TMP", directory).env("TEMP", directory);
}

// A Unix process cannot start the fixture without the executable bit.
#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

// The two platforms declare the same shim via different native file formats.
#[cfg(unix)]
pub fn write_node_shim(directory: &Path) -> PathBuf {
    let wrapper = directory.join("agent-wrapper");
    std::fs::write(
        &wrapper,
        "#!/bin/sh\nexec \"$FIXTURE_INTERPRETER\" \"$FIXTURE_ENTRY\" \"$@\"\n",
    )
    .unwrap();
    make_executable(&wrapper);
    wrapper
}

// The Windows shim declares its interpreter and entry point with batch syntax.
#[cfg(windows)]
pub fn write_node_shim(directory: &Path) -> PathBuf {
    let wrapper = directory.join("agent-wrapper.cmd");
    std::fs::write(
        &wrapper,
        "@echo off\r\n@\"%FIXTURE_INTERPRETER%\" \"%FIXTURE_ENTRY%\" %*\r\n",
    )
    .unwrap();
    wrapper
}

// Windows npm emits a batch shim in node_modules/.bin, not a symlink to the entry.
#[cfg(windows)]
pub fn write_npm_shim(bin: &Path, name: &str) -> PathBuf {
    let shim = bin.join(format!("{name}.cmd"));
    std::fs::write(&shim, include_str!("../../fixture/npm-agent.cmd")).unwrap();
    shim
}

// Unix npm links .bin to the executable with a shebang; the fixture also works on
// filesystems without symlink support by using the equivalent standard shell shim.
#[cfg(unix)]
pub fn write_npm_shim(bin: &Path, name: &str) -> PathBuf {
    let shim = bin.join(name);
    std::fs::write(
        &shim,
        "#!/bin/sh\nbasedir=$(dirname \"$0\")\nexec node \"$basedir/../agent/agent.mjs\" \"$@\"\n",
    )
    .unwrap();
    make_executable(&shim);
    shim
}

/// Use fixture-owned installation paths even when the toolchain came from an nvm checkout.
pub fn install_node(source: &Path, root: &Path) -> PathBuf {
    let bin = root.join("fixture-node");
    std::fs::create_dir(&bin).unwrap();
    let runtime = bin.join(executable_name("node"));
    std::fs::copy(source, &runtime).unwrap();
    #[cfg(unix)]
    make_executable(&runtime);
    runtime
}

pub fn python_runtime() -> String {
    #[cfg(unix)]
    let name = "python3";
    #[cfg(windows)]
    let name = "python";
    let output = Command::new(name)
        .args(["-I", "-c", "import sys; print(sys.executable)"])
        .output()
        .expect("Python, declared by the platform test toolchain");
    assert!(output.status.success(), "Python test prerequisite");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// Windows can require privileges to create file symlinks; the portable case uses a real copy.
#[cfg(unix)]
pub fn link_runtime(source: &Path, destination: &Path) {
    std::os::unix::fs::symlink(source, destination).unwrap();
}
