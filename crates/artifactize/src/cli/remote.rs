//! Sign in and manage the shared review store through the library.

use std::{
    fmt::Display,
    io::{self, IsTerminal, Write},
    path::Path,
};

use artifactize_core::{
    auth::remote::{self, Management, Role, Scope, Share},
    types::ReuseKey,
};
use clap::Subcommand;
use serde::Serialize;
use serde_json::json;

use super::print_json;

/// Status returns 1 when signed out, disabled or the store has not accepted the credential.
const UNAVAILABLE_EXIT: u8 = 1;

#[derive(Debug, Subcommand)]
pub enum RemoteCommand {
    /// Sign in with GitHub in your browser.
    Login {
        /// What published records contain.
        #[arg(long, value_enum, default_value = "summary")]
        share: Share,
    },
    /// Revoke and remove this machine's saved session.
    Logout,
    /// Show the sign-in and the team in use.
    Status,
    /// Send the latest local GREEN/RED result per key to the team in use.
    Push {
        /// Report what would be sent without publishing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove the team's shared record for a reuse key (owner only).
    Rm { key: ReuseKey },
    /// Create, select and manage teams.
    Team {
        #[command(subcommand)]
        command: TeamCommand,
    },
    /// Manage CI tokens for the team in use (owner only).
    Token {
        #[command(subcommand)]
        command: TokenCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum TeamCommand {
    /// Create and use a new team.
    Create { name: String },
    /// List your teams and their IDs.
    List,
    /// Select a team by its name or ID.
    Use { name_or_id: String },
    /// Delete a team and its shared results (owner only).
    Delete { name_or_id: String },
    /// Issue a single-use invitation for the team in use (owner only).
    Invite,
    /// Accept an invitation and use the team.
    Join { code: String },
    /// List the members of the team in use.
    Members,
    /// Change a member's role in the team in use (owner only).
    Role {
        login: String,
        #[arg(value_enum)]
        role: Role,
    },
    /// Remove a member from the team in use (owner only).
    Remove {
        login: String,
        /// Also delete the results they published.
        #[arg(long)]
        purge: bool,
    },
    /// Leave the team in use.
    Leave,
}

#[derive(Debug, Subcommand)]
pub enum TokenCommand {
    /// Issue a CI token and show its value once.
    Add {
        name: String,
        /// Use `read` or `read,publish`.
        #[arg(long, value_enum, value_delimiter = ',', required = true)]
        scopes: Vec<Scope>,
    },
    /// List CI token names, scopes and use dates, never their values.
    List,
    /// Revoke a CI token by name.
    Revoke {
        name: String,
        /// Also delete the results it published.
        #[arg(long)]
        purge: bool,
    },
}

fn line(text: impl Display) -> Result<(), String> {
    writeln!(io::stdout().lock(), "{text}").map_err(|error| error.to_string())
}

fn output<T: Serialize>(
    json: bool,
    value: &T,
    text: impl FnOnce(&T) -> Result<(), String>,
) -> Result<(), String> {
    if json { print_json(value) } else { text(value) }
}

fn done(json: bool, text: &str) -> Result<(), String> {
    output(json, &json!({"ok": true}), |_| line(text))
}

async fn login(
    state: Option<&Path>,
    repo: Option<&Path>,
    share: Share,
    json: bool,
) -> Result<(), String> {
    let mut flow = remote::start_login().await?;
    let prompt = flow.prompt();
    writeln!(
        io::stderr().lock(),
        "Enter code {} at {} to sign in with GitHub.",
        prompt.user_code,
        prompt.verification_uri
    )
    .map_err(|error| error.to_string())?;
    if io::stderr().is_terminal()
        && let Err(error) = flow.open().await
    {
        let _ = writeln!(
            io::stderr().lock(),
            "Could not open the browser: {error} Open the link manually."
        );
    }
    loop {
        if let remote::DevicePoll::SignedIn(user) = flow.poll(state, repo, share).await? {
            break output(json, &user, |user| {
                line(format_args!("Signed in as {}.", user.login))
            });
        }
    }
}

fn scopes_text(scopes: &[Scope]) -> String {
    scopes
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

async fn status(state: Option<&Path>, repo: Option<&Path>, json: bool) -> Result<u8, String> {
    let status = remote::status(state, repo).await?;
    if json {
        print_json(&artifactize_core::inspect::remote_output(status.as_ref()))?;
    } else if let Some(status) = &status {
        let share = match status.share {
            Share::Summary => "summary",
            Share::Full => "full",
        };
        let token = match status.token_source {
            remote::TokenSource::Env => "environment",
            remote::TokenSource::File => "file",
            remote::TokenSource::None => "none",
        };
        line(format_args!(
            "Remote: {}\nShare: {share}\nToken: {token}",
            status.url
        ))?;
        match &status.connection {
            remote::Connection::SignedIn {
                principal,
                scopes,
                selected_team,
                ..
            } => {
                line(format_args!(
                    "Signed in as {principal} (scopes: {}).",
                    scopes_text(scopes)
                ))?;
                if let Some(team) = selected_team {
                    line(format_args!("Team: {} ({})", team.name, team.id))?;
                } else {
                    line(
                        "No team in use. Create or join a team, or run `artifactize remote team use`.",
                    )?;
                }
            }
            remote::Connection::SignedOut => line("Signed out. Run `artifactize remote login`.")?,
            remote::Connection::Refused { error } | remote::Connection::Unreachable { error } => {
                line(format_args!("Error: {error}"))?;
            }
        }
    } else {
        line("The remote review store is disabled.")?;
    }
    Ok(if status.is_some_and(|status| status.signed_in()) {
        0
    } else {
        UNAVAILABLE_EXIT
    })
}

pub(super) async fn execute(
    state: Option<&Path>,
    repo: Option<&Path>,
    command: RemoteCommand,
    json: bool,
) -> Result<u8, String> {
    match command {
        RemoteCommand::Login { share } => login(state, repo, share, json).await?,
        RemoteCommand::Logout => {
            remote::logout(state, repo).await?;
            output(json, &json!({"signedIn": false}), |_| {
                line("Signed out of the saved session.")
            })?;
        }
        RemoteCommand::Status => return status(state, repo, json).await,
        RemoteCommand::Push { dry_run } => {
            let report = artifactize_core::remote::push(state, repo, dry_run).await?;
            output(json, &report, |report| {
                line(format_args!(
                    "{} {}, already in the store {}, skipped {}.",
                    if dry_run { "Would push" } else { "Pushed" },
                    report.pushed,
                    report.existing,
                    report.skipped
                ))
            })?;
        }
        RemoteCommand::Rm { key } => {
            remote::management(state, repo)?.remove_record(&key).await?;
            done(json, "Removed the team's record.")?;
        }
        RemoteCommand::Team { command } => {
            team(remote::management(state, repo)?, command, json).await?
        }
        RemoteCommand::Token { command } => {
            token(remote::management(state, repo)?, command, json).await?
        }
    }
    Ok(0)
}

fn role_text(role: Role) -> &'static str {
    match role {
        Role::Owner => "owner",
        Role::Member => "member",
    }
}

fn team_line(team: &remote::Team) -> Result<(), String> {
    line(format_args!(
        "{}\t{}\t{}",
        team.id,
        team.name,
        role_text(team.role)
    ))
}

fn member_line(member: &remote::Member) -> Result<(), String> {
    line(format_args!("{}\t{}", member.login, role_text(member.role)))
}

async fn team(store: Management, command: TeamCommand, json: bool) -> Result<(), String> {
    match command {
        TeamCommand::Create { name } => output(json, &store.team_create(&name).await?, team_line),
        TeamCommand::List => output(json, &store.team_list().await?, |teams| {
            teams.iter().try_for_each(team_line)
        }),
        TeamCommand::Use { name_or_id } => {
            output(json, &store.team_use(&name_or_id).await?, team_line)
        }
        TeamCommand::Delete { name_or_id } => {
            store.team_delete(&name_or_id).await?;
            done(json, "Deleted the team and its shared results.")
        }
        TeamCommand::Invite => output(json, &store.team_invite().await?, |invite| {
            line(format_args!(
                "{} (single use, expires {})",
                invite.code, invite.expires_at
            ))
        }),
        TeamCommand::Join { code } => output(json, &store.team_join(&code).await?, team_line),
        TeamCommand::Members => output(json, &store.team_members().await?, |members| {
            members.iter().try_for_each(member_line)
        }),
        TeamCommand::Role { login, role } => {
            output(json, &store.team_role(&login, role).await?, member_line)
        }
        TeamCommand::Remove { login, purge } => {
            store.team_remove(&login, purge).await?;
            done(json, "Removed the member.")
        }
        TeamCommand::Leave => {
            store.team_leave().await?;
            done(json, "Left the team.")
        }
    }
}

async fn token(store: Management, command: TokenCommand, json: bool) -> Result<(), String> {
    match command {
        TokenCommand::Add { name, scopes } => {
            output(json, &store.token_add(&name, scopes).await?, |token| {
                line(&token.token)
            })
        }
        TokenCommand::List => output(json, &store.token_list().await?, |tokens| {
            line("NAME\tSCOPES\tCREATED\tLAST USED")?;
            for token in tokens {
                let last = token
                    .last_used_at
                    .map_or_else(|| "-".to_owned(), |time| time.to_string());
                line(format_args!(
                    "{}\t{}\t{}\t{last}",
                    token.name,
                    scopes_text(&token.scopes),
                    token.created_at
                ))?;
            }
            Ok(())
        }),
        TokenCommand::Revoke { name, purge } => {
            store.token_revoke(&name, purge).await?;
            done(json, "Revoked the CI token.")
        }
    }
}
