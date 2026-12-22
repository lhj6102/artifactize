//! The agent CLIs that run reviews themselves, and the engine's environment and workspace
//! detection for them.

use artifactize_foundation::platform::probe::Markers;
use artifactize_harness::{antigravity, claude, claude::Host};
use std::{collections::BTreeMap, ffi::OsString, path::Path};

/// An agent CLI on this machine that runs a review with its own sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CliAgent {
    Claude,
    /// Experimental.
    Antigravity,
}

impl CliAgent {
    /// The oldest version a review runs with, when `installed` is older.
    pub fn needs(self, installed: &semver::Version) -> Option<semver::Version> {
        let minimum = match self {
            Self::Claude => claude::MINIMUM_VERSION,
            Self::Antigravity => antigravity::MINIMUM_VERSION,
        };
        (*installed < minimum).then_some(minimum)
    }
}

const WORKSPACE_NAMES: [&str; 5] = {
    let [directory, index, config, ignore] = crate::workspace::ARTIFACT_MARKERS;
    [".git", directory, index, config, ignore]
};

pub(crate) fn host<'a>(temporary_parent: &'a Path, workspace: Option<&'a Path>) -> Host<'a> {
    host_with_env(temporary_parent, workspace, None)
}

pub(crate) fn host_with_env<'a>(
    temporary_parent: &'a Path,
    workspace: Option<&'a Path>,
    caller_env: Option<&BTreeMap<OsString, OsString>>,
) -> Host<'a> {
    let environment = match caller_env {
        Some(env) => crate::platform::environment::for_command_from(env),
        None => crate::platform::environment::for_command(),
    };
    Host {
        temporary_parent,
        workspace,
        environment,
        markers: Markers {
            names: &WORKSPACE_NAMES,
            suffixes: &[crate::workspace::ARTIFACT_SUFFIX],
        },
    }
}
