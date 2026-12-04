use super::{output, request, string};
use artifactize_chat_client::{
    AgentId, Client, Reply, Request,
    platform::terminal,
    settings::{
        CustomAgent, LauncherFingerprint, LoginState, RegistryInstallSpec, TrustRequirement,
        TrustScope,
    },
};
use clap::Subcommand;
use std::{collections::BTreeMap, path::PathBuf, time::Duration};

#[derive(Subcommand)]
pub enum AgentCommand {
    List,
    Probe {
        agent: AgentId,
        #[arg(long)]
        refresh: bool,
    },
    Add {
        agent: AgentId,
        command: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long = "arg")]
        args: Vec<String>,
        #[arg(long = "env", value_parser = assignment)]
        env: Vec<(String, String)>,
    },
    Remove {
        agent: AgentId,
    },
    Registry,
    /// Install the exact descriptor in a JSON file after explicitly reviewing it.
    Install {
        descriptor: PathBuf,
    },
    Trust {
        #[command(subcommand)]
        command: TrustCommand,
    },
}

#[derive(Subcommand)]
pub enum TrustCommand {
    List,
    Check {
        agent: AgentId,
        workspace: PathBuf,
    },
    /// Grant a previously displayed requirement without silently approving changed launchers.
    Grant {
        workspace: PathBuf,
        requirement: PathBuf,
    },
    Revoke {
        agent: AgentId,
        scope: PathBuf,
    },
}

fn assignment(text: &str) -> Result<(String, String), String> {
    let (name, value) = text
        .split_once('=')
        .filter(|(name, _)| !name.is_empty())
        .ok_or("Expected NAME=VALUE.")?;
    Ok((name.to_owned(), value.to_owned()))
}

pub async fn agent(client: &Client, command: AgentCommand) -> Result<(), String> {
    let request_value = match command {
        AgentCommand::List => Request::Catalog,
        AgentCommand::Probe { agent, refresh } => Request::Probe { agent, refresh },
        AgentCommand::Add {
            agent: id,
            command,
            name,
            args,
            env,
        } => Request::AgentSave {
            agent: Box::new(CustomAgent {
                name: name.unwrap_or_else(|| id.to_string()),
                id,
                command,
                args,
                env: env.into_iter().collect(),
                secret_env_keys: Vec::new(),
                registry: None,
                entrypoint_sha256: None,
            }),
            secrets: BTreeMap::new(),
            remove_secrets: Vec::new(),
        },
        AgentCommand::Remove { agent } => Request::AgentRemove { agent },
        AgentCommand::Registry => Request::Registry,
        AgentCommand::Install { descriptor } => Request::Install {
            spec: Box::new(parse::<RegistryInstallSpec>(descriptor)?),
        },
        AgentCommand::Trust { command } => match command {
            TrustCommand::List => Request::TrustList,
            TrustCommand::Check { agent, workspace } => Request::TrustCheck { agent, workspace },
            TrustCommand::Grant {
                workspace,
                requirement,
            } => {
                let TrustRequirement {
                    agent_id,
                    scope,
                    fingerprint,
                    ..
                } = parse(requirement)?;
                let fingerprint: LauncherFingerprint = fingerprint;
                Request::TrustGrant {
                    agent: agent_id,
                    workspace,
                    scope,
                    fingerprint,
                }
            }
            TrustCommand::Revoke { agent, scope } => Request::TrustRevoke {
                agent,
                scope: parse::<TrustScope>(scope)?,
            },
        },
    };
    output(&request(client, request_value).await?)
}
fn parse<T: serde::de::DeserializeOwned>(file: PathBuf) -> Result<T, String> {
    serde_json::from_slice(&std::fs::read(file).map_err(string)?).map_err(string)
}

pub async fn login(client: &Client, agent: AgentId) -> Result<(), String> {
    /// Bound the polling of one native sign-in without tying daemon work to the SSH connection.
    const POLL: Duration = Duration::from_millis(250);
    let Reply::String(id) = request(
        client,
        Request::SignInStart {
            agent: agent.clone(),
            repo: std::env::current_dir().ok(),
            method: None,
        },
    )
    .await?
    else {
        return Err("Unexpected sign-in reply.".into());
    };
    let mut sent = false;
    loop {
        match request(client, Request::SignInState { id: id.clone() }).await? {
            Reply::Login(LoginState::Waiting | LoginState::Prompt { .. }) if sent => {}
            Reply::Login(LoginState::Waiting) => {}
            Reply::Login(LoginState::Prompt {
                url,
                by_hand: false,
            }) => {
                eprintln!("Open this sign-in URL to finish signing in:\n{url}");
                sent = true;
            }
            Reply::Login(LoginState::Prompt { url, by_hand: true }) => {
                eprintln!("Open this sign-in URL and paste the returned code on stdin:\n{url}");
                let Some(code) = terminal::read_line().await.map_err(string)? else {
                    request(client, Request::SignInCancel { id }).await?;
                    return Err("Sign-in code was not supplied.".into());
                };
                request(
                    client,
                    Request::SignInPaste {
                        id: id.clone(),
                        code: code.trim().to_owned(),
                    },
                )
                .await?;
                sent = true;
            }
            Reply::Login(LoginState::Completed) => {
                return super::line(&format!("{agent} is signed in on the host."));
            }
            Reply::Login(LoginState::Failed { message }) => return Err(message),
            _ => return Err("Unexpected sign-in status reply.".into()),
        }
        tokio::time::sleep(POLL).await;
    }
}
