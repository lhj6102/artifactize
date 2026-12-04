//! Read Pi's native JSONL store without running the CLI for discovery.

use std::{
    collections::{BTreeSet, HashMap},
    ffi::OsStr,
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use serde::Deserialize;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::{
    native::{
        SavedSession,
        replay::{Replay, Snapshot},
    },
    platform::{
        self,
        files::{self, EntryName},
    },
};

use super::{
    Result,
    conversation::{Conversation, Message},
};

/// Only the newest transcripts are sampled, independently of how long each is.
const DISCOVERY_SESSIONS: usize = 200;
/// A short head finds the session header and initial prompt; the tail finds recent names.
const SAMPLE_BYTES: u64 = 64 * 1024;
/// A title is a list label, not the whole original prompt.
const TITLE_BYTES: usize = 240;

#[derive(Deserialize)]
struct Header {
    #[serde(rename = "type")]
    kind: String,
    id: String,
    version: Option<u32>,
    #[serde(deserialize_with = "platform::path_serde::deserialize_external")]
    cwd: PathBuf,
}

impl Header {
    fn matches(&self, id: &str, workspace: &File) -> bool {
        self.kind == "session"
            && self.id == id
            && self.cwd.is_absolute()
            && platform::same_directory(workspace, &self.cwd).unwrap_or(false)
    }
}

pub(super) fn resume_session(current_file: Option<&str>, cwd: &Path, id: &str) -> Result<PathBuf> {
    match find_in(&directories(cwd), cwd, id) {
        Ok((path, _, _)) => Ok(path),
        Err(_) => find_session(
            current_file.ok_or("Pi did not report its session directory.")?,
            id,
            cwd,
        ),
    }
}

pub(super) fn find_session(current_file: &str, id: &str, cwd: &Path) -> Result<PathBuf> {
    let session_file =
        platform::external_path(current_file).map_err(|_| "Invalid Pi session path.")?;
    let session_file = resolve(&session_file, cwd, platform::home_directory().as_deref());
    let dir = session_file
        .parent()
        .ok_or("Invalid Pi session directory.")?;
    find_in(&[dir.to_owned()], cwd, id).map(|(path, _, _)| path)
}

fn find_in(paths: &[PathBuf], cwd: &Path, id: &str) -> Result<(PathBuf, File, Header)> {
    let workspace =
        platform::open_verified_worktree(cwd).map_err(|_| "Cannot open the Pi workspace.")?;
    // The native header is authoritative for the project because Pi's directory spelling can collide.
    paths
        .iter()
        .find_map(|dir| {
            let directory = platform::open_directory(dir).ok()?;
            platform::read_dir(&directory)
                .ok()?
                .filter_map(std::result::Result::ok)
                .find_map(|entry| {
                    let name = entry.file_name();
                    if file_id(&name) != Some(id) {
                        return None;
                    }
                    let file = open(&directory, &name)?;
                    let header = header(&file)?;
                    header
                        .matches(id, &workspace)
                        .then(|| (dir.join(name), file, header))
                })
        })
        .ok_or_else(|| "Pi session is not available in this workspace.".into())
}

fn header(file: &File) -> Option<Header> {
    let mut reader = BufReader::new(file).take(SAMPLE_BYTES);
    let mut line = Vec::new();
    reader.read_until(b'\n', &mut line).ok()?;
    line.ends_with(b"\n")
        .then(|| serde_json::from_slice(&line).ok())
        .flatten()
}

pub(in crate::native) fn list(cwd: &Path) -> Result<Vec<SavedSession>> {
    list_in(&directories(cwd), cwd)
}

pub(in crate::native) fn replay(cwd: &Path, id: &str) -> Result<Replay> {
    replay_in(&directories(cwd), cwd, id)
}

fn directories(cwd: &Path) -> Vec<PathBuf> {
    let home = platform::home_directory();
    let env = |name| {
        platform::environment::var(name)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .map(|path| resolve(&path, cwd, home.as_deref()))
    };
    if let Some(dir) = env("PI_CODING_AGENT_SESSION_DIR") {
        return vec![dir];
    }
    let agent = env("PI_CODING_AGENT_DIR")
        .or_else(|| home.as_ref().map(|path| path.join(".pi").join("agent")));
    // Match Pi's project-over-global sessionDir setting. It directs only this read;
    // it does not supply any command, arguments or environment for the native CLI.
    let local = cwd.join(".pi");
    if let Some(dir) = configured_sessions(&local) {
        return vec![resolve(&dir, cwd, home.as_deref())];
    }
    let Some(agent) = agent else {
        return Vec::new();
    };
    if let Some(dir) = configured_sessions(&agent) {
        let actual = resolve(&dir, cwd, home.as_deref());
        let compatible = resolve(&dir, &agent, home.as_deref());
        if actual == compatible {
            return vec![actual];
        }
        // Older pi-acp launches discovered relative global stores from the agent directory.
        return vec![actual, compatible];
    }
    default_directories(&agent, cwd)
}

fn resolve(path: &Path, cwd: &Path, home: Option<&Path>) -> PathBuf {
    if let Some(home) = home
        && let Ok(tail) = path.strip_prefix("~")
    {
        return home.join(tail);
    }
    cwd.join(path)
}

fn configured_sessions(directory: &Path) -> Option<PathBuf> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Settings {
        session_dir: String,
    }
    let file = files::open_regular(&directory.join("settings.json")).ok()?;
    let mut bytes = Vec::new();
    file.take(SAMPLE_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > SAMPLE_BYTES {
        return None;
    }
    let settings: Settings = serde_json::from_slice(&bytes).ok()?;
    let path = platform::external_path(&settings.session_dir).ok()?;
    (!path.as_os_str().is_empty()).then_some(path)
}

fn default_directories(agent: &Path, cwd: &Path) -> Vec<PathBuf> {
    let canonical = platform::canonicalize(cwd).ok();
    let mut directories = Vec::new();
    for spelling in [Some(cwd), canonical.as_deref()].into_iter().flatten() {
        if let Some(name) = platform::paths::pi_session_directory_name(spelling) {
            let path = agent.join("sessions").join(name);
            if !directories.contains(&path) {
                directories.push(path);
            }
        }
    }
    directories
}

fn list_in(paths: &[PathBuf], cwd: &Path) -> Result<Vec<SavedSession>> {
    let workspace =
        platform::open_verified_worktree(cwd).map_err(|_| "Cannot open the Pi workspace.")?;
    let mut newest = BTreeSet::new();
    for (index, path) in paths.iter().enumerate() {
        let directory = match platform::open_directory(path) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Err("Cannot open the Pi session directory.".into()),
        };
        let files =
            platform::read_dir(&directory).map_err(|_| "Cannot list the Pi session directory.")?;
        for entry in files.filter_map(std::result::Result::ok) {
            let name = entry.file_name();
            if file_id(&name).is_none() {
                continue;
            }
            let Some(file) = open(&directory, &name) else {
                continue;
            };
            let Ok(modified) = file.metadata().and_then(|metadata| metadata.modified()) else {
                continue;
            };
            newest.insert((modified, index, name));
            if newest.len() > DISCOVERY_SESSIONS {
                newest.pop_first();
            }
        }
    }
    let mut seen = BTreeSet::new();
    Ok(newest
        .into_iter()
        .rev()
        .filter_map(|(modified, index, name)| {
            let directory = platform::open_directory(&paths[index]).ok()?;
            let file = open(&directory, &name)?;
            let (id, title) = sample(file, file_id(&name)?, &workspace)?;
            seen.insert(id.clone()).then(|| SavedSession {
                id,
                title,
                updated_at: OffsetDateTime::from(modified).format(&Rfc3339).ok(),
            })
        })
        .collect())
}

