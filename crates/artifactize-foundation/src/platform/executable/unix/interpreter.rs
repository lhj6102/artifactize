//! Resolve interpreter names only through directories other OS users cannot replace.

use std::{
    collections::VecDeque,
    ffi::OsString,
    fs::{self, File},
    io,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

/// Matches Linux's cap for symlink resolution (and bounds a cycle on other Unix hosts).
const MAX_LINKS: usize = 40;

pub(super) fn trusted(path: &Path) -> io::Result<(PathBuf, File)> {
    if !path.is_absolute() {
        return Err(unprotected());
    }
    let root = Path::new("/");
    check(&super::open_verified_directory(root)?)?;
    let mut prefix = root.to_owned();
    let mut pending = components(path);
    let mut links = 0;
    while let Some(component) = pending.pop_front() {
        match component.as_encoded_bytes() {
            b"/" => {
                prefix = root.to_owned();
            }
            b".." => {
                prefix.pop();
            }
            _ => {
                let next = prefix.join(&component);
                // Every directory in prefix is already protected; only its trusted
                // owner (this user or the system) can replace this path component.
                if fs::symlink_metadata(&next)?.is_symlink() {
                    links += 1;
                    if links > MAX_LINKS {
                        return Err(unprotected());
                    }
                    for component in components(&fs::read_link(next)?).into_iter().rev() {
                        pending.push_front(component);
                    }
                } else if pending.is_empty() {
                    let file = super::open_verified_executable(&next)?;
                    check(&file)?;
                    return Ok((next, file));
                } else {
                    check(&super::open_verified_directory(&next)?)?;
                    prefix = next;
                }
            }
        }
    }
    Err(unprotected())
}

fn components(path: &Path) -> VecDeque<OsString> {
    path.components()
        .filter(|component| *component != Component::CurDir)
        .map(|component| component.as_os_str().to_owned())
        .collect()
}

pub(super) fn check(file: &File) -> io::Result<()> {
    let metadata = file.metadata()?;
    let user = rustix::process::geteuid().as_raw();
    // Group or other users must not change an image or replace an ancestor. The
    // current UID and system-owned paths are inside the OS-user trust boundary.
    const SHARED_WRITE: u32 = 0o022;
    const ROOT_USER: u32 = 0;
    if ![user, ROOT_USER].contains(&metadata.uid()) || metadata.mode() & SHARED_WRITE != 0 {
        return Err(unprotected());
    }
    #[cfg(target_os = "macos")]
    if !crate::platform::private::macos::has_no_grants(file)? {
        return Err(unprotected());
    }
    Ok(())
}

fn unprotected() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "verified executable requires an interpreter protected from other users",
    )
}

#[cfg(target_os = "linux")]
mod elf;
#[cfg(target_os = "linux")]
pub(super) use elf::validate as validate_native;

#[cfg(not(target_os = "linux"))]
pub(super) fn validate_native(_file: &File) -> io::Result<()> {
    // Darwin's native image activator owns dyld selection. Unlike Linux it provides
    // no user-configurable binfmt interpreter lookup for otherwise unrecognized images.
    Ok(())
}
