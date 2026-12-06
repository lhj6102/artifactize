//! Adapt the engine's environment and workspace detection to the native eval backend.

use artifactize_foundation::platform::probe::Markers;
use artifactize_harness::claude::{self, Host};
use std::{collections::BTreeMap, ffi::OsString, path::Path};
use tokio_util::sync::CancellationToken;

use crate::{agent::error::Failure, llm::models::ListedModel};
pub use artifactize_harness::claude::{MINIMUM_VERSION, Probe, command};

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

pub async fn probe(cancellation: &CancellationToken) -> Result<Probe, Failure> {
    claude::probe(
        host(&crate::platform::temporary_directory(), None),
        cancellation,
    )
    .await
}

pub async fn models() -> Result<Vec<ListedModel>, String> {
    claude::models(host(&crate::platform::temporary_directory(), None)).await
}
