//! Where an installed plugin came from, kept in its folder so that a later update can tell the
//! author's changes from the project's.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::ConfigError;
use crate::{platform, repository};

const FILE: &str = "plugin-origin.toml";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provenance {
    /// The repository it was added from, without credentials.
    pub url: String,
    /// The commit it was added at; absent when its folder had changes of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// Its folder in the repository; absent at the root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

impl std::fmt::Display for Provenance {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.url)?;
        if let Some(path) = &self.path {
            write!(formatter, " {path}")?;
        }
        match &self.commit {
            Some(commit) => write!(formatter, " at {commit}"),
            None => Ok(()),
        }
    }
}

pub(super) fn read(plugin: &Path) -> Result<Option<Provenance>, ConfigError> {
    let path = plugin.join(FILE);
    if platform::path_kind(&path).is_err() {
        return Ok(None);
    }
    let text = super::super::discovery::read_regular_text(&path)
        .map_err(|error| ConfigError::new(&path, error))?;
    toml::from_str(&text)
        .map(Some)
        .map_err(|error| ConfigError::new(&path, error))
}

/// Record where `source` came from in its copy. A copy of an installed plugin keeps where
/// that one came from.
pub(super) fn write(source: &Path, installed: &Path) -> Result<(), ConfigError> {
    let path = installed.join(FILE);
    if platform::path_kind(&path).is_ok() {
        return Ok(());
    }
    let Some(upstream) = repository::upstream(source) else {
        return Ok(());
    };
    let provenance = Provenance {
        url: upstream.url,
        commit: upstream.commit,
        path: (!upstream.path.is_empty()).then_some(upstream.path),
    };
    let text = toml::to_string(&provenance).expect("a plugin's origin is TOML");
    std::fs::write(&path, text).map_err(|error| ConfigError::new(&path, error))
}
