use std::{
    fs::{File, OpenOptions, TryLockError},
    io::{Read, Write},
    path::{Path, PathBuf},
};

use serde::{Serialize, de::DeserializeOwned};

use crate::platform;

/// Allow complete token envelopes while bounding memory for malformed credential
/// files, consistently for application-owned storage and read-only Codex imports.
pub(super) const MAX_CREDENTIAL_BYTES: usize = 1024 * 1024;

/// Short wait when another process is writing credentials under its file lock.
const LOCK_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(25);

/// Where a profile keeps its provider credentials, separate from any caller's data store.
#[derive(Clone)]
pub struct Location {
    path: PathBuf,
    refusal: Option<String>,
    previous: Option<Snapshot>,
}

#[derive(Clone)]
struct Snapshot {
    file: &'static str,
    bytes: std::sync::Arc<[u8]>,
}

impl Location {
    /// A private provider directory beside a caller's profile namespace, never within it.
    pub fn beside(namespace: &Path) -> Result<Self, String> {
        let name = namespace
            .file_name()
            .ok_or("Provider storage requires a named directory.")?;
        let mut name = name.to_os_string();
        name.push(".provider");
        let path = namespace.with_file_name(name);
        let path = platform::canonical_target(&path).map_err(|error| error.to_string())?;
        let namespace = platform::canonical_target(namespace).map_err(|error| error.to_string())?;
        if artifactize_foundation::platform::paths::is_within(&path, &namespace) {
            return Err("Provider storage cannot resolve into its profile namespace.".into());
        }
        Ok(Self {
            path,
            refusal: None,
            previous: None,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Preserve a caller's location policy without making a denied path readable or writable.
    pub fn refuse(mut self, reason: String) -> Self {
        self.refusal = Some(reason);
        self
    }

    pub(crate) fn is_refused(&self) -> bool {
        self.refusal.is_some()
    }

    /// Read-only import for callers upgrading an old credential store. In-memory bytes are
    /// not a path; the provider never opens the old directory. Mutations use the new store.
    #[doc(hidden)]
    pub fn with_snapshot(mut self, file: &'static str, bytes: Vec<u8>) -> Self {
        self.previous = Some(Snapshot {
            file,
            bytes: bytes.into(),
        });
        self
    }

    pub(crate) fn refusal(&self, file: &str) -> Result<Option<String>, String> {
        let Some(reason) = &self.refusal else {
            return Ok(None);
        };
        if platform::entry_missing(&self.path.join(file)) {
            Ok(Some(reason.clone()))
        } else {
            Err(reason.clone())
        }
    }
}

/// This crate's directory of private, single-link files, replaced atomically.
pub(super) struct Storage {
    pub(super) directory: PathBuf,
    previous: Option<Snapshot>,
}

impl Storage {
    pub fn new(location: &Location) -> Result<Self, String> {
        Self::open(location, true)
    }

    pub fn inspect(location: &Location) -> Result<Self, String> {
        Self::open(location, false)
    }

    fn open(location: &Location, create: bool) -> Result<Self, String> {
        if let Some(reason) = &location.refusal {
            return Err(reason.clone());
        }
        let directory = location.path.clone();
        if create {
            platform::create_private_dir_all(&directory).map_err(|error| error.to_string())?;
        }
        let previous = (!create).then(|| location.previous.clone()).flatten();
        match platform::is_private_dir(&directory) {
            Ok(true) => Ok(Self {
                directory,
                previous,
            }),
            Err(error) if !create && error.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                directory,
                previous,
            }),
            Err(error) => Err(error.to_string()),
            Ok(false) => Err(format!(
                "Auth directory must be {}.",
                platform::PRIVATE_DIRECTORY
            )),
        }
    }

    /// Hold `<name>.lock` until the returned file drops, serializing credential
    /// refreshes across processes.
    pub async fn lock(&self, name: &str) -> Result<File, String> {
        let file = platform::open_no_follow(
            platform::private_options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false),
            &self.directory.join(format!("{name}.lock")),
        )
        .map_err(|e| e.to_string())?;
        check_private_file(&file)?;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(TryLockError::WouldBlock) => tokio::time::sleep(LOCK_RETRY_INTERVAL).await,
                Err(TryLockError::Error(error)) => return Err(error.to_string()),
            }
        }
    }

    pub fn read<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, String> {
        let file = match platform::open_no_follow(
            OpenOptions::new().read(true),
            &self.directory.join(name),
        ) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return self
                    .previous
                    .as_ref()
                    .filter(|snapshot| snapshot.file == name)
                    .map(|snapshot| decode(name, &snapshot.bytes))
                    .transpose();
            }
            Err(error) => return Err(error.to_string()),
        };
        check_private_file(&file)?;
        let mut data = Vec::new();
        // One sentinel byte detects an oversized file without reading it in full.
        file.take(MAX_CREDENTIAL_BYTES as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|e| e.to_string())?;
        if data.len() > MAX_CREDENTIAL_BYTES {
            return Err("Credential file is too large.".into());
        }
        decode(name, &data).map(Some)
    }

    pub fn save(&self, name: &str, value: &impl Serialize) -> Result<(), String> {
        let mut file =
            tempfile::NamedTempFile::new_in(&self.directory).map_err(|e| e.to_string())?;
        platform::restrict_file(file.as_file()).map_err(|e| e.to_string())?;
        serde_json::to_writer(&mut file, value)
            .map_err(|_| "Cannot encode credentials.".to_owned())?;
        file.flush().map_err(|e| e.to_string())?;
        file.as_file().sync_all().map_err(|e| e.to_string())?;
        platform::replace_open_file(file, &self.directory.join(name))
            .map_err(|error| error.to_string())?;
        self.sync()
    }

    pub fn remove(&self, name: &str) -> Result<(), String> {
        match platform::remove_regular(&self.directory.join(name)) {
            Ok(()) => self.sync(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }

    fn sync(&self) -> Result<(), String> {
        platform::sync_dir(&self.directory).map_err(|e| e.to_string())
    }
}

fn check_private_file(file: &File) -> Result<(), String> {
    if !platform::is_private_file(file).map_err(|e| e.to_string())? {
        return Err(format!(
            "Auth files must be regular, single-link files {}.",
            platform::PRIVATE_FILE
        ));
    }
    Ok(())
}

fn decode<T: DeserializeOwned>(name: &str, bytes: &[u8]) -> Result<T, String> {
    if bytes.len() > MAX_CREDENTIAL_BYTES {
        return Err("Credential file is too large.".into());
    }
    serde_json::from_slice(bytes)
        .map_err(|_| format!("Invalid credential file {name}; sign in again."))
}
