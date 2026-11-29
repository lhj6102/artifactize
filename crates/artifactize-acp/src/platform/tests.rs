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

pub fn current_executable() -> PathBuf {
    std::env::current_exe().unwrap()
}

// A Unix interpreter script is needed by the verified-launch test that replaces it on disk.
#[cfg(unix)]
pub fn write_shell_fixture(path: &Path, text: &str) {
    std::fs::write(path, format!("#!/bin/sh\nprintf '%s' '{text}'\n")).unwrap();
    make_executable(path);
}

#[cfg(unix)]
pub fn link_file(source: &Path, link: &Path) {
    std::os::unix::fs::symlink(source, link).unwrap();
}

#[cfg(unix)]
pub fn write_environment_shim(path: &Path) {
    std::fs::write(
        path,
        "#!/bin/sh\nexec \"$TEST_PROGRAM\" \"$TEST_ENTRY\" \"$@\"\n",
    )
    .unwrap();
    make_executable(path);
}

#[cfg(unix)]
pub fn non_unicode_path() -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::OsStr::from_bytes(b"notes-\xff").into()
}

#[cfg(windows)]
pub fn non_unicode_path() -> PathBuf {
    use std::os::windows::ffi::OsStringExt;
    let native: Vec<_> = "notes-".encode_utf16().chain([0xd800]).collect();
    std::ffi::OsString::from_wide(&native).into()
}

#[cfg(unix)]
pub fn sign_in_output(text: &str) -> Vec<u8> {
    text.as_bytes().to_owned()
}

#[cfg(windows)]
pub fn sign_in_output(text: &str) -> Vec<u8> {
    std::iter::once(0xfeff)
        .chain(text.replace('\n', "\r\n").encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect()
}

#[test]
fn staged_search_paths_keep_native_names() {
    let entries = [PathBuf::from("first lib"), non_unicode_path()];
    let encoded = crate::platform::paths::join_search_path(&entries).unwrap();
    assert_eq!(std::env::split_paths(&encoded).collect::<Vec<_>>(), entries);
}

#[test]
fn staged_name_fingerprints_do_not_collapse_invalid_native_text() {
    let bytes = crate::platform::paths::fingerprint_bytes;
    let native = non_unicode_path();
    assert_ne!(bytes(&native), bytes(Path::new("notes-\u{fffd}")));
}
