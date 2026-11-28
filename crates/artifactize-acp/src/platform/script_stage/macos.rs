//! Freeze files and directory entries using the filesystem's immutable flag.
use std::{
    collections::BTreeMap,
    fs::File,
    io,
    os::{fd::AsRawFd, macos::fs::MetadataExt},
    path::{Path, PathBuf},
};

use super::{Entry, PrivateTempDir, changed};

pub(super) const RECHECK_CONTENTS: bool = true;

pub(super) struct Sealed {
    guards: Vec<Guard>,
    directory: PrivateTempDir,
}

impl Sealed {
    pub(super) fn new(
        directory: PrivateTempDir,
        entries: &BTreeMap<PathBuf, Entry>,
    ) -> io::Result<Self> {
        let mut sealed = Self {
            guards: Vec::new(),
            directory,
        };
        // Freeze directories from the root down before opening their contents. Mutation of a
        // file already open for writing is also refused after the flag is applied to its inode.
        sealed.pin(Path::new(""), Entry::Directory)?;
        for (path, entry) in entries {
            sealed.pin(path, *entry)?;
        }
        Ok(sealed)
    }

    fn pin(&mut self, relative: &Path, entry: Entry) -> io::Result<()> {
        let path = self.directory.path().join(relative);
        let file = match entry {
            Entry::Directory => super::super::open_verified_worktree(&path)?,
            Entry::File { .. } => super::super::open_verified_executable(&path)?,
        };
        let flags = file.metadata()?.st_flags();
        set_flags(&file, flags | libc::UF_IMMUTABLE)?;
        self.guards.push(Guard {
            file,
            path,
            entry,
            flags,
        });
        Ok(())
    }

    pub(super) fn path(&self) -> &Path {
        self.directory.path()
    }

    pub(super) fn root(&self) -> io::Result<File> {
        super::super::open_verified_worktree(self.path())
    }

    pub(super) fn is_current(&self) -> io::Result<bool> {
        for guard in &self.guards {
            let matches = match guard.entry {
                Entry::Directory => super::super::same_directory(&guard.file, &guard.path)?,
                Entry::File { .. } => super::super::same_file(&guard.file, &guard.path)?,
            };
            if !matches || guard.file.metadata()?.st_flags() & libc::UF_IMMUTABLE == 0 {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

struct Guard {
    file: File,
    path: PathBuf,
    entry: Entry,
    flags: u32,
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = set_flags(&self.file, self.flags);
    }
}

fn set_flags(file: &File, flags: u32) -> io::Result<()> {
    // SAFETY: the open file descriptor stays alive for fchflags; no pointers are passed.
    if unsafe { libc::fchflags(file.as_raw_fd(), flags) } != 0 {
        Err(io::Error::last_os_error())
    } else if file.metadata()?.st_flags() != flags {
        Err(changed())
    } else {
        Ok(())
    }
}
