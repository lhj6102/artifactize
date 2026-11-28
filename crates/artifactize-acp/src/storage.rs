use std::{
    ffi::OsStr,
    fs::{File, TryLockError},
    io::{self, Read},
    path::{Path, PathBuf},
};

use serde::{Serialize, de::DeserializeOwned};

use crate::platform;
use artifactize_foundation::platform::private::{PinnedDir, PinnedFile};

/// A state location already pinned by the service that owns it. The path is for display
/// and for locating separately managed provider credentials, not for opening Chat records.
#[derive(Clone)]
pub struct PinnedState {
    path: PathBuf,
    directory: PinnedDir,
}

impl PinnedState {
    pub fn new(path: &Path, directory: &PinnedDir) -> Self {
        Self {
            path: path.to_owned(),
            directory: directory.clone(),
        }
    }
}

#[derive(Clone, Copy)]
pub enum State<'a> {
    Path(Option<&'a Path>),
    Pinned(&'a PinnedState),
}
impl<'a> State<'a> {
    pub(crate) fn path(self) -> Option<&'a Path> {
        match self {
            Self::Path(path) => path,
            Self::Pinned(state) => Some(&state.path),
        }
    }
}

/// Allow complete token envelopes while bounding memory for malformed credential
/// files, consistently for application-owned storage and read-only Codex imports.
pub(super) const MAX_CREDENTIAL_BYTES: usize = 1024 * 1024;

/// Whose private state a storage holds, which names its directory and refusal message.
#[derive(Clone, Copy)]
pub(crate) enum Tokens {
    Trust,
    Agents,
    Secrets,
}

impl Tokens {
    fn folder(self) -> &'static str {
        match self {
            Self::Trust | Self::Agents | Self::Secrets => "chat",
        }
    }
}

/// Owner-only state. Reads use the exact directory checked for repository ancestry, never
/// a second pathname lookup. A missing state directory is an empty read-only snapshot.
pub(crate) struct Storage {
    pub directory: PathBuf,
    checked: CheckedDirectory,
}

struct CheckedDirectory {
    ancestors: Vec<File>,
    directory: Option<PinnedDir>,
}

impl CheckedDirectory {
    fn open(path: &Path, repo: Option<&Path>, tokens: Tokens) -> Result<Self, String> {
        use platform::files::{EntryName, open_entry, split_root};
        let refusal = |enclosure: &Path| {
            let storage = match tokens {
                Tokens::Trust => "Workspace Trust storage",
                Tokens::Agents => "Agent configuration storage",
                Tokens::Secrets => "Agent secret storage",
            };
            format!(
                "{storage} {} is inside the repository {}; state must be outside repositories.",
                platform::path_text(path),
                platform::path_text(enclosure),
            )
        };
        if let Some(repo) = repo {
            let repo = platform::canonicalize(repo).map_err(|e| e.to_string())?;
            let repo = match repo.parent() {
                Some(parent) if repo.is_file() => parent.to_owned(),
                _ => repo,
            };
            if platform::is_within(path, &repo) {
                return Err(refusal(&repo));
            }
        }
        let (root, names) = split_root(path).ok_or("Invalid ACP state directory.")?;
        let mut prefix = root.to_owned();
        let mut directory = platform::open_verified_worktree(root).map_err(|e| e.to_string())?;
        let mut ancestors = Vec::new();
        for name in names {
            check_marker(&directory).map_err(|error| {
                error.map_or_else(|| refusal(&prefix), |error| error.to_string())
            })?;
            let entry = EntryName::new(name).ok_or("Invalid ACP state directory component.")?;
            match open_entry(&directory, &entry) {
                Ok(child) if child.metadata().map_err(|e| e.to_string())?.is_dir() => {
                    ancestors.push(directory);
                    directory = child;
                    prefix.push(name);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    ancestors.push(directory);
                    return Ok(Self {
                        ancestors,
                        directory: None,
                    });
                }
                Err(error) => return Err(error.to_string()),
                Ok(_) => return Err("ACP state must be a directory.".into()),
            }
        }
        check_marker(&directory)
            .map_err(|error| error.map_or_else(|| refusal(&prefix), |error| error.to_string()))?;
        if !platform::is_owner_only(&directory).map_err(|e| e.to_string())? {
            return Err(format!(
                "ACP state directory must be {}.",
                platform::PRIVATE_DIRECTORY
            ));
        }
        Ok(Self {
            ancestors,
            directory: Some(PinnedDir::from_handle(directory).map_err(|err| err.to_string())?),
        })
    }

    /// Detect an enclosing checkout created after the initial open, without reopening any
    /// ancestor paths. An unrelated replacement tree cannot supply bytes to a reader.
    fn recheck_markers(&self) -> Result<(), String> {
        self.ancestors
            .iter()
            .chain(self.directory.as_ref().map(PinnedDir::handle))
            .try_for_each(|dir| {
                check_marker(dir).map_err(|error| {
                    error.map_or_else(
                        || "ACP state moved inside a repository.".into(),
                        |error| error.to_string(),
                    )
                })
            })
    }
}

