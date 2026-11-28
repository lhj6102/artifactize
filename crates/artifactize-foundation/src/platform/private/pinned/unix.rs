use super::{File, OsStr, PinnedFile, check_file, io};
use crate::platform::private::restrict_file;
use rustix::fs::{AtFlags, Mode, OFlags, mkdirat, openat, renameat, unlinkat};

// New directories/files start with no public grants. The mode is restored on the opened
// object after create so a restrictive umask cannot keep the owner out of a private file.
const PRIVATE_DIR: Mode = Mode::RWXU;
const PRIVATE_FILE: Mode = Mode::RUSR.union(Mode::WUSR);

pub(super) fn child(parent: &File, name: &OsStr, create: bool) -> io::Result<File> {
    if create {
        match mkdirat(parent, name, PRIVATE_DIR) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?
    .into())
}

pub(super) fn file(parent: &File, name: &OsStr, mode: PinnedFile) -> io::Result<File> {
    let access = match mode {
        PinnedFile::Read => OFlags::RDONLY,
        PinnedFile::Write | PinnedFile::OpenOrCreate | PinnedFile::Create | PinnedFile::Lease => {
            OFlags::RDWR
        }
    } | OFlags::CLOEXEC
        | OFlags::NOFOLLOW
        | OFlags::NONBLOCK;
    let file = match mode {
        PinnedFile::OpenOrCreate | PinnedFile::Create | PinnedFile::Lease => {
            match openat(
                parent,
                name,
                access | OFlags::CREATE | OFlags::EXCL,
                PRIVATE_FILE,
            ) {
                Ok(fd) => {
                    let file: File = fd.into();
                    restrict_file(&file)?;
                    return Ok(file);
                }
                Err(rustix::io::Errno::EXIST)
                    if matches!(mode, PinnedFile::OpenOrCreate | PinnedFile::Lease) => {}
                Err(error) => return Err(error.into()),
            }
            openat(parent, name, access, Mode::empty())?
        }
        _ => openat(parent, name, access, Mode::empty())?,
    };
    Ok(file.into())
}

pub(super) fn workspace_file(parent: &File, name: &OsStr) -> io::Result<File> {
    // Apply the ordinary workspace umask, not the storage's owner-only policy.
    let flags =
        OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let mode = Mode::RUSR | Mode::WUSR | Mode::RGRP | Mode::WGRP | Mode::ROTH | Mode::WOTH;
    Ok(openat(parent, name, flags, mode)?.into())
}

pub(super) fn single_link(file: &File) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    Ok(file.metadata()?.nlink() == 1)
}

pub(super) fn replace(parent: &File, _: &File, source: &OsStr, target: &OsStr) -> io::Result<()> {
    renameat(parent, source, parent, target)?;
    Ok(())
}

pub(super) fn remove(parent: &File, name: &OsStr) -> io::Result<()> {
    check_file(&file(parent, name, PinnedFile::Read)?)?;
    unlinkat(parent, name, AtFlags::empty())?;
    Ok(())
}

pub(super) fn sync(parent: &File) -> io::Result<()> {
    parent.sync_all()
}
