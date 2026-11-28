//! Launch from verified native handles without a second executable lookup.
//!
//! To check an executable by digest or request consent, inspect an [`Executable`] and
//! give that same snapshot to [`Launch`]. A digest by itself does not verify a pathname.

use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::File,
    future::Future,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use super::process::ResolvedCommand;
use sha2::{Digest, Sha256};

#[cfg(not(target_os = "linux"))]
use {super::private::PrivateTempDir, std::sync::Arc};

#[cfg(unix)]
pub(super) mod unix;
#[cfg(windows)]
pub(super) mod windows;
#[cfg(unix)]
use unix as os;
#[cfg(windows)]
use windows as os;

pub use os::{open_executable, open_verified_directory, same_directory, same_file};

// Bound chunks for hashing and copying executable images.
const COPY_BUFFER: usize = 64 * 1024;

type DigestBytes = [u8; 32];

fn digest(reader: &mut impl Read) -> io::Result<DigestBytes> {
    let mut digest = Sha256::new();
    let mut buffer = [0; COPY_BUFFER];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            return Ok(digest.finalize().into());
        }
        digest.update(&buffer[..read]);
    }
}

fn file_digest(file: &mut File) -> io::Result<DigestBytes> {
    file.seek(SeekFrom::Start(0))?;
    let digest = digest(file)?;
    file.seek(SeekFrom::Start(0))?;
    Ok(digest)
}

/// Snapshot of a selected executable's handle and byte digest. Only [`Launch`] can use
/// this snapshot to spawn; ordinary commands do not carry it.
pub struct Executable {
    path: PathBuf,
    file: File,
    digest: DigestBytes,
}

impl Executable {
    /// Snapshot an executable at the caller's resolved absolute path.
    pub fn open(path: &Path) -> io::Result<Self> {
        Self::from_file(path, open_executable(path)?)
    }

    /// Snapshot the handle a caller already opened and inspected, without reopening its path.
    /// `path` must be the resolved absolute name from which `file` was opened.
    pub fn from_file(path: &Path, mut file: File) -> io::Result<Self> {
        if !path.is_absolute() || !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "executable snapshot requires an absolute path and a regular file",
            ));
        }
        let digest = file_digest(&mut file)?;
        Ok(Self {
            path: path.to_owned(),
            file,
            digest,
        })
    }

    /// The resolved name at selection, not a claim about what the path names now.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The snapshot's SHA-256 in lowercase hex, for comparison or consent. Pass this
    /// snapshot, not its path, to the launch after checking the digest.
    pub fn sha256(&self) -> String {
        self.digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

fn verify_image(image: &mut File, expected: DigestBytes) -> io::Result<()> {
    if file_digest(image)? != expected {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "verified executable changed before spawn",
        ));
    }
    Ok(())
}

/// Spawn only the bytes captured in an [`Executable`] snapshot. If those bytes cannot
/// be bound to the command at admission, the launch fails rather than resolving a new image.
pub struct Launch<'a> {
    pub executable: Executable,
    pub cwd: &'a Path,
    pub directory: File,
    pub args: &'a [OsString],
    pub environment: &'a BTreeMap<OsString, OsString>,
}

/// Owns the staged image or pinned script paths until the child exits.
#[derive(Clone, Default)]
pub struct Lease {
    #[cfg(not(target_os = "linux"))]
    kind: Option<Arc<LeaseKind>>,
}

#[cfg(not(target_os = "linux"))]
enum LeaseKind {
    #[cfg(not(target_os = "linux"))]
    Staged {
        #[cfg(windows)]
        _guards: Vec<File>,
        _directory: PrivateTempDir,
    },
    #[cfg(windows)]
    Pinned { _files: Vec<File> },
}

impl Lease {
    #[cfg(not(target_os = "linux"))]
    fn staged(directory: PrivateTempDir, #[cfg(windows)] guards: Vec<File>) -> Self {
        Self {
            kind: Some(Arc::new(LeaseKind::Staged {
                #[cfg(windows)]
                _guards: guards,
                _directory: directory,
            })),
        }
    }

    #[cfg(windows)]
    fn pinned(files: Vec<File>) -> Self {
        Self {
            kind: Some(Arc::new(LeaseKind::Pinned { _files: files })),
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) fn has_resources(&self) -> bool {
        self.kind.is_some()
    }
}

struct Prepared {
    command: ResolvedCommand,
    lease: Lease,
}

impl Launch<'_> {
    /// Spawn the verified image through the caller's native process supervisor. The supervisor
    /// must spawn the supplied command (not resolve a new one) before returning. Keep the
    /// returned lease until the child exits, including when it is a script.
    pub async fn spawn_with<C, F>(
        self,
        spawn: impl FnOnce(ResolvedCommand) -> F,
    ) -> io::Result<(C, Lease)>
    where
        F: Future<Output = io::Result<C>>,
    {
        if !self.cwd.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "verified launch requires an absolute working directory",
            ));
        }
        let Prepared { command, lease } = os::prepare(self)?;
        Ok((spawn(command).await?, lease))
    }
}

#[cfg(test)]
mod tests;
