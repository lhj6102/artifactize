use std::{
    ffi::OsStr,
    fs::{File, TryLockError},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use serde::{Serialize, de::DeserializeOwned};

use crate::platform;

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
    directory: Option<File>,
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
            directory: Some(directory),
        })
    }

    /// Detect an enclosing checkout created after the initial open, without reopening any
    /// ancestor paths. An unrelated replacement tree cannot supply bytes to a reader.
    fn recheck_markers(&self) -> Result<(), String> {
        self.ancestors
            .iter()
            .chain(&self.directory)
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
    pub fn new(state: Option<&Path>, repo: Option<&Path>, tokens: Tokens) -> Result<Self, String> {
        Self::open(state, repo, tokens, true)
    }

    pub fn inspect(
        state: Option<&Path>,
        repo: Option<&Path>,
        tokens: Tokens,
    ) -> Result<Self, String> {
        Self::open(state, repo, tokens, false)
    }

    fn open(
        state: Option<&Path>,
        repo: Option<&Path>,
        tokens: Tokens,
        create: bool,
    ) -> Result<Self, String> {
        let directory = platform::state_dir(state)?.join(tokens.folder());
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

    fn check_path(&self) -> Result<(), String> {
        self.checked.recheck_markers()?;
        let directory = self
            .checked
            .directory
            .as_ref()
            .ok_or("ACP state directory is missing.")?;
        if !platform::same_directory(directory, &self.directory).map_err(|e| e.to_string())? {
            return Err("ACP state directory moved while in use.".into());
        }
        Ok(())
    }

    /// Hold `<name>.lock` until the returned file drops, serializing credential
    /// refreshes across processes.
    pub async fn lock(&self, name: &str) -> Result<File, String> {
        self.check_path()?;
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
        let entry =
            platform::files::EntryName::new(OsStr::new(name)).expect("fixed ACP state filename");
        let file = match platform::files::open_entry(directory, &entry) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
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
        self.check_path()?;
        serde_json::from_slice(&data)
            .map(Some)
            .map_err(|_| format!("Invalid credential file {name}; sign in again."))
    }

    pub fn save(&self, name: &str, value: &impl Serialize) -> Result<(), String> {
        self.check_path()?;
        let mut file =
            tempfile::NamedTempFile::new_in(&self.directory).map_err(|e| e.to_string())?;
        platform::restrict_file(file.as_file()).map_err(|e| e.to_string())?;
        serde_json::to_writer(&mut file, value)
            .map_err(|_| "Cannot encode credentials.".to_owned())?;
        file.flush().map_err(|e| e.to_string())?;
        file.as_file().sync_all().map_err(|e| e.to_string())?;
        self.check_path()?;
        platform::paths::replace_open_file(file, &self.directory.join(name))
            .map_err(|error| error.to_string())?;
        self.sync()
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

#[cfg(test)]
mod tests;
