//! CLI slash-command discovery projected onto ACP's command list.

use std::{borrow::Cow, collections::HashSet};

use artifactize_provider::claude_stream::{CommandHint, SlashCommand};
use serde::Serialize;
use serde_json::{Value, json};

// These commands need the CLI terminal or are not appropriate in Chat. In
// particular, command discovery never offers to change the CLI's own sign-in.
const UNSUPPORTED: &[&str] = &[
    "clear",
    "cost",
    "keybindings-help",
    "login",
    "logout",
    "output-style:new",
    "release-notes",
    "todos",
];

#[derive(Default)]
pub(super) struct Commands {
    cli: Vec<SlashCommand>,
    terminal: Vec<String>,
}

impl Commands {
    pub(super) fn new(cli: Vec<SlashCommand>) -> Self {
        Self {
            cli,
            terminal: Vec::new(),
        }
    }

    pub(super) fn update(&self) -> Value {
        update(available(&self.cli, &self.terminal))
    }

    pub(super) fn observe_terminal(&mut self, names: Vec<String>) -> Option<Value> {
        if self.terminal == names {
            return None;
        }
        let next = available(&self.cli, &names);
        let changed = next != available(&self.cli, &self.terminal);
        self.terminal = names;
        changed.then(|| update(next))
    }
}

#[derive(PartialEq, Eq, Serialize)]
struct Available<'a> {
    name: Cow<'a, str>,
    description: &'a str,
    input: Option<Input<'a>>,
}

#[derive(PartialEq, Eq, Serialize)]
struct Input<'a> {
    hint: Cow<'a, str>,
}

fn available<'a>(cli: &'a [SlashCommand], terminal: &[String]) -> Vec<Available<'a>> {
    let terminal: HashSet<_> = terminal.iter().map(|name| bare(name)).collect();
    let mut seen = HashSet::new();
    cli.iter()
        .filter_map(|command| {
            let raw = bare(&command.name);
            if UNSUPPORTED.contains(&raw) || terminal.contains(raw) {
                return None;
            }
            let name = raw.strip_suffix(" (MCP)").map_or_else(
                || Cow::Borrowed(raw),
                |prompt| Cow::Owned(format!("mcp:{prompt}")),
            );
            if name.is_empty() || name.contains(char::is_whitespace) || !seen.insert(name.clone()) {
                return None;
            }
            let input = command
                .argument_hint
                .as_ref()
                .map(|hint| match hint {
                    CommandHint::Text(text) => Cow::Borrowed(text.as_str()),
                    CommandHint::Words(words) => Cow::Owned(words.join(" ")),
                })
                .filter(|hint| !hint.is_empty())
                .map(|hint| Input { hint });
            Some(Available {
                name,
                description: command.description.as_deref().unwrap_or_default(),
                input,
            })
        })
        .collect()
}

fn bare(name: &str) -> &str {
    name.trim_start_matches('/')
}

fn update(commands: Vec<Available<'_>>) -> Value {
    json!({"sessionUpdate": "available_commands_update", "availableCommands": commands})
}
