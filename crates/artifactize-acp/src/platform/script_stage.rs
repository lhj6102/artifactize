//! Retain the exact tree the interpreter loads, including lazy imports and native assets.

use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use sha2::{Digest, Sha256};

use super::{PrivateTempDir, files, image, private};

#[derive(Clone, Copy)]
enum Entry {
    Directory,
    File {
        sha256: [u8; 32],
        len: u64,
        executable: bool,
    },
}

/// Assemble a private copy before publishing any of its paths to the interpreter.
pub(crate) struct Draft {
    entries: BTreeMap<PathBuf, Entry>,
    directory: PrivateTempDir,
}

impl Draft {
    pub fn new(workspace: &Path) -> Result<Self, String> {
        let directory = super::script_directory(workspace).map_err(|error| error.to_string())?;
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

    pub fn finish(mut self) -> io::Result<Stage> {
        const CATALOG: &str = ".acp-content.json";
        let manifest = Path::new(CATALOG);
        if self.entries.contains_key(manifest) {
            return Err(io::Error::other(
                "ACP package occupies the snapshot catalog path",
            ));
        }
        let files = self
            .entries
            .iter()
            .filter_map(|(path, entry)| match entry {
                Entry::Directory => None,
                Entry::File { sha256, .. } => {
                    Some((super::path_text(path), crate::trust::hex_digest(sha256)))
                }
            })
            .collect::<Vec<_>>();
        let bytes = serde_json::to_vec(&files).map_err(io::Error::other)?;
        let sha256: [u8; 32] = Sha256::digest(&bytes).into();
        self.create(manifest, false)?.write_all(&bytes)?;
        self.record(manifest, sha256, bytes.len() as u64, false);
        let catalog = Catalog {
            path: self.directory.path().join(manifest),
            digest: crate::trust::hex_digest(&sha256),
        };
        let root = private::PinnedDir::open(self.directory.path())?;
        Ok(Stage {
            root,
            directory: self.directory,
            entries: self.entries,
            catalog,
        })
    }
}

/// The lease owns the pathname passed to the interpreter, with no additional OS privileges or
/// locks. An OS user other than the owner cannot replace the private tree. Reattesting both
/// names and contents detects changes to the copy independently of changes to the sources.
pub(crate) struct Stage {
    root: private::PinnedDir,
    directory: PrivateTempDir,
    entries: BTreeMap<PathBuf, Entry>,
    catalog: Catalog,
}

#[derive(Clone)]
pub(crate) struct Catalog {
    pub path: PathBuf,
    pub digest: String,
}

impl Stage {
    pub fn path(&self) -> &Path {
        self.directory.path()
    }

    pub(crate) fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    pub async fn verify_async(stage: &Arc<Self>) -> io::Result<()> {
        let stage = stage.clone();
        crate::task::blocking(move || stage.verify()).await?
    }

    pub fn verify(&self) -> io::Result<()> {
        let mut remaining = self.entries.len();
        let root = self.root.handle();
        if !private::is_owner_only(root)? || !super::same_directory(root, self.path())? {
            return Err(changed());
        }
        verify_tree(root, &mut remaining, Path::new(""), &self.entries)?;
        if remaining != 0 || !super::same_directory(root, self.path())? {
            return Err(changed());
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
        if !private::is_owner_only(&file)? {
            return Err(changed());
        }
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
                if digest(&mut file)? != *sha256 {
                    return Err(changed());
                }
            }
            _ => return Err(changed()),
        }
        *remaining = remaining.checked_sub(1).ok_or_else(changed)?;
    }
    Ok(())
}

fn digest(file: &mut File) -> io::Result<[u8; 32]> {
    // Reattest staged files a chunk at a time rather than retaining their contents.
    const CHUNK_BYTES: usize = 64 * 1024;
    let mut buffer = [0; CHUNK_BYTES];
    let mut hash = Sha256::new();
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(hash.finalize().into());
        }
        hash.update(&buffer[..read]);
    }
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "ACP script snapshot changed",
    )
}
