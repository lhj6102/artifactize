//! The Codex CLI's own sign-in, which the Codex reviewer uses: `codex login` saves it in the
//! Codex CLI's store, and artifactize only reads it and writes back the CLI's refreshes.

pub use artifactize_provider::auth::codex::{
    AUTH_URL_VARIABLE, CODEX_HOME_VARIABLE, FileExpiry, Status, Timestamp, auth_file, auth_root,
};

/// The Codex CLI's sign-in as its store holds it, read offline.
pub fn status() -> Result<Status, String> {
    artifactize_provider::auth::codex::status()
}
