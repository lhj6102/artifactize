//! Claude Code's project transcripts and their ACP replay.

use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use artifactize_provider::claude_stream::{Line, UserBlock, UserContent};
use serde::Deserialize;
use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

mod branches;

use super::{Result, Updates};
use crate::{
    native::{
        SavedSession,
        replay::{Replay, Snapshot},
    },
    platform::{
        self,
        files::{self, EntryName},
    },
    wire::FINAL_ANSWER_BYTES,
};

/// Only the newest transcripts are sampled, independently of how long each is.
const DISCOVERY_SESSIONS: usize = 200;
/// A short head finds the initial prompt and cwd; a short tail finds recent titles.
const SAMPLE_BYTES: u64 = 64 * 1024;
/// ACP session titles are list labels, not copies of saved prompts.
const TITLE_BYTES: usize = 240;
/// Claude abbreviates encoded project paths beyond this many UTF-16 units.
const PROJECT_SLUG_UNITS: usize = 200;

pub(super) fn config_dir(cwd: &Path) -> Option<PathBuf> {
    platform::environment::var("CLAUDE_CONFIG_DIR")
        .filter(|path| !path.is_empty())
        .map(|path| cwd.join(path))
        .or_else(|| platform::home_directory().map(|home| home.join(".claude")))
}

pub(in crate::native) fn list(cwd: &Path) -> Result<Vec<SavedSession>> {
    match config_dir(cwd) {
        Some(root) => list_in(&root, cwd),
        None => Ok(Vec::new()),
    }
}

fn list_in(root: &Path, cwd: &Path) -> Result<Vec<SavedSession>> {
    let workspace = platform::open_verified_worktree(cwd)
        .map_err(|_| "Cannot open the Claude Code workspace.")?;
    let mut sessions = BTreeSet::new();
    let directories = project_directories(root, cwd);
    for (index, path) in directories.iter().enumerate() {
        let directory = match platform::open_directory(path) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Err("Cannot open the Claude Code project sessions directory.".into()),
        };
        let entries = platform::read_dir(&directory)
            .map_err(|_| "Cannot list Claude Code project sessions.")?;
        for entry in entries.filter_map(std::result::Result::ok) {
            let name = entry.file_name();
            let Some(id) = file_id(&name) else { continue };
            let Some(file) = open(&directory, &name) else {
                continue;
            };
            let Ok(modified) = file.metadata().and_then(|metadata| metadata.modified()) else {
                continue;
            };
            sessions.insert((modified, index, name, id));
            if sessions.len() > DISCOVERY_SESSIONS {
                sessions.pop_first();
            }
        }
    }
    let mut seen = BTreeSet::new();
    Ok(sessions
        .into_iter()
        .rev()
        .filter_map(|(modified, index, name, id)| {
            let directory = platform::open_directory(&directories[index]).ok()?;
            let mut file = open(&directory, &name)?;
            let title = sample(&mut file, &workspace, id)?;
            seen.insert(id).then(|| SavedSession {
                id: id.hyphenated().to_string(),
                title,
                updated_at: OffsetDateTime::from(modified).format(&Rfc3339).ok(),
            })
        })
        .collect())
}

fn project_directories(root: &Path, cwd: &Path) -> Vec<PathBuf> {
    let canonical = platform::canonicalize(cwd).ok();
    let mut directories = Vec::new();
    for spelling in [Some(cwd), canonical.as_deref()].into_iter().flatten() {
        if let Some(text) = platform::os_unicode(spelling.as_os_str()) {
            let path = root.join("projects").join(slug(text));
            if !directories.contains(&path) {
                directories.push(path);
            }
        }
    }
    directories
}

fn slug(path: &str) -> String {
    // JavaScript's non-Unicode regexp replaces each non-ASCII UTF-16 unit, even a surrogate.
    let encoded: String = path
        .encode_utf16()
        .map(|unit| {
            u8::try_from(unit)
                .ok()
                .filter(u8::is_ascii_alphanumeric)
                .map_or('-', char::from)
        })
        .collect();
    if encoded.len() <= PROJECT_SLUG_UNITS {
        return encoded;
    }
    // Claude uses a signed 31-based string hash with an unsigned magnitude in base 36.
    let hash = path.encode_utf16().fold(0i32, |hash, unit| {
        hash.wrapping_mul(31).wrapping_add(i32::from(unit))
    });
    let mut suffix = Vec::new();
    let mut value = hash.unsigned_abs();
    loop {
        suffix.push(char::from_digit(value % 36, 36).expect("base-36 digit"));
        value /= 36;
        if value == 0 {
            break;
        }
    }
    let suffix: String = suffix.into_iter().rev().collect();
    format!("{}-{suffix}", &encoded[..PROJECT_SLUG_UNITS])
}

