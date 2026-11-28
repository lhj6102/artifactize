//! Launch from verified native handles without a second executable lookup.

use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::File,
    future::Future,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

use sha2::{Digest, Sha256};
use tokio::process::Command;

#[cfg(not(target_os = "linux"))]
use super::private::PrivateTempDir;

#[cfg(unix)]
pub(super) mod unix;
#[cfg(windows)]
pub(super) mod windows;
#[cfg(unix)]
use unix as os;
#[cfg(windows)]
use windows as os;

pub use os::{open_verified_directory, open_verified_executable, same_directory, same_file};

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

/// Hash a pinned file's bytes independently of its path and rewind it afterwards.
pub fn hash(file: &mut File) -> io::Result<String> {
    Ok(file_digest(file)?
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn parse_digest(text: &str) -> io::Result<DigestBytes> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "expected a SHA-256 hex digest");
    if text.len() != DigestBytes::default().len() * 2 {
        return Err(invalid());
    }
    let mut bytes = DigestBytes::default();
    for (slot, pair) in bytes.iter_mut().zip(text.as_bytes().as_chunks::<2>().0) {
        let digit = |byte| char::from(byte).to_digit(16).ok_or_else(invalid);
        *slot = (digit(pair[0])? * 16 + digit(pair[1])?) as u8;
    }
    Ok(bytes)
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

/// The identity, current directory, arguments and complete environment of a launch.
pub struct Launch<'a> {
    pub path: &'a Path,
    pub file: File,
    pub sha256: &'a str,
    pub cwd: &'a Path,
    pub directory: File,
    pub args: &'a [OsString],
    pub environment: &'a BTreeMap<OsString, OsString>,
}

/// Owns the staged image or pinned script paths until the child exits.
#[derive(Default)]
pub struct Lease {
    _kind: LeaseKind,
}

#[derive(Default)]
enum LeaseKind {
    #[default]
    None,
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
            _kind: LeaseKind::Staged {
                #[cfg(windows)]
                _guards: guards,
                _directory: directory,
            },
        }
    }

    #[cfg(windows)]
    fn pinned(files: Vec<File>) -> Self {
        Self {
            _kind: LeaseKind::Pinned { _files: files },
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) fn has_resources(&self) -> bool {
        !matches!(self._kind, LeaseKind::None)
    }
}

struct Prepared {
    command: Command,
    lease: Lease,
    until_spawn: Vec<File>,
    #[cfg(windows)]
    image: Option<os::ImageView>,
}

impl Launch<'_> {
    /// Spawn the verified image through the caller's native process supervisor. The supervisor
    /// must spawn the supplied command (not resolve a new one) before returning. Keep the
    /// returned lease until the child exits, including when it is a script.
    pub async fn spawn_with<C, F>(self, spawn: impl FnOnce(Command) -> F) -> io::Result<(C, Lease)>
    where
        F: Future<Output = io::Result<C>>,
    {
        if !self.path.is_absolute() || !self.cwd.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "verified launch requires absolute paths",
            ));
        }
        let digest = parse_digest(self.sha256)?;
        let Prepared {
            command,
            lease,
            until_spawn,
            #[cfg(windows)]
            image,
        } = os::prepare(self, digest)?;
        let child = spawn(command).await;
        drop(until_spawn);
        #[cfg(windows)]
        drop(image);
        Ok((child?, lease))
    }
}

#[cfg(test)]
mod tests;
