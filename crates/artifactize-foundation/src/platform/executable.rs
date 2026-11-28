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

use super::private::PrivateTempDir;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(unix)]
use unix as os;
#[cfg(windows)]
use windows as os;

pub use os::{open_verified_directory, open_verified_executable, same_directory, same_file};

// Bound chunks for hashing and copying executable images.
const COPY_BUFFER: usize = 64 * 1024;

/// Hash a pinned file's bytes independently of its path and rewind it afterwards.
pub fn hash(file: &mut File) -> io::Result<String> {
    file.seek(SeekFrom::Start(0))?;
    let mut digest = Sha256::new();
    let mut buffer = [0; COPY_BUFFER];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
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
    _staged: Option<PrivateTempDir>,
    _files: Vec<File>,
}

struct Prepared {
    command: Command,
    lease: Lease,
    until_spawn: Vec<File>,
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
        let Prepared {
            command,
            lease,
            until_spawn,
        } = os::prepare(self)?;
        let child = spawn(command).await;
        drop(until_spawn);
        Ok((child?, lease))
    }
}

#[cfg(test)]
mod tests;
