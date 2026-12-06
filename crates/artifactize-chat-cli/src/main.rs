//! Terminal client. Dropping a follow operation does not cancel the daemon's turn.
use artifactize_chat_client::{
    Attachment, Block, Client, Follow, Host, Item, Reply, Request, SessionId, Target, TurnState,
    settings::Plugin,
};
use artifactize_provider::names::{CustomBackendName, DirectBackend, HttpProvider, ModelId};
use clap::{Args, Parser, Subcommand};
use serde::Serialize;
use std::{
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};

mod settings;

#[derive(Parser)]
#[command(version, about = "Start and follow workspace conversations")]
struct Cli {
    /// Use the Chat daemon of the authenticated SSH account.
    #[arg(long, global = true)]
    host: Option<Host>,
    /// Explicit local Chat state directory, not the Verify directory.
    #[arg(long, global = true, conflicts_with = "host")]
    state_dir: Option<PathBuf>,
    /// Print structured output and follow events as JSON lines.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List sessions, optionally filtered by workspace or search terms.
    Ls {
        #[arg(long)]
        worktree: Option<PathBuf>,
        #[arg(long)]
        query: Option<String>,
    },
    /// Create a session, send its first message, then follow the turn.
    Run {
        workspace: PathBuf,
        message: String,
        #[command(flatten)]
        target: Choice,
        #[arg(long)]
        detach: bool,
    },
    /// Replay a session and subscribe to live changes until detached.
    Attach { session: SessionId },
    /// Send a message to an existing session. It runs even after this client exits.
    Send {
        session: SessionId,
        message: String,
        #[command(flatten)]
        target: Choice,
    },
    /// Read the saved conversation without following it.
    Logs { session: SessionId },
    /// List the projects and worktrees discovered by Chat.
    Projects,
    /// Change the workspace for future turns.
    Move {
        session: SessionId,
        workspace: PathBuf,
    },
    /// Delete an idle session and its conversation.
    Remove { session: SessionId },
    /// Stop the current turn and cancel any pending permission.
    Stop { session: SessionId },
    /// Answer a pending permission request.
    Permission {
        session: SessionId,
        request: String,
        option: String,
    },
    /// Manage coding agents and Workspace Trust.
    ChatAgent {
        #[command(subcommand)]
        command: settings::AgentCommand,
    },
    /// Run a built-in agent's own CLI sign-in on the Chat host.
    Login {
        agent: artifactize_chat_client::AgentId,
    },
    /// Sign a built-in agent's CLI out on the Chat host.
    Logout {
        agent: artifactize_chat_client::AgentId,
    },
    /// Probe one ACP agent's models and config options in isolation.
    Models {
        agent: artifactize_chat_client::AgentId,
    },
    /// Show the daemon's Chat catalog and saved trust, without starting agents.
    Doctor,
    /// Inspect or replace the user-wide plugin catalog.
    Plugins {
        #[arg(long)]
        configure: Option<PathBuf>,
    },
}

#[derive(Args)]
struct Choice {
    #[arg(long, conflicts_with = "backend")]
    agent: Option<artifactize_chat_client::AgentId>,
    #[arg(long, requires = "model")]
    backend: Option<String>,
    #[arg(long, requires = "backend")]
    model: Option<ModelId>,
    #[arg(long, requires = "model")]
    effort: Option<String>,
}
impl Choice {
    fn target(self) -> Result<Option<Target>, String> {
        if let Some(agent) = self.agent {
            return Ok(Some(Target::Acp {
                agent,
                config: Vec::new(),
            }));
        }
        let Some(backend) = self.backend else {
            return Ok(None);
        };
        let backend = match HttpProvider::named(&backend) {
            Some(provider) => DirectBackend::Builtin { provider },
            None => DirectBackend::Custom {
                name: backend.parse::<CustomBackendName>()?,
            },
        };
        Ok(Some(Target::Direct {
            backend,
            model: self.model.ok_or("Specify --model with --backend.")?,
            effort: self.effort,
        }))
    }
}

