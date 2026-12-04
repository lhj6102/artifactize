//! Project the saved main conversation through its ancestry, not through file order alone.

use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    io::{self, Read},
    path::Path,
};

use serde::Deserialize;
use serde_json::value::RawValue;

use super::{Result, SAMPLE_BYTES};
use crate::{
    native::replay::Snapshot,
    platform::{
        self,
        files::{self, EntryName},
    },
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Rewind {
    resume_session_at: String,
    dropped_prompt_uuid: String,
}

pub(super) fn read_rewind(directory: &Path) -> Result<Option<Rewind>> {
    let read_error = |_| "Cannot read the Claude Code rewind point.";
    let optional = |error: io::Error| {
        if error.kind() == io::ErrorKind::NotFound {
            Ok(None)
        } else {
            Err(read_error(error).into())
        }
    };
    let directory = match platform::open_directory(directory) {
        Ok(directory) => directory,
        Err(error) => return optional(error),
    };
    let name = EntryName::new(OsStr::new("rewind.json")).expect("valid file name");
    let file = match files::open_entry(&directory, &name) {
        Ok(file) => file,
        Err(error) => return optional(error),
    };
    if !file.metadata().map_err(read_error)?.is_file() {
        return Err("Invalid Claude Code rewind point.".into());
    }
    let mut bytes = Vec::new();
    file.take(SAMPLE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(read_error)?;
    if bytes.len() as u64 > SAMPLE_BYTES {
        return Err("Invalid Claude Code rewind point.".into());
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| "Invalid Claude Code rewind point.".into())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    subtype: Option<&'a str>,
    #[serde(default)]
    is_meta: bool,
    #[serde(default)]
    is_sidechain: bool,
    uuid: Option<&'a str>,
    parent_uuid: Option<&'a str>,
    logical_parent_uuid: Option<&'a str>,
    leaf_uuid: Option<&'a str>,
    #[serde(default)]
    explicit: bool,
    #[serde(borrow)]
    message: Option<Message<'a>>,
}

#[derive(Deserialize)]
struct Message<'a> {
    id: Option<&'a str>,
    #[serde(borrow)]
    content: Option<&'a RawValue>,
}

impl Record<'_> {
    fn message(&self) -> bool {
        matches!(self.kind, "assistant" | "user")
    }

    fn compact(&self) -> bool {
        self.kind == "system" && self.subtype == Some("compact_boundary")
    }

    fn parent(&self) -> Option<&str> {
        if self.compact() {
            // The context resets here, but conversational display still has the earlier turns.
            self.logical_parent_uuid.or(self.parent_uuid)
        } else {
            self.parent_uuid
        }
    }

    fn reply(&self) -> Option<&str> {
        (self.kind == "assistant")
            .then(|| self.message.as_ref()?.id)
            .flatten()
    }

    fn prompt(&self) -> bool {
        if self.kind != "user" || self.is_meta {
            return false;
        }
        #[derive(Deserialize)]
        struct Block<'a> {
            #[serde(rename = "type")]
            kind: &'a str,
        }
        !self
            .message
            .as_ref()
            .and_then(|message| message.content)
            .and_then(|content| serde_json::from_str::<Vec<Block<'_>>>(content.get()).ok())
            .is_some_and(|blocks| blocks.iter().any(|block| block.kind == "tool_result"))
    }
}

pub(super) fn active<'a>(
    snapshot: &'a Snapshot,
    rewind: Option<&Rewind>,
    truncated: &mut bool,
) -> Vec<&'a [u8]> {
    let records: Vec<_> = snapshot
        .lines()
        .filter_map(|line| match serde_json::from_slice::<Record<'_>>(line) {
            Ok(record) if !record.is_sidechain => Some((line, record)),
            Ok(_) => None,
            Err(_) => {
                *truncated = true;
                None
            }
        })
        .collect();
    let by_id: HashMap<_, _> = records
        .iter()
        .enumerate()
        .filter_map(|(index, (_, record))| record.uuid.map(|id| (id, index)))
        .collect();
    let Some(mut leaf) = records
        .iter()
        .rposition(|(_, record)| record.uuid.is_some() && (record.message() || record.compact()))
    else {
        // Older linear transcripts carry no UUIDs. Newer structural records alone are not a conversation.
        return records
            .iter()
            .filter_map(|(line, record)| {
                (record.message() && record.uuid.is_none()).then_some(*line)
            })
            .collect();
    };
    if let Some(id) = records[leaf + 1..].iter().rev().find_map(|(_, record)| {
        (record.kind == "last-prompt" && record.explicit)
            .then_some(record.leaf_uuid)
            .flatten()
    }) {
        if let Some(&index) = by_id.get(id) {
            leaf = index;
        } else {
            *truncated = true;
            return Vec::new();
        }
    }
    let mut in_chain = vec![false; records.len()];
    let mut index = leaf;
    while let Some((_, record)) = records.get(index) {
        in_chain[index] = true;
        if rewind.is_some_and(|point| Some(point.dropped_prompt_uuid.as_str()) == record.uuid) {
            in_chain[index..].fill(false);
            match rewind.and_then(|point| by_id.get(point.resume_session_at.as_str())) {
                Some(&previous) if previous < index => {
                    leaf = previous;
                    index = previous;
                }
                _ => {
                    *truncated = true;
                    return Vec::new();
                }
            }
            continue;
        }
        let Some(parent) = record.parent() else {
            *truncated |= record.compact();
            break;
        };
        match by_id.get(parent) {
            Some(&previous) if previous < index => index = previous,
            _ => {
                *truncated = true;
                break;
            }
        }
    }
    // Claude saves each parallel tool use/result as a separate record of one reply.
    // Keep the same reply's siblings, but not side branches that grew into another reply.
    let replies: HashSet<_> = (0..=leaf)
        .filter(|&index| in_chain[index])
        .filter_map(|index| records[index].1.reply())
        .collect();
    let parents: Vec<_> = records
        .iter()
        .enumerate()
        .map(|(index, (_, record))| {
            record
                .parent()
                .and_then(|id| by_id.get(id).copied())
                .filter(|&parent| parent < index)
        })
        .collect();
    let mut alternate_reply = vec![false; records.len()];
    for index in (0..records.len()).rev() {
        if in_chain[index] {
            continue;
        }
        alternate_reply[index] |= records[index]
            .1
            .reply()
            .is_some_and(|id| !replies.contains(id));
        if alternate_reply[index]
            && let Some(parent) = parents[index]
        {
            alternate_reply[parent] = true;
        }
    }
    let mut grows_from_reply = vec![false; leaf + 1];
    let mut history = Vec::new();
    for index in 0..=leaf {
        let (line, record) = &records[index];
        grows_from_reply[index] = record.reply().is_some_and(|id| replies.contains(id))
            || (!in_chain[index]
                && !alternate_reply[index]
                && !record.prompt()
                && parents[index].is_some_and(|parent| grows_from_reply[parent]));
        if record.message() && (in_chain[index] || grows_from_reply[index]) {
            history.push(*line);
        }
    }
    history
}
