//! The Antigravity CLI as an eval backend, on the engine's host. Experimental.

use artifactize_harness::antigravity;

use crate::{auth, llm::models::ListedModel};
pub use artifactize_harness::antigravity::{MINIMUM_VERSION, PROGRAM};

pub async fn models() -> Result<Vec<ListedModel>, String> {
    antigravity::models(auth::cli_host(&crate::platform::temporary_directory())).await
}
