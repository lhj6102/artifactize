//! Read Pi's native JSONL store without running the CLI for discovery.

use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use serde::Deserialize;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::{
    native::SavedSession,
    platform::{
        self,
        files::{self, EntryName},
    },
};

use super::Result;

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

pub(super) fn find_session(current_file: &str, id: &str, cwd: &Path) -> Result<PathBuf> {
    let session_file =
        platform::external_path(current_file).map_err(|_| "Invalid Pi session path.")?;
    let dir = session_file
        .parent()
        .filter(|path| path.is_absolute())
        .ok_or("Invalid Pi session directory.")?;
    let directory =
        platform::open_directory(dir).map_err(|_| "Cannot open the Pi session directory.")?;
    let files =
        platform::read_dir(&directory).map_err(|_| "Cannot list the Pi session directory.")?;
    let workspace =
        platform::open_verified_worktree(cwd).map_err(|_| "Cannot open the Pi workspace.")?;
    // Only the exactly named candidate can reach the header check. The header is
    // authoritative for the project because Pi's directory spelling can collide.
    files
        .filter_map(std::result::Result::ok)
        .find_map(|entry| {
            let name = entry.file_name();
            if file_id(&name) != Some(id) {
                return None;
            }
            let file = open(&directory, &name)?;
            let header = header(file)?;
            header.matches(id, &workspace).then(|| dir.join(name))
        })
        .ok_or_else(|| "Pi session is not available in this workspace.".into())
}

fn header(file: File) -> Option<Header> {
    let mut reader = BufReader::new(file).take(SAMPLE_BYTES);
    let mut line = Vec::new();
    reader.read_until(b'\n', &mut line).ok()?;
    line.ends_with(b"\n")
        .then(|| serde_json::from_slice(&line).ok())
        .flatten()
}

pub(in crate::native) fn list(cwd: &Path) -> Result<Vec<SavedSession>> {
    let home = platform::home_directory();
    let env = |name| {
        platform::environment::var(name)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .map(|path| resolve(&path, cwd, home.as_deref()))
    };
    let dirs = if let Some(dir) = env("PI_CODING_AGENT_SESSION_DIR") {
        vec![dir]
    } else {
        let agent = env("PI_CODING_AGENT_DIR")
            .or_else(|| home.as_ref().map(|path| path.join(".pi").join("agent")));
        let Some(agent) = agent else {
            return Ok(Vec::new());
        };
        if let Some(dir) = configured_sessions(&agent, cwd, home.as_deref()) {
            vec![dir]
        } else {
            default_directories(&agent, cwd)
        }
    };
    list_in(&dirs, cwd)
}

fn resolve(path: &Path, cwd: &Path, home: Option<&Path>) -> PathBuf {
    if let Some(home) = home
        && let Ok(tail) = path.strip_prefix("~")
    {
        return home.join(tail);
    }
    cwd.join(path)
}

fn configured_sessions(agent: &Path, cwd: &Path, home: Option<&Path>) -> Option<PathBuf> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Settings {
        session_dir: String,
    }
    // Only owner-controlled settings can direct discovery to another store. Repo settings
    // are not a discovery root; the running Pi process reports its actual directory on open.
    let file = files::open_regular(&agent.join("settings.json")).ok()?;
    let mut bytes = Vec::new();
    file.take(SAMPLE_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > SAMPLE_BYTES {
        return None;
    }
    let settings: Settings = serde_json::from_slice(&bytes).ok()?;
    let path = platform::external_path(&settings.session_dir).ok()?;
    (!path.as_os_str().is_empty()).then(|| resolve(&path, cwd, home))
}

fn default_directories(agent: &Path, cwd: &Path) -> Vec<PathBuf> {
    let canonical = platform::canonicalize(cwd).ok();
    let mut directories = Vec::new();
    for spelling in [Some(cwd), canonical.as_deref()].into_iter().flatten() {
        if let Some(text) = platform::os_unicode(spelling.as_os_str()) {
            let slug = text
                .strip_prefix(['/', '\\'])
                .unwrap_or(text)
                .replace(['/', '\\', ':'], "-");
            let path = agent.join("sessions").join(format!("--{slug}--"));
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

#[cfg(test)]
mod tests;