/// POSIX-style CLI status for interrupt (128 + SIGINT), shared on every OS.
const INTERRUPTED: u8 = 130;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let result = run(Cli::parse());
    tokio::select! {
        result = result => match result {
            Ok(exit) => ExitCode::from(exit),
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        },
        _ = artifactize_chat_client::platform::terminal::interrupt() => ExitCode::from(INTERRUPTED),
    }
}

async fn run(cli: Cli) -> Result<u8, String> {
    let client = match (cli.host, cli.state_dir) {
        (Some(host), _) => Client::remote(host),
        (None, Some(state)) => Client::local(state),
        (None, None) => Client::local_default().map_err(string)?,
    };
    let json = cli.json;
    match cli.command {
        Command::Ls { worktree, query } => {
            match request(
                &client,
                Request::Sessions {
                    worktree,
                    query,
                    with_archived: false,
                },
            )
            .await?
            {
                Reply::Sessions(sessions) if !json => {
                    for session in sessions {
                        line(&format!(
                            "{}\t{}\t{}",
                            session.id, session.label.project, session.title
                        ))?;
                    }
                }
                reply => output(&reply)?,
            }
        }
        Command::Run {
            workspace,
            message,
            target,
            detach,
        } => {
            let target = match target.target()? {
                Some(target) => Some(target),
                None => match request(
                    &client,
                    Request::DefaultTarget {
                        workspace: workspace.clone(),
                        branch: None,
                    },
                )
                .await?
                {
                    Reply::DefaultTarget(target) => target,
                    _ => return Err("Unexpected Chat target reply.".into()),
                },
            };
            if target.is_none() {
                return Err(
                    "No Chat target is available. Choose --agent or --backend and --model.".into(),
                );
            }
            let Reply::Session(session) = request(
                &client,
                Request::Create {
                    workspace,
                    branch: None,
                    target,
                },
            )
            .await?
            else {
                return Err("Unexpected Chat session reply.".into());
            };
            if json {
                output(&*session)?;
            } else {
                line(session.id.as_str())?;
            }
            send(&client, session.id.clone(), message, None, json).await?;
            if !detach {
                return follow(
                    client.attach(session.id.clone()).await.map_err(string)?,
                    json,
                    true,
                )
                .await;
            }
        }
        Command::Attach { session } => {
            return follow(client.attach(session).await.map_err(string)?, json, false).await;
        }
        Command::Send {
            session,
            message,
            target,
        } => send(&client, session, message, target.target()?, json).await?,
        Command::Logs { session } => {
            if let Reply::View(view) = request(&client, Request::Read { id: session }).await? {
                if json {
                    output(&*view)?;
                } else {
                    replay(&view)?;
                }
            } else {
                return Err("Unexpected Chat conversation reply.".into());
            }
        }
        Command::Projects => output(&request(&client, Request::Projects { launch: None }).await?)?,
        Command::Move { session, workspace } => output(
            &request(
                &client,
                Request::Move {
                    id: session,
                    workspace,
                },
            )
            .await?,
        )?,
        Command::Remove { session } => {
            output(&request(&client, Request::Remove { id: session }).await?)?
        }
        Command::Stop { session } => {
            output(&request(&client, Request::Stop { id: session }).await?)?
        }
        Command::Permission {
            session,
            request: permission,
            option,
        } => output(
            &request(
                &client,
                Request::Permission {
                    id: session,
                    request: permission,
                    choice: option,
                },
            )
            .await?,
        )?,
        Command::ChatAgent { command } => settings::agent(&client, command).await?,
        Command::Login { agent } => settings::login(&client, agent).await?,
        Command::Logout { agent } => output(
            &request(
                &client,
                Request::SignOut {
                    agent,
                    repo: std::env::current_dir().ok(),
                },
            )
            .await?,
        )?,
        Command::Models { agent } => output(
            &request(
                &client,
                Request::Probe {
                    agent,
                    refresh: true,
                },
            )
            .await?,
        )?,
        Command::Doctor => {
            let catalog = request(&client, Request::Catalog).await?;
            let trust = request(&client, Request::TrustList).await?;
            output(&serde_json::json!({"daemon":"ready","catalog":catalog,"trust":trust}))?;
        }
        Command::Plugins { configure } => {
            let operation = match configure {
                Some(json_file) => {
                    let bytes = std::fs::read(json_file).map_err(string)?;
                    let plugins: Vec<Plugin> = serde_json::from_slice(&bytes).map_err(string)?;
                    Request::ConfigurePlugins { plugins }
                }
                None => Request::Plugins,
            };
            output(&request(&client, operation).await?)?;
        }
    }
    Ok(0)
}

