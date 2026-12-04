use std::{collections::HashSet, time::Duration};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};

use super::{
    Session, Turn, events,
    rpc::{self, Rpc},
    session::native_path,
};
use crate::wire::{CONFIG_TIMEOUT, FINAL_ANSWER_BYTES};

mod mcp;
mod status;

/// Skill discovery must not hold up the next ACP request when the app-server is busy.
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(2);
/// Keep the skill list small both in the completion picker and in chat.
const MAX_SKILLS: usize = 128;
/// Bound the text of the list independently of how many skills Codex reports.
const SKILL_TEXT_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy)]
pub(super) enum Command {
    Mcp,
    Skills,
    Status,
    Review,
    ReviewBranch,
    ReviewCommit,
    Compact,
    Rename,
}

const COMMANDS: [Command; 8] = [
    Command::Mcp,
    Command::Skills,
    Command::Status,
    Command::Review,
    Command::ReviewBranch,
    Command::ReviewCommit,
    Command::Compact,
    Command::Rename,
];

struct CommandInfo {
    name: &'static str,
    description: &'static str,
    hint: Option<&'static str>,
}

impl Command {
    fn info(self) -> CommandInfo {
        let (name, description, hint) = match self {
            Self::Mcp => (
                "mcp",
                "Show the status of the MCP servers, or reconnect them.",
                Some("[reconnect]"),
            ),
            Self::Skills => ("skills", "List available skills.", None),
            Self::Status => (
                "status",
                "Display session configuration and token usage.",
                None,
            ),
            Self::Review => (
                "review",
                "Review uncommitted changes, or review with custom instructions.",
                Some("optional review instructions"),
            ),
            Self::ReviewBranch => (
                "review-branch",
                "Review changes relative to a base branch.",
                Some("branch name"),
            ),
            Self::ReviewCommit => (
                "review-commit",
                "Review a specific commit.",
                Some("commit sha"),
            ),
            Self::Compact => (
                "compact",
                "Summarize conversation to avoid hitting the context limit.",
                None,
            ),
            Self::Rename => ("rename", "Rename the current session.", Some("new name")),
        };
        CommandInfo {
            name,
            description,
            hint,
        }
    }

    pub(super) fn parse(blocks: &[Value]) -> Option<Action<'_>> {
        let first = blocks.first()?;
        if first["type"] != "text" {
            return None;
        }
        let text = first["text"]
            .as_str()?
            .trim()
            .strip_prefix('/')?
            .trim_start();
        let (name, arg) = text.split_at(text.find(char::is_whitespace).unwrap_or(text.len()));
        let cmd = COMMANDS
            .into_iter()
            .find(|cmd| cmd.info().name.eq_ignore_ascii_case(name))?;
        let arg = arg.trim();
        let action = match (cmd, arg) {
            (Self::ReviewBranch | Self::ReviewCommit | Self::Rename, "") => {
                let info = cmd.info();
                Action::Answer(format!(
                    r#"Command "/{}" requires {}."#,
                    info.name,
                    info.hint.expect("a required argument has a hint")
                ))
            }
            (Self::Compact, _) => Action::Compact,
            (Self::Review, "") => Action::Review(Review::UncommittedChanges),
            (Self::Review, instructions) => Action::Review(Review::Custom { instructions }),
            (Self::ReviewBranch, branch) => Action::Review(Review::BaseBranch { branch }),
            (Self::ReviewCommit, sha) => Action::Review(Review::Commit { sha, title: None }),
            (Self::Status, _) => Action::Local(Local::Status),
            (Self::Skills, _) => Action::Local(Local::Skills),
            (Self::Mcp, "") => Action::Local(Local::Mcp),
            (Self::Mcp, rest) if rest.eq_ignore_ascii_case("reconnect") => {
                Action::Answer("Reconnecting MCP servers is not available here.".into())
            }
            (Self::Mcp, _) => {
                Action::Answer(r#"Command "/mcp" accepts no arguments, or `reconnect`."#.into())
            }
            (Self::Rename, name) => Action::Local(Local::Rename(name)),
        };
        Some(action)
    }
}

