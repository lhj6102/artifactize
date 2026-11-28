//! Chat's append-only per-session conversation.
mod events;
use crate::{platform, types::SessionId};
pub use events::*;
use rig_core::message::{AssistantContent, Message, ToolResultContent, UserContent};
use std::{
    fs::File,
    io::{BufRead, BufReader, Write},
    path::Path,
};

pub(crate) struct Recorder {
    id: SessionId,
    file: Option<File>,
    send: usize,
    inventory: artifactize_provider::secret::Inventory,
    observer: Option<std::sync::Arc<tokio::sync::Notify>>,
}
impl Recorder {
    pub(crate) fn chat(
        state: &Path,
        path: &Path,
        id: &crate::types::SessionId,
        send: usize,
    ) -> Result<Self, String> {
        use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
        match platform::open_no_follow(std::fs::File::options().read(true).append(true), path) {
            Ok(mut file) => {
                file.lock().map_err(|error| error.to_string())?;
                let end = file
                    .seek(SeekFrom::End(0))
                    .map_err(|error| error.to_string())?;
                if end > 0 {
                    file.seek(SeekFrom::End(-1))
                        .map_err(|error| error.to_string())?;
                    let mut last = [0];
                    file.read_exact(&mut last)
                        .map_err(|error| error.to_string())?;
                    if last != *b"\n" {
                        file.seek(SeekFrom::Start(0))
                            .map_err(|error| error.to_string())?;
                        let mut bytes = Vec::new();
                        file.read_to_end(&mut bytes)
                            .map_err(|error| error.to_string())?;
                        let len = bytes
                            .iter()
                            .rposition(|&byte| byte == b'\n')
                            .map_or(0, |at| at + 1);
                        if Event::parse(&bytes[len..]).is_ok() {
                            // Complete final JSONL event missing only its trailing newline:
                            // preserve it cleanly rather than truncating a valid event away.
                            file.write_all(b"\n")
                                .and_then(|()| file.flush())
                                .map_err(|error| error.to_string())?;
                        } else {
                            file.set_len(len as u64)
                                .map_err(|error| error.to_string())?;
                        }
                    }
                }
                file.unlock().map_err(|error| error.to_string())?;
                Ok(Self {
                    id: id.clone(),
                    file: Some(file),
                    send,
                    inventory: crate::inventory(state),
                    observer: None,
                })
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let file = create(path)?;
                Ok(Self {
                    id: id.clone(),
                    file: Some(file),
                    send,
                    inventory: crate::inventory(state),
                    observer: None,
                })
            }
            Err(error) => Err(error.to_string()),
        }
    }

    pub(crate) fn check_saved(&self) -> Result<(), String> {
        if self.file.is_some() {
            Ok(())
        } else {
            Err("Could not save the Chat transcript.".into())
        }
    }

    pub fn id(&self) -> &SessionId {
        &self.id
    }
    pub fn observe(&mut self, observer: std::sync::Arc<tokio::sync::Notify>) {
        self.observer = Some(observer);
    }
    pub fn notify(&self) {
        if let Some(observer) = &self.observer {
            observer.notify_waiters();
        }
    }
    pub fn event(&mut self, mut kind: Kind) {
        if !self.inventory.is_empty() {
            let mut payload = serde_json::to_value(&kind).expect("Chat events encode as JSON");
            if self.inventory.scrub_json(&mut payload) {
                let Ok(safe) = serde_json::from_value(payload) else {
                    return;
                };
                kind = safe;
            }
        }
        if let Some(file) = &mut self.file
            && write_event(file, Some(self.send), kind).is_err()
        {
            self.file = None;
        } else {
            self.notify();
        }
    }
    /// One message of `turn`; `repair` marks the prompt that asked for the verdict again.
    pub(crate) fn message(&mut self, turn: usize, message: &Message, repair: bool) {
        if self.file.is_none() {
            return;
        }
        self.event(Kind::Message(MessageEvent::new(
            turn,
            message.clone(),
            repair,
            Vec::new(),
            None,
        )));
    }

    /// The message of tool results that `turn` sends, with whether each failed.
    pub(crate) fn tool_results(&mut self, turn: usize, message: &Message, failed: &[bool]) {
        if self.file.is_none() {
            return;
        }
        self.event(Kind::Message(MessageEvent::new(
            turn,
            message.clone(),
            false,
            failed.to_vec(),
            None,
        )));
    }
}
/// A successful flush is the single write boundary for both headers and later events.
fn write_event(file: &mut File, send: Option<usize>, kind: Kind) -> std::io::Result<()> {
    let event = Event {
        kind,
        send,
        at: Some(crate::broker::now()),
    };
    let mut line = serde_json::to_vec(&event).expect("session events are JSON");
    line.push(b'\n');
    file.lock()?;
    let result = file.write_all(&line).and_then(|()| file.flush());
    let unlocked = file.unlock();
    result.and(unlocked)
}

