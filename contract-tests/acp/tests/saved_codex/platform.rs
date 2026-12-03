//! The native control socket needs a short pathname, including on macOS where TMPDIR is nested.

#[cfg(unix)]
pub(super) fn root() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("afz-codex-")
        .tempdir_in(std::fs::canonicalize("/tmp").unwrap())
        .unwrap()
}

#[cfg(windows)]
pub(super) fn root() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("afz-").tempdir().unwrap()
}
