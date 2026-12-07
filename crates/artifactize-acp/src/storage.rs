use std::{
    ffi::OsStr,
    fs::{File, TryLockError},
    io::{self, Read},
    path::{Path, PathBuf},
};

use artifactize_foundation::platform::private::{PinnedDir, PinnedFile};
use artifactize_provider::auth::Location;
use serde::{Serialize, de::DeserializeOwned};

use crate::{Inventory, LaunchError, launcher::Sources, platform};

/// A host-supplied root for ACP records and an independent credential source for redaction.
#[derive(Clone)]
pub struct State {
    root: PathBuf,
    directory: Option<PinnedDir>,
    credentials: Option<Location>,
}

impl State {
    pub fn at(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
            directory: None,
            credentials: None,
        }
    }

    /// Preserve the private directory capability already held by the host.
    pub fn pinned(root: &Path, directory: &PinnedDir) -> Self {
        Self {
            directory: Some(directory.clone()),
            ..Self::at(root)
        }
    }

    pub fn with_credentials(mut self, credentials: Option<Location>) -> Self {
        self.credentials = credentials;
        self
    }

    fn records_path(&self) -> PathBuf {
        if self.directory.is_some() {
            self.root.clone()
        } else {
            self.root.join(RECORDS_DIR)
        }
    }

    pub(crate) fn launch_inventory(&self, sources: &Sources) -> Result<Inventory, LaunchError> {
        if let Some(location) = &self.credentials {
            let path = location.path();
            sources.check(path)?;
            sources.check(&platform::paths::canonical_target(path)?)?;
            platform::launch_source::check_aliases(path, |alias| sources.check(alias))?;
        }
        Ok(Inventory::read_keys(self.credentials.as_ref()))
    }
}

/// Private ACP records within the root supplied by the host.
const RECORDS_DIR: &str = "acp";

/// Allow complete token envelopes while bounding memory for malformed credential
/// files, consistently for application-owned storage and read-only Codex imports.
pub(super) const MAX_CREDENTIAL_BYTES: usize = 1024 * 1024;

/// Which records a storage operation is accessing, for refusal messages.
#[derive(Clone, Copy)]
pub(crate) enum Tokens {
    Trust,
    Agents,
    Secrets,
}

/// Owner-only state. Reads use the exact directory checked for repository ancestry, never
/// a second pathname lookup. A missing state directory is an empty read-only snapshot.
pub(crate) struct Storage {
    directory: PathBuf,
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
    pub fn runtime_root(path: &Path, repo: Option<&Path>) -> Result<PathBuf, String> {
        let sources = Sources::discover(repo).map_err(|error| error.to_string())?;
        let storage = Self::open_path(path, repo, Tokens::Agents, true, &sources)?;
        storage.check_path()?;
        Ok(storage.directory)
    }

    pub fn new(state: &State, repo: Option<&Path>, tokens: Tokens) -> Result<Self, String> {
        Self::open(state, repo, tokens, true)
    }

    pub fn inspect(state: &State, repo: Option<&Path>, tokens: Tokens) -> Result<Self, String> {
        Self::open(state, repo, tokens, false)
    }

    pub fn inspect_launch(
        state: &State,
        workspace: Option<&Path>,
        sources: &Sources,
        tokens: Tokens,
    ) -> Result<Self, LaunchError> {
        // Refuse declared sources before reading any state. Check the canonical, pinned directory
        // as well, including Git metadata stored separately from the worktree.
        let declared = std::path::absolute(state.records_path())?;
        sources.check(&declared)?;
        platform::launch_source::check_aliases(&declared, |alias| sources.check(alias))?;
        let storage = Self::open_scoped(state, workspace, tokens, false, sources)?;
        sources.check(&storage.directory)?;
        Ok(storage)
    }

    fn open(
        state: &State,
        repo: Option<&Path>,
        tokens: Tokens,
        create: bool,
    ) -> Result<Self, String> {
        let sources = Sources::discover(repo).map_err(|error| error.to_string())?;
        Self::open_scoped(state, repo, tokens, create, &sources)
    }

    fn open_scoped(
        state: &State,
        repo: Option<&Path>,
        tokens: Tokens,
        create: bool,
        sources: &Sources,
    ) -> Result<Self, String> {
        if let Some(directory) = &state.directory {
            return Self::owned(
                resolve_path(&state.root, sources)?,
                directory,
                repo,
                tokens,
                create,
            );
        }
        Self::open_path(&state.records_path(), repo, tokens, create, sources)
    }

    fn open_path(
        directory: &Path,
        repo: Option<&Path>,
        tokens: Tokens,
        create: bool,
        sources: &Sources,
    ) -> Result<Self, String> {
        let directory = resolve_path(directory, sources)?;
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
        path: PathBuf,
        parent: &PinnedDir,
        repo: Option<&Path>,
        tokens: Tokens,
        create: bool,
    ) -> Result<Self, String> {
        let mut checked = CheckedDirectory::open(&path, repo, tokens)?;
        let root = checked
            .directory
            .take()
            .ok_or("Pinned ACP state is missing.")?;
        let identity =
            |dir: &PinnedDir| platform::file_identity(dir.handle()).map_err(|err| err.to_string());
        if identity(&root)? != identity(parent)? {
            return Err("Pinned ACP state directory moved while in use.".into());
        }
        checked
            .ancestors
            .push(root.handle().try_clone().map_err(|err| err.to_string())?);
        let name = OsStr::new(RECORDS_DIR);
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

fn resolve_path(path: &Path, sources: &Sources) -> Result<PathBuf, String> {
    // A repository link is itself a source, even if the state it selects lives outside.
    let declared = std::path::absolute(path).map_err(|error| error.to_string())?;
    sources
        .check(&declared)
        .map_err(|error| error.to_string())?;
    platform::launch_source::check_aliases(&declared, |alias| -> io::Result<()> {
        if let Some(repo) = platform::launch_source::repository_root(alias)? {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, format!(
                "ACP state link {} is inside the repository {}; state must be outside repositories.",
                platform::path_text(alias), platform::path_text(&repo)
            )));
        }
        sources.check(alias).map_err(io::Error::other)
    }).map_err(|error| error.to_string())?;
    platform::paths::resolve_target(&declared).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests;
