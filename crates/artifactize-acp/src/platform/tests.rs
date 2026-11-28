//! Portable fixtures for trust and catalog unit tests.
use std::path::{Path, PathBuf};
pub fn tempdir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

pub fn executable_named(directory: &Path, name: &str) -> PathBuf {
    let mut name = name.to_owned();
    name.push_str(std::env::consts::EXE_SUFFIX);
    directory.join(name)
}
#[cfg(unix)]
pub fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}
#[cfg(windows)]
pub fn make_executable(_path: &Path) {}

pub fn git(path: &Path, arguments: &[&str]) {
    assert!(
        std::process::Command::new("git")
            .current_dir(path)
            .args(arguments)
            .status()
            .unwrap()
            .success()
    );
}