fn file_id(name: &OsStr) -> Option<Uuid> {
    Uuid::try_parse(name.to_str()?.strip_suffix(".jsonl")?).ok()
}

fn open(directory: &File, name: &OsStr) -> Option<File> {
    let file = files::open_entry(directory, &EntryName::new(name)?).ok()?;
    file.metadata().ok()?.is_file().then_some(file)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Metadata {
    #[serde(rename = "type")]
    kind: String,
    cwd: Option<String>,
    session_id: Option<String>,
    custom_title: Option<String>,
    ai_title: Option<String>,
    last_prompt: Option<String>,
    message: Option<TitleMessage>,
    #[serde(default)]
    is_meta: bool,
    #[serde(default)]
    is_sidechain: bool,
}

#[derive(Deserialize)]
struct TitleMessage {
    content: TitleContent,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TitleContent {
    Text(String),
    Blocks(Vec<TitleBlock>),
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum TitleBlock {
    Text {
        text: String,
    },
    #[serde(other)]
    Other,
}

impl TitleContent {
    fn first_text(self) -> Option<String> {
        match self {
            Self::Text(text) => short_title(&text),
            Self::Blocks(blocks) => blocks.into_iter().find_map(|block| match block {
                TitleBlock::Text { text } => short_title(&text),
                TitleBlock::Other => None,
            }),
        }
    }
}

fn sample(file: &mut File, workspace: &File, id: Uuid) -> Option<Option<String>> {
    let size = file.metadata().ok()?.len();
    let mut head = Vec::new();
    (&mut *file)
        .take(SAMPLE_BYTES)
        .read_to_end(&mut head)
        .ok()?;
    let start = size.saturating_sub(SAMPLE_BYTES);
    let mut tail = Vec::new();
    if size > SAMPLE_BYTES {
        file.seek(SeekFrom::Start(start)).ok()?;
        (&mut *file)
            .take(SAMPLE_BYTES)
            .read_to_end(&mut tail)
            .ok()?;
    }
    let first = records(&head, false, size > SAMPLE_BYTES);
    let last = records(&tail, start != 0, false);
    let mut belongs = false;
    let (mut custom, mut ai, mut prompt, mut first_prompt) = (None, None, None, None);
    for entry in first.chain(last) {
        if entry.is_sidechain
            || entry
                .session_id
                .as_deref()
                .is_some_and(|text| Uuid::try_parse(text).ok() != Some(id))
        {
            continue;
        }
        if !belongs && let Some(cwd) = entry.cwd {
            let path = platform::external_path(&cwd).ok()?;
            if !path.is_absolute() || !platform::same_directory(workspace, &path).unwrap_or(false) {
                return None;
            }
            belongs = true;
        }
        match entry.kind.as_str() {
            "custom-title" => custom = entry.custom_title.as_deref().and_then(short_title),
            "ai-title" => ai = entry.ai_title.as_deref().and_then(short_title),
            "last-prompt" => prompt = entry.last_prompt.as_deref().and_then(short_title),
            "user" if first_prompt.is_none() && !entry.is_meta => {
                first_prompt = entry
                    .message
                    .and_then(|message| message.content.first_text());
            }
            _ => {}
        }
    }
    belongs.then_some(custom.or(ai).or(first_prompt).or(prompt))
}

fn records(bytes: &[u8], partial_head: bool, partial_tail: bool) -> impl Iterator<Item = Metadata> {
    let mut lines = bytes.split(|&byte| byte == b'\n');
    if partial_head {
        lines.next();
    }
    if partial_tail {
        lines.next_back();
    }
    lines.filter_map(|line| serde_json::from_slice(line).ok())
}

fn short_title(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| {
        text[..text.floor_char_boundary(TITLE_BYTES)]
            .chars()
            .map(|ch| if ch.is_control() { ' ' } else { ch })
            .collect()
    })
}

pub(in crate::native) fn replay(cwd: &Path, id: &str) -> Result<Replay> {
    let root = config_dir(cwd).ok_or("Cannot locate the Claude Code configuration directory.")?;
    replay_in(&root, cwd, id)
}

fn replay_in(root: &Path, cwd: &Path, id: &str) -> Result<Replay> {
    let id = Uuid::try_parse(id).map_err(|_| "Invalid Claude Code session ID.")?;
    let name = OsString::from(format!("{id}.jsonl"));
    let workspace = platform::open_verified_worktree(cwd)
        .map_err(|_| "Cannot open the Claude Code workspace.")?;
    let (file, project) = project_directories(root, cwd)
        .into_iter()
        .find_map(|path| {
            let directory = platform::open_directory(&path).ok()?;
            let mut file = open(&directory, &name)?;
            sample(&mut file, &workspace, id)?;
            Some((file, path))
        })
        .ok_or("Claude Code session is not available in this workspace.")?;
    let rewind = branches::read_rewind(&project.join(id.hyphenated().to_string()))?;
    read_history(file, cwd, rewind.as_ref())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedLine {
    #[serde(default)]
    is_sidechain: bool,
    #[serde(default)]
    is_meta: bool,
    #[serde(default)]
    is_compact_summary: bool,
    /// The saved line's own ID: each user line is one message.
    #[serde(default)]
    uuid: Option<String>,
    /// What the transcript keeps of an MCP result beside its text, such as its resource links.
    #[serde(default)]
    mcp_meta: Option<Value>,
    /// What the transcript keeps of any other tool's result, such as the diff an edit applied.
    #[serde(default)]
    tool_use_result: Option<Value>,
    #[serde(flatten)]
    line: Line,
}

fn read_history(file: File, cwd: &Path, rewind: Option<&branches::Rewind>) -> Result<Replay> {
    let snapshot = Snapshot::read(file).map_err(|_| "Cannot read the Claude Code transcript.")?;
    let mut history = Replay::default();
    let mut truncated = snapshot.truncated;
    let mut updates = Updates::default();
    let lines = branches::active(&snapshot, rewind, &mut truncated);
    let mut emit = |event| {
        history
            .push(vec![event])
            .then_some(())
            .ok_or_else(|| "Claude Code replay reached its display limit.".into())
    };
    for bytes in lines {
        let Ok(mut saved) = serde_json::from_slice::<SavedLine>(bytes) else {
            truncated = true;
            continue;
        };
        // The live stream carries the same MCP fields in the tool result's sidecar.
        if let (Line::User(user), Some(meta)) = (
            &mut saved.line,
            saved.mcp_meta.take().or(saved.tool_use_result.take()),
        ) {
            user.tool_use_result.get_or_insert(meta);
        }
        if saved.is_sidechain || saved.is_compact_summary {
            continue;
        }
        // A user line is one message; an assistant message spans the lines of its blocks.
        let message = match &saved.line {
            Line::User(_) => saved.uuid.clone(),
            Line::Assistant(assistant) => assistant
                .message
                .id
                .as_ref()
                .map(|id| id.as_str().to_owned()),
            _ => None,
        };
        let mut emit = |mut event: Value| {
            if let Some(message) = &message
                && event["sessionUpdate"]
                    .as_str()
                    .is_some_and(|kind| kind.ends_with("_chunk"))
            {
                event["messageId"] = json!(message);
            }
            emit(event)
        };
        let projected = (|| {
            match saved.line {
                Line::User(ref user) if !saved.is_meta => {
                    match &user.message.content {
                        UserContent::Text(text) => user_text(text, &mut emit)?,
                        UserContent::Blocks(blocks) => {
                            for block in blocks {
                                match block {
                                    UserBlock::Text { text } => user_text(text, &mut emit)?,
                                    UserBlock::Image { source } => {
                                        if let Some(image) = user_image(source) {
                                            emit(image)?;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    updates.line(saved.line, cwd, &mut emit)?;
                }
                line @ (Line::User(_) | Line::Assistant(_)) => {
                    updates.line(line, cwd, &mut emit)?
                }
                _ => {}
            }
            Ok::<_, super::Error>(())
        })();
        if projected.is_err() {
            history.truncated |= truncated;
            return Ok(history);
        }
    }
    let _ = updates.finish("end_turn", emit);
    history.truncated |= truncated;
    Ok(history)
}

/// A pasted image Claude Code saved inline; one it saved as a URL stays a link, never fetched.
fn user_image(source: &Value) -> Option<Value> {
    let content = match source["type"].as_str()? {
        "base64" => json!({"type": "image", "mimeType": source["media_type"].as_str()?,
            "data": source["data"].as_str()?}),
        "url" => json!({"type": "resource_link", "uri": source["url"].as_str()?, "name": "Image"}),
        _ => return None,
    };
    Some(json!({"sessionUpdate": "user_message_chunk", "content": content}))
}

fn user_text(mut text: &str, mut emit: impl FnMut(Value) -> Result<()>) -> Result<()> {
    while !text.is_empty() {
        let (chunk, rest) = text.split_at(text.floor_char_boundary(FINAL_ANSWER_BYTES));
        emit(
            json!({"sessionUpdate":"user_message_chunk", "content":{"type":"text", "text":chunk}}),
        )?;
        text = rest;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
