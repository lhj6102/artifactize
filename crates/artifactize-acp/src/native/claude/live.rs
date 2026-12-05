//! Claude Code's own live-process records. An unreadable identity is not evidence of a live session.

use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

use serde::Deserialize;
use uuid::Uuid;

use super::sessions::config_dir;
use crate::{
    launcher::Sources,
    platform::{
        self,
        files::{self, EntryName},
    },
};

/// One live record is normally a few hundred bytes, even with endpoints and workspace metadata.
const RECORD_BYTES: u64 = 64 * 1024;

pub(in crate::native) fn fork_live(cwd: &Path, id: &str) -> bool {
    let Ok(id) = Uuid::try_parse(id) else {
        return false;
    };
    let sessions = || {
        let root = config_dir(cwd)?;
        let sources = Sources::discover(Some(cwd)).ok()?;
        let root = sources.resolve(&root).ok()?;
        sources.resolve(&root.join("sessions")).ok()
    };
    sessions()
        .is_some_and(|directory| fork_live_in(&directory, cwd, id, platform::process_start_token))
}

fn fork_live_in(
    sessions: &Path,
    cwd: &Path,
    id: Uuid,
    process_start: impl Fn(u32) -> Option<String>,
) -> bool {
    let Ok(workspace) = platform::open_verified_worktree(cwd) else {
        return false;
    };
    let Ok(directory) = platform::launch_source::open_absolute(sessions) else {
        return false;
    };
    let Ok(entries) = platform::read_dir(&directory) else {
        return false;
    };
    entries.filter_map(std::result::Result::ok).any(|entry| {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|name| name.strip_suffix(".json"))
            .and_then(|stem| stem.parse::<u32>().ok())
        else {
            return false;
        };
        if pid == 0 {
            return false;
        }
        let Some(record) = EntryName::new(&name)
            .and_then(|name| files::open_entry(&directory, &name).ok())
            .and_then(read_record)
        else {
            return false;
        };
        record.pid.is_none_or(|reported| reported == pid)
            && Uuid::try_parse(&record.session_id).ok() == Some(id)
            && record.cwd.is_absolute()
            && platform::same_directory(&workspace, &record.cwd).unwrap_or(false)
            && record
                .proc_start_ft
                .or(record.proc_start)
                .is_some_and(|token| process_start(pid).is_some_and(|live| token.matches(&live)))
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    pid: Option<u32>,
    session_id: String,
    #[serde(deserialize_with = "platform::path_serde::deserialize_external")]
    cwd: PathBuf,
    proc_start: Option<StartToken>,
    proc_start_ft: Option<StartToken>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StartToken {
    Text(String),
    Number(u64),
}

impl StartToken {
    fn matches(&self, live: &str) -> bool {
        match self {
            Self::Text(text) => text == live,
            Self::Number(number) => live.parse::<u64>().ok() == Some(*number),
        }
    }
}

fn read_record(file: File) -> Option<Record> {
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > RECORD_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(RECORD_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > RECORD_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

#[cfg(test)]
mod tests;
