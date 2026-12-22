//! Claude Code as an eval backend, on the engine's host.

use artifactize_harness::claude;
use tokio_util::sync::CancellationToken;

use super::cli::host;
use crate::{agent::error::Failure, llm::models::ListedModel};
pub use artifactize_harness::claude::{MINIMUM_VERSION, Probe, command};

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
