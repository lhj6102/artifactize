//! The Antigravity CLI's own sign-in, as the `antigravity` backend and doctor read it.
//! artifactize only asks (`agy login --status`); it never reads, copies or stores the login.

use super::command::CLI;
pub use crate::cli::CommandHost as Host;

/// The CLI's sign-in, as the CLI itself reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// `agy` is not on `PATH`.
    Missing,
    SignedOut,
    /// Signed in. The account the CLI names is left unread.
    SignedIn,
    /// The CLI could not tell, and why.
    Failed {
        error: String,
    },
}

/// The installed CLI's version; `None` when it is not on `PATH`.
pub async fn cli_version(host: Host<'_>) -> Result<Option<semver::Version>, String> {
    CLI.version(host).await
}

/// Ask the CLI whether it is signed in. It exits 0 when it is and 1 otherwise.
pub async fn status(host: Host<'_>) -> Status {
    match CLI.ask(host, &["login", "--status"]).await {
        Ok(None) => Status::Missing,
        Ok(Some(output)) if output.status.success() => Status::SignedIn,
        Ok(Some(output)) if output.status.code() == Some(1) => Status::SignedOut,
        Ok(Some(output)) => Status::Failed {
            error: CLI.said(
                "could not report its sign-in",
                &output.stdout,
                &output.stderr,
                &output.status,
            ),
        },
        Err(error) => Status::Failed { error },
    }
}