/// A new owner-only session file in an owner-only session store.
fn create(path: &Path) -> Result<File, String> {
    let directory = path.parent().expect("a session file has a directory");
    platform::create_private_dir_all(directory).map_err(|e| e.to_string())?;
    if !platform::is_private_dir(directory).map_err(|e| e.to_string())? {
        return Err(format!(
            "{} must have owner-only permissions.",
            crate::platform::path_text(directory)
        ));
    }
    let file = platform::open_no_follow(
        platform::private_options().append(true).create_new(true),
        path,
    )
    .map_err(|e| e.to_string())?;
    platform::restrict_file(&file).map_err(|e| e.to_string())?;
    Ok(file)
}

pub struct Conversation {
    events: Vec<Event>,
    cursor: u64,
}
impl Conversation {
    pub fn late_task_results(&self) -> Vec<Message> {
        use std::collections::{BTreeMap, BTreeSet};
        let mut ended = BTreeSet::new();
        let mut results = BTreeMap::new();
        for event in &self.events {
            match &event.kind {
                Kind::Answer(_) => {
                    ended.insert(event.send);
                }
                Kind::Task(task) if ended.contains(&event.send) => {
                    if let Some(result) = &task.result {
                        results.insert(&task.id, (&task.tool, result));
                    }
                }
                _ => {}
            }
        }
        results
            .into_values()
            .map(|(tool, result)| {
                Message::assistant(format!(
                    "The previously detached MCP task for {tool} completed. Tool result: {result}"
                ))
            })
            .collect()
    }

    pub fn cursor(&self) -> u64 {
        self.cursor
    }

