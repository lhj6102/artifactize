//! Chat workspace and project identities (independent of any Verify history).
use crate::repository::{self, Identity};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Head {
    Branch(String),
    /// A detached worktree, known by its folder.
    Detached(#[serde(with = "crate::platform::path_serde")] PathBuf),
}

/// Where a branch lives: a Git repository's checked-out branch, by the repository's common
/// directory, or a folder outside Git.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Place {
    Git {
        #[serde(with = "crate::platform::path_serde")]
        common: PathBuf,
        head: Head,
    },
    Folder(#[serde(with = "crate::platform::path_serde")] PathBuf),
}

impl Place {
    /// A saved or live checkout's branch. Both the workspace and Git identity are canonical.
    pub fn for_checkout(workspace: &Path, identity: &Identity) -> Self {
        match (&identity.common_dir, &identity.worktree_path) {
            (Some(common), Some(tree)) => Self::Git {
                common: common.clone(),
                head: identity
                    .branch
                    .clone()
                    .map_or_else(|| Head::Detached(tree.clone()), Head::Branch),
            },
            _ => Self::Folder(workspace.to_owned()),
        }
    }

    /// Refuse a stale path rather than scanning or editing a different branch.
    pub async fn checked_workspace(&self, workspace: PathBuf) -> Result<PathBuf, String> {
        let place = self.clone();
        crate::task::blocking(move || {
            if !artifactize_chat_client::platform::is_directory(&workspace) {
                return Err("This worktree no longer exists.".into());
            }
            let path =
                crate::platform::canonicalize(&workspace).map_err(|error| error.to_string())?;
            if Self::for_checkout(&path, &repository::identify(&path)) != place {
                return Err("This branch is no longer checked out in the worktree.".into());
            }
            Ok(path)
        })
        .await?
    }

    /// The project the branch belongs to: every branch of a Git repository shares one.
    pub fn project(&self) -> Project {
        match self {
            Self::Git { common, .. } => Project::Git(common.clone()),
            Self::Folder(path) => Project::Folder(path.clone()),
        }
    }
}

/// A project: a Git repository, by its common directory, or a folder outside Git.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Project {
    Git(#[serde(with = "crate::platform::path_serde")] PathBuf),
    Folder(#[serde(with = "crate::platform::path_serde")] PathBuf),
}

impl Project {
    pub fn path(&self) -> &Path {
        match self {
            Self::Git(path) | Self::Folder(path) => path,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Label {
    pub project: String,
    pub project_key: Option<Project>,
    pub branch: String,
}

impl Label {
    pub fn for_identity(workspace: &Path, identity: &Identity) -> Self {
        let place = Place::for_checkout(workspace, identity);
        let project = place.project();
        let name = |path: &Path| {
            path.file_name().map_or_else(
                || crate::platform::path_text(path),
                |name| crate::platform::path_text(Path::new(name)),
            )
        };
        let project_name = match &project {
            Project::Git(common) if common.file_name().is_some_and(|entry| entry == ".git") => {
                name(common.parent().unwrap_or(common))
            }
            Project::Git(common) => name(common),
            Project::Folder(path) => name(path),
        };
        let branch = match place {
            Place::Git {
                head: Head::Branch(branch),
                ..
            } => branch,
            Place::Git {
                head: Head::Detached(ref folder),
                ..
            } => name(folder),
            Place::Folder(_) => String::new(),
        };
        Self {
            project: project_name,
            project_key: Some(project),
            branch,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Branch {
    pub place: Place,
    pub project: String,
    pub name: String,
    #[serde(with = "crate::platform::path_serde")]
    pub workspace: PathBuf,
}

impl Branch {
    pub(crate) fn at(workspace: PathBuf, identity: &Identity) -> Self {
        let label = Label::for_identity(&workspace, identity);
        Self {
            place: Place::for_checkout(&workspace, identity),
            project: label.project,
            name: label.branch,
            workspace,
        }
    }
}