fn file_id(name: &OsStr) -> Option<&str> {
    let (_, id) = name.to_str()?.strip_suffix(".jsonl")?.split_once('_')?;
    (!id.is_empty()).then_some(id)
}

fn open(directory: &File, name: &OsStr) -> Option<File> {
    let file = files::open_entry(directory, &EntryName::new(name)?).ok()?;
    file.metadata().ok()?.is_file().then_some(file)
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Entry {
    Message {
        message: Preview,
    },
    SessionInfo {
        name: Option<String>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
enum Preview {
    User {
        content: PreviewContent,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PreviewContent {
    Text(String),
    Blocks(Vec<PreviewBlock>),
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum PreviewBlock {
    Text {
        text: String,
    },
    #[serde(other)]
    Other,
}

impl PreviewContent {
    fn title(self) -> Option<String> {
        match self {
            Self::Text(text) => short_title(&text),
            Self::Blocks(blocks) => blocks.into_iter().find_map(|block| match block {
                PreviewBlock::Text { text } => short_title(&text),
                PreviewBlock::Other => None,
            }),
        }
    }
}

fn sample(mut file: File, id: &str, workspace: &File) -> Option<(String, Option<String>)> {
    let size = file.metadata().ok()?.len();
    let mut head = Vec::new();
    (&mut file).take(SAMPLE_BYTES).read_to_end(&mut head).ok()?;
    let mut lines = head.split(|&byte| byte == b'\n');
    let header: Header = serde_json::from_slice(lines.next()?).ok()?;
    if !header.matches(id, workspace) {
        return None;
    }

    let mut tail = Vec::new();
    let mut tail_lines = None;
    if size > SAMPLE_BYTES {
        lines.next_back(); // The head can end inside a record.
        file.seek(SeekFrom::Start(size - SAMPLE_BYTES)).ok()?;
        file.take(SAMPLE_BYTES).read_to_end(&mut tail).ok()?;
        let mut lines = tail.split(|&byte| byte == b'\n');
        lines.next(); // The tail can start inside a record.
        tail_lines = Some(lines);
    }
    let (mut name, mut prompt) = (None, None);
    for line in lines.chain(tail_lines.into_iter().flatten()) {
        match serde_json::from_slice::<Entry>(line) {
            Ok(Entry::SessionInfo { name: title }) => name = title.as_deref().and_then(short_title),
            Ok(Entry::Message {
                message: Preview::User { content },
            }) if prompt.is_none() => {
                prompt = content.title();
            }
            _ => {}
        }
    }
    Some((header.id, name.or(prompt)))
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryEntry<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    id: Option<&'a str>,
    parent_id: Option<&'a str>,
    #[serde(borrow)]
    message: Option<&'a serde_json::value::RawValue>,
}

fn replay_in(paths: &[PathBuf], cwd: &Path, id: &str) -> Result<Replay> {
    let (_, file, header) = find_in(paths, cwd, id)?;
    let snapshot = Snapshot::read(file).map_err(|_| "Cannot read the Pi transcript.")?;
    let mut history = Replay::default();
    history.truncated = snapshot.truncated;
    let entries: Vec<_> = snapshot
        .lines()
        .filter_map(
            |line| match serde_json::from_slice::<HistoryEntry<'_>>(line) {
                Ok(entry) if entry.kind != "session" => Some(entry),
                Ok(_) => None,
                Err(_) => {
                    history.truncated = true;
                    None
                }
            },
        )
        .collect();
    let by_id: HashMap<_, _> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| entry.id.map(|id| (id, index)))
        .collect();
    let indices = if header.version == Some(1) || by_id.is_empty() {
        // Version 1 is linear. Some old session files also have no IDs at all.
        (0..entries.len()).collect::<Vec<_>>()
    } else {
        let mut path = Vec::new();
        let leaf = entries.iter().rposition(|entry| entry.id.is_some());
        let mut next = leaf;
        while let Some(index) = next {
            path.push(index);
            next = entries[index]
                .parent_id
                .and_then(|parent| match by_id.get(parent) {
                    Some(&previous) if previous < index => Some(previous),
                    _ => {
                        history.truncated = true;
                        None
                    }
                });
        }
        path.reverse();
        path
    };
    let mut conversation = Conversation::default();
    for index in indices {
        let entry = &entries[index];
        if entry.kind != "message" {
            continue;
        }
        let Some(message) = entry
            .message
            .and_then(|raw| serde_json::from_str::<Message>(raw.get()).ok())
        else {
            history.truncated = true;
            continue;
        };
        let mut updates = conversation.replay_message(message, cwd);
        // Each saved entry is one message: its chunks name it, so two of one role stay two.
        if let Some(id) = entry.id {
            for update in &mut updates {
                if update["sessionUpdate"]
                    .as_str()
                    .is_some_and(|kind| kind.ends_with("_chunk"))
                {
                    update["messageId"] = serde_json::json!(id);
                }
            }
        }
        if !history.push(updates) {
            break;
        }
    }
    Ok(history)
}

#[cfg(test)]
mod tests;