/// A discovered repository is distinct from an uncheckable directory.
fn check_marker(dir: &File) -> Result<(), Option<io::Error>> {
    match platform::entry_kind(dir, OsStr::new(".git")) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(None),
        Err(error) => Err(Some(error)),
    }
}

impl Storage {
    pub fn new(state: State<'_>, repo: Option<&Path>, tokens: Tokens) -> Result<Self, String> {
        Self::open(state, repo, tokens, true)
    }

    pub fn inspect(state: State<'_>, repo: Option<&Path>, tokens: Tokens) -> Result<Self, String> {
        Self::open(state, repo, tokens, false)
    }

    fn open(
        state: State<'_>,
        repo: Option<&Path>,
        tokens: Tokens,
        create: bool,
    ) -> Result<Self, String> {
        if let State::Pinned(state) = state {
            return Self::owned(state, repo, tokens, create);
        }
        let directory = platform::state_dir(state.path())?.join(tokens.folder());
        let directory = platform::paths::canonical_target(&directory).map_err(|e| e.to_string())?;
        let checked = CheckedDirectory::open(&directory, repo, tokens)?;
        let checked = if create && checked.directory.is_none() {
            platform::create_private_dir_all(&directory).map_err(|e| e.to_string())?;
            let checked = CheckedDirectory::open(&directory, repo, tokens)?;
            if checked.directory.is_none() {
                return Err("ACP state directory disappeared while creating it.".into());
            }
            checked
        } else {
            checked
        };
        Ok(Self { directory, checked })
    }

    fn owned(
        state: &PinnedState,
        repo: Option<&Path>,
        tokens: Tokens,
        create: bool,
    ) -> Result<Self, String> {
        let path = platform::paths::canonical_target(&state.path).map_err(|err| err.to_string())?;
        let mut checked = CheckedDirectory::open(&path, repo, tokens)?;
        let root = checked
            .directory
            .take()
            .ok_or("Pinned ACP state is missing.")?;
        let parent = &state.directory;
        let identity =
            |dir: &PinnedDir| platform::file_identity(dir.handle()).map_err(|err| err.to_string());
        if identity(&root)? != identity(parent)? {
            return Err("Pinned ACP state directory moved while in use.".into());
        }
        checked
            .ancestors
            .push(root.handle().try_clone().map_err(|err| err.to_string())?);
        let name = OsStr::new(tokens.folder());
        let directory = match if create {
            parent.create_child(name)
        } else {
            parent.child(name)
        } {
            Ok(directory) => Some(directory),
            Err(error) if !create && error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.to_string()),
        };
        checked.directory = directory;
        checked.recheck_markers()?;
        Ok(Self {
            directory: path.join(name),
            checked,
        })
    }

    fn check_path(&self) -> Result<(), String> {
        self.checked.recheck_markers()?;
        let directory = self
            .checked
            .directory
            .as_ref()
            .ok_or("ACP state directory is missing.")?;
        if !platform::same_directory(directory.handle(), &self.directory)
            .map_err(|e| e.to_string())?
        {
            return Err("ACP state directory moved while in use.".into());
        }
        Ok(())
    }

    /// Hold `<name>.lock` until the returned file drops, serializing credential
    /// refreshes across processes.
    pub async fn lock(&self, name: &str) -> Result<File, String> {
        self.check_path()?;
        let directory = self.checked.directory.as_ref().expect("checked directory");
        let file = directory
            .file(format!("{name}.lock").as_ref(), PinnedFile::OpenOrCreate)
            .map_err(|err| err.to_string())?;
        self.check_path()?;
        loop {
            match platform::paths::try_lock(&file) {
                Ok(()) => return Ok(file),
                Err(TryLockError::WouldBlock) => {
                    tokio::time::sleep(platform::FILE_LOCK_RETRY_INTERVAL).await
                }
                Err(TryLockError::Error(error)) => return Err(error.to_string()),
            }
        }
    }

    pub fn read<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, String> {
        let Some(directory) = &self.checked.directory else {
            return Ok(None);
        };
        self.check_path()?;
        let file = match directory.file(OsStr::new(name), PinnedFile::Read) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        let mut data = Vec::new();
        // One sentinel byte detects an oversized file without reading it in full.
        file.take(MAX_CREDENTIAL_BYTES as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|e| e.to_string())?;
        if data.len() > MAX_CREDENTIAL_BYTES {
            return Err("Credential file is too large.".into());
        }
        self.check_path()?;
        serde_json::from_slice(&data)
            .map(Some)
            .map_err(|_| format!("Invalid credential file {name}; sign in again."))
    }

    pub fn save(&self, name: &str, value: &impl Serialize) -> Result<(), String> {
        self.check_path()?;
        let directory = self.checked.directory.as_ref().expect("checked directory");
        directory
            .replace(OsStr::new(name), |file| {
                serde_json::to_writer(file, value).map_err(io::Error::other)
            })
            .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests;