pub(super) enum Action<'a> {
    Answer(String),
    Local(Local<'a>),
    Compact,
    Review(Review<'a>),
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(super) enum Review<'a> {
    UncommittedChanges,
    Custom {
        instructions: &'a str,
    },
    BaseBranch {
        branch: &'a str,
    },
    Commit {
        sha: &'a str,
        title: Option<&'a str>,
    },
}

pub(super) enum Local<'a> {
    Status,
    Skills,
    Mcp,
    Rename(&'a str),
}

impl Local<'_> {
    pub(super) async fn answer<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
        self,
        rpc: &mut Rpc<R, W>,
        session: &mut Session,
        turn: &Turn,
    ) -> super::Result<String> {
        let mut client = Client {
            rpc,
            session,
            turn,
            sent_title: false,
        };
        let result: rpc::Result<String> = match self {
            Self::Status => status::read(&mut client).await,
            Self::Skills => {
                let params = skill_params(client.session);
                client
                    .call::<SkillList>("skills/list", params)
                    .await
                    .map(|list| {
                        let mut skills = list
                            .unique()
                            .map(|skill| format!("- {}: {}", skill.name, skill.description()))
                            .peekable();
                        if skills.peek().is_none() {
                            "No skills configured.".into()
                        } else {
                            std::iter::once("Available skills:".to_owned())
                                .chain(skills)
                                .collect::<Vec<_>>()
                                .join("\n")
                        }
                    })
            }
            Self::Mcp => mcp::read(&mut client).await,
            Self::Rename(name) => {
                let params = json!({"threadId": client.session.id, "name": name});
                match client.call::<Value>("thread/name/set", params).await {
                    Ok(_) => {
                        let state = &mut client.session.state;
                        let changed = state.rename(name).unwrap_or(false);
                        if (changed || !client.sent_title)
                            && let Some(update) = state.title_update()
                        {
                            turn.update(update)?;
                        }
                        Ok(format!(
                            "Session renamed to {}.",
                            state.title().unwrap_or(name)
                        ))
                    }
                    Err(error) => Err(error),
                }
            }
        };
        match result {
            Ok(text) => Ok(text),
            Err(rpc::Error::Update(message)) => Err(message),
            Err(error) => Ok(format!("Codex command failed: {error}")),
        }
    }
}

struct Client<'a, R, W> {
    rpc: &'a mut Rpc<R, W>,
    session: &'a mut Session,
    turn: &'a Turn,
    sent_title: bool,
}

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin> Client<'_, R, W> {
    async fn call<T: DeserializeOwned>(
        &mut self,
        method: &'static str,
        params: Value,
    ) -> rpc::Result<T> {
        let (thread, state) = (&self.session.id, &mut self.session.state);
        self.rpc
            .call_observing(method, params, CONFIG_TIMEOUT, |method, params| {
                state
                    .observe(thread, method, params)
                    .map_or(Ok(()), |update| {
                        self.sent_title |= update["sessionUpdate"] == "session_info_update";
                        self.turn.update(update)
                    })
            })
            .await
    }
}

pub(super) fn message(turn: &Turn, text: &str) -> super::Result<&'static str> {
    let text = &text[..text.floor_char_boundary(FINAL_ANSWER_BYTES)];
    turn.update(events::chunk("agent_message_chunk", text))?;
    Ok("end_turn")
}

pub(super) async fn available<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    rpc: &mut Rpc<R, W>,
    session: &mut Session,
) -> Value {
    let builtins = COMMANDS.into_iter().map(|cmd| {
        let CommandInfo { name, description, hint } = cmd.info();
        json!({"name": name, "description": description, "input": hint.map(|hint| json!({"hint": hint}))})
    });
    let params = skill_params(session);
    let (thread, state) = (&session.id, &mut session.state);
    let skills: SkillList = rpc
        .call_observing(
            "skills/list",
            params,
            DISCOVERY_TIMEOUT,
            |method, params| {
                let _ = state.observe(thread, method, params);
                Ok(())
            },
        )
        .await
        .unwrap_or_default();
    let skills = skills.unique().map(|skill| {
        json!({"name": format!("${}", skill.name), "description": skill.description(), "input": null})
    });
    let commands: Vec<_> = builtins.chain(skills).collect();
    json!({"sessionUpdate": "available_commands_update", "availableCommands": commands})
}

fn skill_params(session: &Session) -> Value {
    let cwd = native_path(&session.cwd).expect("session open validated that the cwd is Unicode");
    json!({"cwds": [cwd]})
}

#[derive(Default, Deserialize)]
struct SkillList {
    data: Vec<Skills>,
}

impl SkillList {
    fn unique(self) -> impl Iterator<Item = Skill> {
        let mut seen = HashSet::new();
        let mut remaining = SKILL_TEXT_BYTES;
        self.data
            .into_iter()
            .flat_map(|entry| entry.skills)
            .filter(move |skill| {
                let bytes = skill.name.len() + skill.description().len();
                if skill.name.is_empty() || !seen.insert(skill.name.clone()) || bytes > remaining {
                    return false;
                }
                remaining -= bytes;
                true
            })
            .take(MAX_SKILLS)
    }
}

#[derive(Deserialize)]
struct Skills {
    skills: Vec<Skill>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Skill {
    name: String,
    description: Option<String>,
    short_description: Option<String>,
}

impl Skill {
    fn description(&self) -> &str {
        self.short_description
            .as_deref()
            .or(self.description.as_deref())
            .unwrap_or(&self.name)
    }
}
