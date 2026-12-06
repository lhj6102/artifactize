//! Where the schedules are kept: one private file of this app, `$STATE/desktop/schedules.json`,
//! beside the Verify state whose branches they verify but apart from it: the Verify library
//! never reads it, and it holds nothing the library keeps. The file is replaced whole, through
//! the platform layer's private directory (P-FILES), so a reader sees it before or after a
//! change, never a part.
use super::kept::Kept;
use artifactize_foundation::platform::private::{self, PinnedDir, PinnedFile};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

/// This app's own folder in the state directory.
const FOLDER: &str = "desktop";
const FILE: &str = "schedules.json";
/// The format written; a file of another version is not read, and so never overwritten.
const VERSION: u32 = 1;
/// The largest file read: far more than any person's schedules with their histories, and a
/// bound on what a damaged file can make the app read.
const MAX_BYTES: u64 = 1 << 20;

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    #[serde(flatten)]
    kept: Kept,
}

#[derive(Debug, Clone)]
pub struct Store {
    folder: PathBuf,
}

impl Store {
    /// The store of the Verify state `state`.
    pub fn of(state: &Path) -> Self {
        Self {
            folder: state.join(FOLDER),
        }
    }

    fn said(&self, error: impl std::fmt::Display) -> String {
        format!(
            "{}: {error}",
            artifactize_tools::files::path_text(&self.folder.join(FILE))
        )
    }

    /// The kept schedules; none before the first is saved.
    pub fn read(&self) -> Result<Kept, String> {
        let directory = match PinnedDir::open(&self.folder) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Kept::default()),
            Err(error) => return Err(self.said(error)),
        };
        let file = match directory.file(OsStr::new(FILE), PinnedFile::Read) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Kept::default()),
            Err(error) => return Err(self.said(error)),
        };
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| self.said(error))?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(self.said("the file is larger than its limit"));
        }
        let file: File = serde_json::from_slice(&bytes).map_err(|error| self.said(error))?;
        if file.version != VERSION {
            return Err(self.said(format!(
                "version {} is not one this app reads",
                file.version
            )));
        }
        Ok(file.kept)
    }

    /// Replace the kept schedules with `kept`.
    pub fn write(&self, kept: &Kept) -> Result<(), String> {
        let text = serde_json::to_vec_pretty(&File {
            version: VERSION,
            kept: kept.clone(),
        })
        .map_err(|error| self.said(error))?;
        if text.len() as u64 > MAX_BYTES {
            return Err(self.said("the schedules are larger than the file's limit"));
        }
        private::create_private_dir_all(&self.folder).map_err(|error| self.said(error))?;
        PinnedDir::open(&self.folder)
            .and_then(|directory| directory.replace(OsStr::new(FILE), |file| file.write_all(&text)))
            .map_err(|error| self.said(error))
    }
}
