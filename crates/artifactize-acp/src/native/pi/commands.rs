//! The bridge's built-ins and the native commands Pi expands itself.

use std::{
    collections::HashSet,
    io::{self, BufRead, BufReader},
    path::Path,
};

use serde::{Deserialize, de::IgnoredAny};
use serde_json::{Value, json};

use super::{
    Pi, Result, Turn,
    conversation::{text_chunk, title_update},
    rpc::{Command, Rpc},
};
use crate::platform;

#[derive(Clone, Copy)]
pub(super) enum Builtin {
    Compact,
    Autocompact,
    Export,
    Session,
    Name,
}

impl Builtin {
    const ALL: [Self; 5] = [
        Self::Compact,
        Self::Autocompact,
        Self::Export,
        Self::Session,
        Self::Name,
    ];

    fn details(self) -> (&'static str, &'static str, Option<&'static str>) {
        match self {
            Self::Compact => (
                "compact",
                "Manually compact the session context",
                Some("optional custom instructions"),
            ),
            Self::Autocompact => (
                "autocompact",
                "Toggle automatic context compaction",
                Some("on|off|toggle"),
            ),
            Self::Export => (
                "export",
                "Export session to an HTML file in the session cwd",
                None,
            ),
            Self::Session => (
                "session",
                "Show session stats (messages, tokens, cost, session file)",
                None,
            ),
            Self::Name => ("name", "Set session display name", Some("<name>")),
        }
    }

    pub(super) fn invocation(blocks: &[Value]) -> Option<(Self, &str)> {
        if blocks.iter().any(|block| block["type"] == "image") {
            return None;
        }
        let text = blocks.iter().find(|block| block["type"] == "text")?["text"]
            .as_str()?
            .trim()
            .strip_prefix('/')?;
        let (name, args) = text.split_once(' ').unwrap_or((text, ""));
        Self::ALL
            .into_iter()
            .find(|command| command.details().0 == name)
            .map(|command| (command, args))
    }
}

pub(super) async fn available(rpc: &mut Rpc) -> Value {
    let native: Value = rpc
        .query(Command::GetCommands, drop)
        .await
        .unwrap_or_default();
    let commands = native["commands"]
        .as_array()
        .or_else(|| native["data"]["commands"].as_array());
    let native = commands.into_iter().flatten().filter_map(|entry| {
        let name = entry["name"].as_str()?.trim();
        let source = entry["source"].as_str().unwrap_or_default();
        if name.is_empty() || source == "extension" {
            return None;
        }
        let description = entry["description"].as_str().unwrap_or_default().trim();
        let description = if description.is_empty() {
            let location = entry["location"].as_str().unwrap_or_default();
            match (source, location) {
                ("", "") => "(command)".to_owned(),
                ("", part) | (part, "") => format!("({part})"),
                (source, location) => format!("({source}:{location})"),
            }
        } else {
            description.to_owned()
        };
        Some((name, json!({"name":name, "description":description})))
    });
    let builtins = Builtin::ALL.into_iter().map(|command| {
        let (name, description, hint) = command.details();
        let mut entry = json!({"name":name, "description":description});
        if let Some(hint) = hint {
            entry["input"] = json!({"hint":hint});
        }
        (name, entry)
    });
    let mut seen = HashSet::new();
    let available: Vec<_> = native
        .chain(builtins)
        .filter_map(|(name, entry)| seen.insert(name).then_some(entry))
        .collect();
    json!({"sessionUpdate":"available_commands_update", "availableCommands":available})
}

