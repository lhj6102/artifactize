//! The Antigravity CLI's sign-in using the engine's unbundled command environment.

use artifactize_harness::antigravity::auth;

use super::cli_host;
pub use auth::Status;

pub(crate) async fn cli_version() -> Result<Option<semver::Version>, String> {
    auth::cli_version(cli_host(&crate::platform::temporary_directory())).await
}

pub async fn status() -> Status {
    auth::status(cli_host(&crate::platform::temporary_directory())).await
}
