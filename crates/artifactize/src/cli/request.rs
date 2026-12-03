//! Parse and route request commands.

mod actions;
mod inspect;
mod issues;

use std::path::Path;

use artifactize_core::{
    runtime::Verdict,
    types::{RequestId, ReviewerId, RunId},
};
use clap::Subcommand;
use issues::IssuesSource;

#[derive(Debug, Subcommand)]
pub enum RequestCommand {
    /// List newest saved requests across repositories, or only from --repo if given.
    List {
        /// Only requests from this Run.
        #[arg(long, value_name = "RUN_ID")]
        run: Option<RunId>,
        /// Maximum number of requests to list.
        #[arg(long, value_name = "N", default_value_t = artifactize_core::inspect::DEFAULT_REQUEST_LIMIT)]
        limit: u32,
    },
    /// Read full saved audit, claim and summary as JSON.
    Show { id: RequestId },
    /// Read bounded runtime evidence without loading the full request audit.
    Logs {
        id: RequestId,
        #[command(flatten)]
        query: artifactize_core::inspect::LogOptions,
    },
    /// Acquire the Human reviewer lock.
    Claim {
        id: RequestId,
        /// Reviewer name (defaults to the signed-in user).
        #[arg(long, value_name = "NAME")]
        reviewer: Option<ReviewerId>,
    },
    /// Release your Human reviewer lock while the request still waits.
    Unclaim {
        id: RequestId,
        /// Reviewer name (defaults to the signed-in user).
        #[arg(long, value_name = "NAME")]
        reviewer: Option<ReviewerId>,
    },
    /// Run a predefined Human tool as the claimant.
    Tool {
        id: RequestId,
        tool: artifactize_core::config::ToolName,
        /// Reviewer name (defaults to the signed-in user).
        #[arg(long, value_name = "NAME")]
        reviewer: Option<ReviewerId>,
    },
    /// Submit a person's verdict: GREEN with no issue, or RED with the issues to change.
    Submit {
        id: RequestId,
        #[arg(long, value_enum)]
        verdict: Verdict,
        #[command(flatten)]
        issues: IssuesSource,
        /// Reviewer name (defaults to the signed-in user).
        #[arg(long, value_name = "NAME")]
        reviewer: Option<ReviewerId>,
    },
}

pub(super) async fn execute(
    state: &Path,
    repo: Option<&Path>,
    command: RequestCommand,
    json: bool,
) -> Result<u8, String> {
    match command {
        RequestCommand::List { run, limit } => {
            inspect::list(state, repo, run.as_ref(), limit, json).await?;
        }
        RequestCommand::Show { id } => inspect::show(state, &id).await?,
        RequestCommand::Logs { id, query } => inspect::logs(state, id, query).await?,
        RequestCommand::Claim { id, reviewer } => actions::claim(state, id, reviewer).await?,
        RequestCommand::Unclaim { id, reviewer } => actions::unclaim(state, id, reviewer).await?,
        RequestCommand::Tool { id, tool, reviewer } => {
            return actions::tool(state, id, tool, reviewer, json).await;
        }
        RequestCommand::Submit {
            id,
            verdict,
            issues,
            reviewer,
        } => {
            actions::submit(state, id, verdict, issues, reviewer).await?;
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests;