impl Pi {
    pub(super) async fn run_builtin(
        &mut self,
        command: Builtin,
        args: &str,
        turn: &Turn,
    ) -> Result<&'static str> {
        let result = match command {
            Builtin::Compact => self.compact(&arguments(args).join(" ")).await,
            Builtin::Autocompact => {
                self.autocompact(arguments(args).first().map(String::as_str))
                    .await
            }
            Builtin::Export => self.export().await,
            Builtin::Session => self
                .rpc
                .request(Command::GetSessionStats, json!({}))
                .await
                .map(|stats: Value| format_stats(&stats)),
            Builtin::Name => self.rename(&arguments(args).join(" "), turn).await,
        };
        let refresh_usage = matches!(command, Builtin::Compact) && result.is_ok();
        let text = result.unwrap_or_else(|error| match command {
            Builtin::Export => format!("Export failed: {error}"),
            _ => format!("/{} failed: {error}", command.details().0),
        });
        turn.update(text_chunk("agent_message_chunk", text))?;
        if refresh_usage {
            self.publish_usage(turn).await;
        }
        Ok("end_turn")
    }

    async fn compact(&mut self, instructions: &str) -> Result<String> {
        let instructions = instructions.trim();
        let (fields, header) = if instructions.is_empty() {
            (json!({}), "Compaction completed.")
        } else {
            (
                json!({"customInstructions":instructions}),
                "Compaction completed. (custom instructions applied)",
            )
        };
        let reply: Value = self.rpc.request(Command::Compact, fields).await?;
        let mut text = header.to_owned();
        if let Some(tokens) = reply["tokensBefore"].as_number() {
            text.push_str(&format!("\nTokens before: {tokens}"));
        }
        if let Some(summary) = reply["summary"].as_str().filter(|text| !text.is_empty()) {
            text.push_str("\n\n");
            text.push_str(summary);
        }
        Ok(text)
    }

    async fn rename(&mut self, name: &str, turn: &Turn) -> Result<String> {
        let name = name.trim();
        if name.is_empty() {
            return Ok("Usage: /name <name>".into());
        }
        if let Err(error) = self
            .rpc
            .request::<IgnoredAny>(Command::SetSessionName, json!({"name":name}))
            .await
        {
            let hint = if error
                .to_string()
                .to_ascii_lowercase()
                .contains("set_session_name")
            {
                " This requires a newer pi version that supports `set_session_name` in RPC mode."
            } else {
                ""
            };
            return Ok(format!("Failed to set session name: {error}{hint}"));
        }
        self.title = Some(name.to_owned());
        turn.update(title_update(name.to_owned()))?;
        Ok(format!("Session name set: {name}"))
    }

    async fn autocompact(&mut self, mode: Option<&str>) -> Result<String> {
        let enabled = match mode.map(|mode| mode.to_ascii_lowercase()).as_deref() {
            Some("on" | "true" | "enable" | "enabled") => true,
            Some("off" | "false" | "disable" | "disabled") => false,
            _ => {
                let state: Value = self.rpc.request(Command::GetState, json!({})).await?;
                !state["autoCompactionEnabled"].as_bool().unwrap_or(false)
            }
        };
        self.rpc
            .request::<IgnoredAny>(Command::SetAutoCompaction, json!({"enabled":enabled}))
            .await?;
        let status = if enabled { "enabled" } else { "disabled" };
        Ok(format!("Auto-compaction {status}."))
    }

    async fn export(&mut self) -> Result<String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct ExportState {
            session_file: Option<String>,
            message_count: Option<u64>,
        }

        const NO_MESSAGES: &str =
            "Nothing to export yet (no session messages). Send a prompt first.";
        let state: ExportState = self.rpc.request(Command::GetState, json!({})).await?;
        let Some(file) = state.session_file.filter(|file| !file.is_empty()) else {
            return Ok(NO_MESSAGES.into());
        };
        if state.message_count.unwrap_or(0) == 0 {
            return Ok(NO_MESSAGES.into());
        }
        let file = self
            .cwd
            .join(platform::external_path(&file).map_err(|e| e.to_string())?);
        // Older Pi versions fail export with an uncorrelated error if there is no JSONL to read.
        match crate::task::blocking(move || has_session_content(&file)).await {
            Ok(Ok(true)) => {}
            Ok(Ok(false)) => {
                return Ok(
                    "Nothing to export yet (empty session file). Send a prompt first.".into(),
                );
            }
            Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(NO_MESSAGES.into());
            }
            _ => {
                return Ok(
                    "Couldn't read session file for export. Try sending a prompt first.".into(),
                );
            }
        }
        let safe_id: String = self
            .session_id
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-') {
                    ch
                } else {
                    '_'
                }
            })
            .collect();
        let output = self.cwd.join(format!("pi-session-{safe_id}.html"));
        let output = platform::os_unicode(output.as_os_str())
            .ok_or("Pi RPC export paths must be Unicode.")?;
        let reply: Value = self
            .rpc
            .request(Command::ExportHtml, json!({"outputPath":output}))
            .await?;
        let path = reply["path"].as_str().filter(|path| !path.is_empty());
        Ok(path.map_or_else(
            || "Export failed: no output path returned by pi.".into(),
            |path| format!("Session exported: {}", display_path(path)),
        ))
    }
}

fn has_session_content(path: &Path) -> io::Result<bool> {
    for line in BufReader::new(platform::open_regular(path)?).lines() {
        if !line?.trim().is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn display_path(text: &str) -> String {
    platform::external_path(text)
        .map_or_else(|_| text.to_owned(), |path| platform::path_text(&path))
}

fn format_stats(stats: &Value) -> String {
    let mut lines = Vec::new();
    if let Some(id) = stats["sessionId"].as_str().filter(|id| !id.is_empty()) {
        lines.push(format!("Session: {id}"));
    }
    if let Some(path) = stats["sessionFile"]
        .as_str()
        .filter(|path| !path.is_empty())
    {
        lines.push(format!("Session file: {}", display_path(path)));
    }
    if let Some(count) = stats["totalMessages"].as_number() {
        lines.push(format!("Messages: {count}"));
    }
    if let Some(cost) = stats["cost"].as_number() {
        lines.push(format!("Cost: {cost}"));
    }
    let tokens = &stats["tokens"];
    let counts = [
        ("input", "in"),
        ("output", "out"),
        ("cacheRead", "cache read"),
        ("cacheWrite", "cache write"),
        ("total", "total"),
    ]
    .into_iter()
    .filter_map(|(key, label)| {
        tokens[key]
            .as_number()
            .map(|value| format!("{label} {value}"))
    })
    .collect::<Vec<_>>();
    if !counts.is_empty() {
        lines.push(format!("Tokens: {}", counts.join(", ")));
    }
    if lines.is_empty() {
        format!("Session stats:\n{stats:#}")
    } else {
        lines.join("\n")
    }
}

/// Match pi-acp's quoted arguments for the bridge's built-ins; leave native prompts untouched.
fn arguments(text: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    for ch in text.chars() {
        match quote {
            Some(end) if ch == end => quote = None,
            Some(_) => current.push(ch),
            None if matches!(ch, '\'' | '"') => quote = Some(ch),
            None if matches!(ch, ' ' | '\t') => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            None => current.push(ch),
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}