async fn request(client: &Client, request: Request) -> Result<Reply, String> {
    client.call(request).await.map_err(string)
}
async fn send(
    client: &Client,
    id: SessionId,
    text: String,
    target: Option<Target>,
    json: bool,
) -> Result<(), String> {
    match request(
        client,
        Request::Send {
            id,
            text,
            target,
            attachments: Vec::new(),
        },
    )
    .await?
    {
        Reply::Accepted if json => output(&Reply::Accepted),
        Reply::Accepted => Ok(()),
        Reply::TrustRequired(requirement) => {
            output(&*requirement)?;
            Err("Workspace Trust is required. Use chat-agent trust check and trust grant before resending.".into())
        }
        _ => Err("Unexpected Chat send reply.".into()),
    }
}
async fn follow(mut attachment: Attachment, json: bool, once: bool) -> Result<u8, String> {
    let mut end = None;
    let mut running = true;
    loop {
        let event = attachment.next().await.map_err(string)?;
        if json {
            output(&event)?;
        }
        match event {
            Follow::Replay { view, .. } => {
                if !json {
                    replay(&view)?;
                }
                running = view.session.running;
                end = view.turns.last().and_then(|last| match &last.state {
                    TurnState::Running | TurnState::WaitingPermission => None,
                    state => Some(code(state)),
                });
            }
            Follow::State { session, .. } => running = session.running,
            Follow::Change {
                item:
                    Item::TextDelta {
                        text,
                        thought: false,
                    },
                ..
            } if !json => text_out(&text)?,
            Follow::Change {
                item: Item::Block { block },
                ..
            } if !json => print_block(&block)?,
            Follow::Change {
                item: Item::TurnEnded { state },
                ..
            } => {
                if !json {
                    output(&state)?;
                }
                end = Some(code(&state));
            }
            Follow::Removed => return Ok(0),
            _ => {}
        }
        // An answer may already be in the replay before the SQLite owner publishes idle.
        // In that case the matching TurnEnded is behind our cursor, not another live event.
        if once
            && !running
            && let Some(end) = end
        {
            return Ok(end);
        }
    }
}
fn code(state: &TurnState) -> u8 {
    if matches!(state, TurnState::Completed) {
        0
    } else {
        1
    }
}
fn replay(view: &artifactize_chat_client::View) -> Result<(), String> {
    for turn in &view.turns {
        line(&format!("You: {}", turn.user))?;
        for block in &turn.blocks {
            print_block(block)?;
        }
        output(&turn.state)?;
    }
    Ok(())
}
fn print_block(block: &Block) -> Result<(), String> {
    match block {
        Block::Text { text } | Block::Notice { text } => line(text),
        Block::Thought { .. } => Ok(()),
        other => output(other),
    }
}
fn string(error: impl std::fmt::Display) -> String {
    error.to_string()
}
fn output(value: &impl Serialize) -> Result<(), String> {
    line(&serde_json::to_string(value).map_err(string)?)
}
fn line(text: &str) -> Result<(), String> {
    writeln!(io::stdout().lock(), "{text}").map_err(string)
}
fn text_out(text: &str) -> Result<(), String> {
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
        .map_err(string)
}
