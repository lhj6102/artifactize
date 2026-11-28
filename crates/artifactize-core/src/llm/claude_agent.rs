//! Adapt the engine's environment and workspace detection to the native eval backend.

use artifactize_harness::claude::{self, Host};
use std::path::Path;
use tokio_util::sync::CancellationToken;

use crate::{agent::error::Failure, llm::models::ListedModel};
pub use artifactize_harness::claude::{MINIMUM_VERSION, Probe, command};

pub(crate) fn host<'a>(temporary_parent: &'a Path, workspace: Option<&'a Path>) -> Host<'a> {
    Host {
        temporary_parent,
        workspace,
        environment: crate::platform::environment::for_command(),
        is_project: |path| {
            Ok(crate::platform::entry_exists(&path.join(".git"))?
                || crate::workspace::has_artifact_marker(path)?)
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
