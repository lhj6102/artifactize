use std::{fs::File, io, os::unix::fs::MetadataExt};

pub(super) use verify as verify_program;

pub(super) fn verify(directory: &File) -> io::Result<()> {
    let metadata = directory.metadata()?;
    // SAFETY: geteuid takes no arguments and returns this process's current OS identity.
    let owner = unsafe { libc::geteuid() };
    // A system-root or current-user owned sticky directory (e.g. the system temporary
    // directory) also prevents other users renaming an entry owned by either trusted UID.
    const ROOT_USER: u32 = 0;
    const SHARED_WRITE: u32 = 0o022;
    const STICKY: u32 = 0o1000;
    if ![owner, ROOT_USER].contains(&metadata.uid())
        || metadata.mode() & SHARED_WRITE != 0
            && !(metadata.is_dir() && metadata.mode() & STICKY != 0)
        || !protected_filesystem(directory)?
    {
        return Err(super::unprotected());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn protected_filesystem(directory: &File) -> io::Result<bool> {
    use std::{mem::MaybeUninit, os::fd::AsRawFd};
    let mut fs = MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: the live descriptor and initialized output on success match the fstatfs ABI.
    let fs = unsafe {
        if libc::fstatfs(directory.as_raw_fd(), fs.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        fs.assume_init()
    };
    // A user-controlled virtual filesystem can supply forged ownership metadata.
    Ok(fs.f_type != libc::FUSE_SUPER_MAGIC && fs.f_type != libc::PROC_SUPER_MAGIC)
}

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos::protected_filesystem;