    pub fn events(&self) -> &[Event] {
        &self.events
    }
    /// Read a session file; `None` when it does not exist. A last line cut short by a crash
    /// is left out.
    pub fn load(path: &Path) -> Result<Option<Self>, String> {
        let file = match platform::open_no_follow(File::options().read(true), path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(format!(
                    "Cannot read {}: {error}",
                    crate::platform::path_text(path)
                ));
            }
        };
        if !file.metadata().map_err(|e| e.to_string())?.is_file() {
            return Err(format!(
                "{} is not a regular file.",
                crate::platform::path_text(path)
            ));
        }
        let frames = read_frames(file, path, 0)?;
        let cursor = frames.last().map_or(0, |(offset, _)| *offset);
        Ok(Some(Self {
            events: frames.into_iter().map(|(_, event)| event).collect(),
            cursor,
        }))
    }

    pub fn sends(&self) -> usize {
        self.events
            .iter()
            .filter(|event| matches!(event.kind, Kind::Send(_)))
            .count()
    }

    /// Every message in order, the review's and its follow-ups', ready to send again. Tool
    /// calls anywhere in the history whose turn stopped before answering get an error result
    /// right after that assistant message, preserving any already-recorded `ToolOutcome` results
    /// so switching from a stopped or interrupted turn to ACP and later back to Direct API never
    /// drops saved tool outcomes or sends unanswered `ToolCall`s to Anthropic/OpenAI.
    pub fn history(&self) -> Result<Vec<Message>, String> {
        enum HistoryEntry {
            Message(Message),
            ToolOutcome(Message),
        }

        let mut raw = Vec::new();
        let mut in_chat_turn = false;
        let mut saw_assistant_text_in_turn = false;
        let mut delivered_in_turn: std::collections::BTreeMap<
            (usize, usize, crate::types::DeliveryBlock),
            String,
        > = std::collections::BTreeMap::new();
        let flush_delivered = |raw: &mut Vec<HistoryEntry>,
                               in_chat: bool,
                               saw: &mut bool,
                               delivered: &mut std::collections::BTreeMap<
            (usize, usize, crate::types::DeliveryBlock),
            String,
        >| {
            if in_chat && !*saw && !delivered.is_empty() {
                let text = delivered
                    .values()
                    .map(String::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                if !text.trim().is_empty() {
                    *saw = true;
                    raw.push(HistoryEntry::Message(Message::assistant(text)));
                }
            }
            delivered.clear();
        };
        for event in &self.events {
            match &event.kind {
                Kind::Send(_) => {
                    flush_delivered(
                        &mut raw,
                        in_chat_turn,
                        &mut saw_assistant_text_in_turn,
                        &mut delivered_in_turn,
                    );
                    in_chat_turn = true;
                    saw_assistant_text_in_turn = false;
                }
                Kind::Delivery(delivery)
                    if in_chat_turn
                        && delivery.kind == DeliveryKind::Text
                        && !delivery.block.is_attempt() =>
                {
                    let slot = delivered_in_turn
                        .entry((delivery.turn, delivery.attempt, delivery.block.clone()))
                        .or_default();
                    if delivery.state == DeliveryState::Delta {
                        slot.push_str(&delivery.text);
                    } else {
                        slot.clone_from(&delivery.text);
                    }
                }
                Kind::Message(event) => {
                    let msg = event.message().clone();
                    if let Message::Assistant { content, .. } = &msg
                        && content.iter().any(|part| {
                            matches!(part, AssistantContent::Text(text) if !text.text.trim().is_empty())
                        })
                    {
                        saw_assistant_text_in_turn = true;
                    }
                    raw.push(HistoryEntry::Message(msg));
                }
                Kind::ToolOutcome(event) => {
                    raw.push(HistoryEntry::ToolOutcome(event.message().clone()));
                }
                Kind::Answer(Answer::Completed(text))
                    if !saw_assistant_text_in_turn && !text.trim().is_empty() =>
                {
                    // Preserve a completed turn's final prose in Direct history even if earlier
                    // assistant messages held only tool calls or ACP hit the per-turn display cap.
                    saw_assistant_text_in_turn = true;
                    delivered_in_turn.clear();
                    raw.push(HistoryEntry::Message(Message::assistant(text.clone())));
                }
                Kind::Answer(Answer::Failed { .. } | Answer::Empty) => {
                    flush_delivered(
                        &mut raw,
                        in_chat_turn,
                        &mut saw_assistant_text_in_turn,
                        &mut delivered_in_turn,
                    );
                }
                _ => {}
            }
        }
        flush_delivered(
            &mut raw,
            in_chat_turn,
            &mut saw_assistant_text_in_turn,
            &mut delivered_in_turn,
        );
        let mut normalized = Vec::with_capacity(raw.len());
        let mut index = 0;
        while index < raw.len() {
            let entry = &raw[index];
            let message = match entry {
                HistoryEntry::Message(msg) => msg.clone(),
                HistoryEntry::ToolOutcome(_) => {
                    index += 1;
                    continue;
                }
            };
            match &message {
                Message::Assistant { content, .. } => {
                    let calls: Vec<_> = content
                        .iter()
                        .filter_map(|part| match part {
                            AssistantContent::ToolCall(call) => Some(call.clone()),
                            _ => None,
                        })
                        .collect();
                    normalized.push(message);
                    index += 1;
                    if calls.is_empty() {
                        continue;
                    }
                    // Collect any immediately following user tool-result messages and individual
                    // `ToolOutcome` events answering this assistant turn. Combined `Message`
                    // results take precedence; individual `ToolOutcome` results recover real tool
                    // outputs if the turn was interrupted before writing the combined message.
                    let mut answered = std::collections::BTreeSet::new();
                    let mut outcome_results: Vec<UserContent> = Vec::new();
                    let mut last_tool_result_pos = None;
                    while index < raw.len() {
                        match &raw[index] {
                            HistoryEntry::ToolOutcome(Message::User { content }) => {
                                for part in content {
                                    if matches!(part, UserContent::ToolResult(_)) {
                                        outcome_results.push(part.clone());
                                    }
                                }
                                index += 1;
                            }
                            HistoryEntry::Message(msg @ Message::User { content })
                                if content
                                    .iter()
                                    .any(|part| matches!(part, UserContent::ToolResult(_))) =>
                            {
                                for part in content {
                                    if let UserContent::ToolResult(result) = part {
                                        answered.insert(result.call.wire().into_owned());
                                    }
                                }
                                last_tool_result_pos = Some(normalized.len());
                                normalized.push(msg.clone());
                                index += 1;
                            }
                            _ => break,
                        }
                    }
                    let mut recovered: Vec<UserContent> = Vec::new();
                    for part in outcome_results {
                        if let UserContent::ToolResult(ref result) = part {
                            let wire_id = result.call.wire().into_owned();
                            if answered.insert(wire_id) {
                                recovered.push(part);
                            }
                        }
                    }
                    let missing: Vec<_> = calls
                        .iter()
                        .filter(|call| !answered.contains(call.id.wire().as_ref()))
                        .map(|call| {
                            UserContent::ToolResult(call.result(vec![ToolResultContent::text(
                                "Not run: the review stopped before this tool call completed.",
                            )]))
                        })
                        .collect();
                    recovered.extend(missing);
                    if !recovered.is_empty() {
                        if let Some(pos) = last_tool_result_pos
                            && let Some(Message::User { content }) = normalized.get_mut(pos)
                        {
                            content.extend(recovered);
                        } else {
                            normalized.push(Message::User { content: recovered });
                        }
                    }
                }
                _ => {
                    normalized.push(message);
                    index += 1;
                }
            }
        }
        Ok(normalized)
    }
}

/// Read only durable, complete JSONL records beyond the replay cursor. A concurrent append or
/// crash can leave a final partial line; a later read retries from the same committed offset.
pub(crate) fn after(path: &Path, offset: u64) -> Result<Vec<(u64, Event)>, String> {
    match platform::open_regular(path) {
        Ok(file) => read_frames(file, path, offset),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.to_string()),
    }
}
fn read_frames(mut file: File, path: &Path, mut offset: u64) -> Result<Vec<(u64, Event)>, String> {
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(offset))
        .map_err(|error| error.to_string())?;
    let mut reader = BufReader::new(file);
    let mut frames = Vec::new();
    loop {
        let mut line = Vec::new();
        let read = reader
            .read_until(b'\n', &mut line)
            .map_err(|error| error.to_string())?;
        if read == 0 || !line.ends_with(b"\n") {
            break;
        }
        offset += read as u64;
        let event = Event::parse(&line).map_err(|error| {
            format!(
                "{} has an invalid conversation record: {error}",
                platform::path_text(path)
            )
        })?;
        frames.push((offset, event));
    }
    Ok(frames)
}
