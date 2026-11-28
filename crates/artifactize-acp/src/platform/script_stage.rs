//! Retain the exact tree the interpreter loads, including lazy imports and native assets.

use std::{
    collections::BTreeMap,
    fs::File,
    io,
    path::{Path, PathBuf},
};

use super::{PrivateTempDir, files, image};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
use linux as os;
#[cfg(target_os = "macos")]
use macos as os;
#[cfg(windows)]
use windows as os;

#[derive(Clone, Copy)]
enum Entry {
    Directory,
    File {
        sha256: [u8; 32],
        len: u64,
        executable: bool,
    },
}

/// The draft can be written but is never passed to an interpreter.
pub(crate) struct Draft {
    entries: BTreeMap<PathBuf, Entry>,
    directory: PrivateTempDir,
}

impl Draft {
    pub fn new(cwd: &Path) -> Result<Self, String> {
        let directory = crate::workspace::isolated_probe("artifactize-acp-script-", Some(cwd))
            .map_err(|error| error.to_string())?;
        Ok(Self {
            entries: BTreeMap::new(),
            directory,
        })
    }

    pub fn directory(&mut self, target: &Path) -> io::Result<()> {
        if !self.entries.contains_key(target) {
            super::create_private_dir_all(&self.directory.path().join(target))?;
            self.entries.extend(
                target
                    .ancestors()
                    .filter(|path| !path.as_os_str().is_empty())
                    .map(|path| (path.to_owned(), Entry::Directory)),
            );
        }
        Ok(())
    }

    pub fn create(&mut self, target: &Path, executable: bool) -> io::Result<File> {
        self.directory(target.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        let output = super::private::create_private_file(&self.directory.path().join(target))?;
        image::set_executable(&output, executable)?;
        Ok(output)
    }

    pub fn record(&mut self, target: &Path, sha256: [u8; 32], len: u64, executable: bool) {
        self.entries.insert(
            target.to_owned(),
            Entry::File {
                sha256,
                len,
                executable,
            },
        );
    }

    pub fn seal(self) -> io::Result<Stage> {
        let sealed = os::Sealed::new(self.directory, &self.entries)?;
        let root = sealed.root()?;
        let mut current = self.entries.len();
        verify_tree(&root, &mut current, Path::new(""), &self.entries)?;
        if current != 0 || !sealed.is_current()? {
            return Err(changed());
        }
        Ok(Stage {
            sealed,
            entries: self.entries,
        })
    }
}

pub(crate) struct Stage {
    sealed: os::Sealed,
    entries: BTreeMap<PathBuf, Entry>,
}

impl Stage {
    pub fn path(&self) -> &Path {
        self.sealed.path()
    }

    pub fn verify(&self) -> io::Result<()> {
        if !self.sealed.is_current()? {
            return Err(changed());
        }
        // The detached Linux mount cannot gain writes and has no name to substitute. On the
        // named platforms also attest the sealed tree at the live interpreter's path.
        if os::RECHECK_CONTENTS {
            let root = self.sealed.root()?;
            let mut expected = self.entries.len();
            verify_tree(&root, &mut expected, Path::new(""), &self.entries)?;
            if expected != 0 {
                return Err(changed());
            }
        }
        Ok(())
    }
}

fn verify_tree(
    directory: &File,
    remaining: &mut usize,
    parent: &Path,
    entries: &BTreeMap<PathBuf, Entry>,
) -> io::Result<()> {
    for item in files::read_dir(directory)? {
        let item = item?;
        let name = files::EntryName::new(&item.file_name()).ok_or_else(changed)?;
        let mut file = files::open_entry(directory, &name)?;
        let metadata = file.metadata()?;
        let path = parent.join(item.file_name());
        match entries.get(&path) {
            Some(Entry::Directory) if metadata.is_dir() => {
                verify_tree(&file, remaining, &path, entries)?
            }
            Some(Entry::File {
                sha256,
                len,
                executable,
            }) if metadata.is_file() => {
                if metadata.len() != *len || image::executable(&file)? != *executable {
                    return Err(changed());
                }
                let hash = artifactize_foundation::platform::executable::hash(&mut file)?;
                if hash != crate::trust::hex_digest(sha256) {
                    return Err(changed());
                }
            }
            _ => return Err(changed()),
        }
        *remaining = remaining.checked_sub(1).ok_or_else(changed)?;
    }
    Ok(())
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "ACP script snapshot changed",
    )
}
