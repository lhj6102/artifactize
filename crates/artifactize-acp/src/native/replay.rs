//! Bounded ACP history and fixed-size views of append-only native transcripts.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
};

use serde_json::Value;

use crate::wire::{LINE_BYTES, TURN_DISPLAY_EVENTS, TURN_PERSISTED_BYTES};

/// An unusually dense transcript can hit the ancestry index limit before its byte limit.
/// Allow many structural records per visible event without building an unbounded index.
const SNAPSHOT_RECORDS: usize = 16 * TURN_DISPLAY_EVENTS;

#[derive(Default)]
pub(super) struct Replay {
    pub(super) events: Vec<Value>,
    pub(super) truncated: bool,
    bytes: usize,
}

impl Replay {
    /// Keep all updates from one item together when applying the display budget.
    pub(super) fn push(&mut self, events: Vec<Value>) -> bool {
        let bytes = events
            .iter()
            .map(|event| {
                serde_json::to_vec(event)
                    .expect("JSON values serialize")
                    .len()
            })
            .sum::<usize>();
        if self.events.len() + events.len() > TURN_DISPLAY_EVENTS
            || self.bytes + bytes > TURN_PERSISTED_BYTES
        {
            self.truncated = true;
            return false;
        }
        self.bytes += bytes;
        self.events.extend(events);
        true
    }
}

pub(super) struct Snapshot {
    bytes: Vec<u8>,
    start: usize,
    end: usize,
    pub(super) truncated: bool,
}

impl Snapshot {
    pub(super) fn read(mut file: File) -> io::Result<Self> {
        let end = file.metadata()?.len();
        let start = end.saturating_sub(LINE_BYTES);
        // Include the preceding delimiter so a line exactly on the window edge is kept.
        let offset = start.saturating_sub(1);
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = Vec::new();
        file.take(end - offset).read_to_end(&mut bytes)?;
        let limit = bytes.len();
        let first = if start == 0 {
            0
        } else {
            bytes
                .iter()
                .position(|&b| b == b'\n')
                .map_or(limit, |i| i + 1)
        };
        let last = bytes
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(first, |i| i + 1);
        let last = last.max(first);
        let records = bytes[first..last]
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, byte)| **byte == b'\n')
            .nth(SNAPSHOT_RECORDS);
        let first = records.map_or(first, |(index, _)| first + index + 1);
        Ok(Self {
            bytes,
            start: first,
            end: last,
            truncated: first != 0 || limit != last || limit as u64 != end - offset,
        })
    }

    pub(super) fn lines(&self) -> impl Iterator<Item = &[u8]> {
        self.bytes[self.start..self.end]
            .split_inclusive(|&byte| byte == b'\n')
            .filter(|line| !line.iter().all(u8::is_ascii_whitespace))
    }
}
