use std::path::Path;

use serde::Serialize;

use super::cli::CliAgent;
use crate::config::Backend;
use artifactize_provider::agents;

pub use artifactize_provider::llm::models::ListedModel;

#[derive(Serialize)]
pub struct Listing {
    pub backend: Backend,
    pub models: Vec<ListedModel>,
}

/// The result a model menu renders. Absence of setup is not a failed listing.
pub enum Availability {
    Models(Vec<ListedModel>),
    NotSetUp {
        reason: String,
    },
    Failed {
        error: String,
    },
    CliMissing {
        reason: String,
    },
    CliTooOld {
        version: semver::Version,
        required_version: semver::Version,
        error: String,
    },
}

impl Availability {
    fn listed(listing: Result<Vec<ListedModel>, String>) -> Self {
        match listing {
            Ok(models) => Self::Models(models),
            Err(error) => Self::Failed { error },
        }
    }
}

/// Discover models and classify setup failures at the native provider boundary.
pub async fn availability(
    backend: Backend,
    state: Option<&Path>,
    repo: Option<&Path>,
) -> Availability {
    use super::Route;
    use crate::auth::codex;
    use Availability::*;
    let route = match super::route(&backend, state, repo, "to list models") {
        Ok(route) => route,
        Err(failure) if failure.code == crate::agent::error::Code::Authentication => {
            return NotSetUp {
                reason: failure.message,
            };
        }
        Err(failure) => {
            return Failed {
                error: failure.message,
            };
        }
    };
    match route {
        Route::Cli(cli) => cli_availability(cli).await,
        Route::Http(route) => {
            if route.api() == artifactize_provider::llm::Api::Codex {
                match codex::status() {
                    Ok(codex::Status::Absent) => {
                        return NotSetUp {
                            reason: "Sign in with `codex login`.".into(),
                        };
                    }
                    Err(error) => return Failed { error },
                    Ok(_) => {}
                }
            }
            let location = model_credentials(&route, state, repo);
            Availability::listed(
                artifactize_provider::llm::models::list(
                    &route,
                    location.as_ref().map_err(String::as_str),
                )
                .await,
            )
        }
    }
}

/// The same for an agent CLI: whether it is installed, new enough and signed in comes first.
async fn cli_availability(cli: CliAgent) -> Availability {
    use crate::auth::{antigravity, claude_agent};
    use Availability::*;
    let (installed, install, update) = match cli {
        CliAgent::Claude => (
            claude_agent::cli_version().await,
            "Install Claude Code (claude).",
            "Update Claude Code",
        ),
        CliAgent::Antigravity => (
            antigravity::cli_version().await,
            "Install the Antigravity CLI (agy).",
            "Update the Antigravity CLI",
        ),
    };
    let missing = || CliMissing {
        reason: install.into(),
    };
    match installed {
        Ok(None) => return missing(),
        Ok(Some(version)) => {
            if let Some(required_version) = cli.needs(&version) {
                return CliTooOld {
                    error: format!("{update} to {required_version} or newer."),
                    version,
                    required_version,
                };
            }
        }
        Err(error) => return Failed { error },
    }
    match cli {
        CliAgent::Claude => match claude_agent::status().await {
            claude_agent::Status::Missing => missing(),
            claude_agent::Status::SignedOut => NotSetUp {
                reason: "Sign in to Claude Code.".into(),
            },
            claude_agent::Status::Failed { error } => Failed { error },
            claude_agent::Status::SignedIn { .. } => {
                Availability::listed(super::claude_agent::models().await)
            }
        },
        CliAgent::Antigravity => match antigravity::status().await {
            antigravity::Status::Missing => missing(),
            antigravity::Status::SignedOut => NotSetUp {
                reason: "Sign in with `agy login`.".into(),
            },
            antigravity::Status::Failed { error } => Failed { error },
            antigravity::Status::SignedIn => {
                Availability::listed(super::antigravity::models().await)
            }
        },
    }
}

/// The CLI version a Review with `agent` needs, when `installed` is older than it.
pub fn review_needs(agent: &agents::Agent, installed: &str) -> Option<semver::Version> {
    let cli = match agent.review {
        agents::Review::Harness(agents::Harness::ClaudeCode) => CliAgent::Claude,
        agents::Review::Harness(agents::Harness::Antigravity) => CliAgent::Antigravity,
        // Codex reviews use only the CLI's sign-in.
        agents::Review::Harness(agents::Harness::Codex) | agents::Review::ChatOnly { .. } => {
            return None;
        }
    };
    cli.needs(&installed.parse().ok()?)
}

/// `state` holds saved keys, custom providers and Codex credentials; `repo` keeps them
/// outside the reviewed repository.
pub async fn list(
    backend: Backend,
    state: Option<&Path>,
    repo: Option<&Path>,
) -> Result<Listing, String> {
    let route =
        super::route(&backend, state, repo, "to list models").map_err(|failure| failure.message)?;
    let models = match route {
        super::Route::Cli(CliAgent::Claude) => super::claude_agent::models().await?,
        super::Route::Cli(CliAgent::Antigravity) => super::antigravity::models().await?,
        super::Route::Http(route) => {
            let location = model_credentials(&route, state, repo);
            artifactize_provider::llm::models::list(
                &route,
                location.as_ref().map_err(String::as_str),
            )
            .await?
        }
    };
    Ok(Listing { backend, models })
}

fn model_credentials(
    route: &artifactize_provider::llm::HttpRoute,
    state: Option<&Path>,
    repo: Option<&Path>,
) -> Result<artifactize_provider::auth::Location, String> {
    if route.api() == artifactize_provider::llm::Api::Codex {
        super::codex_location(state, repo)
    } else {
        crate::auth::credential_location(state, repo, crate::auth::storage::Tokens::Codex)
    }
}
