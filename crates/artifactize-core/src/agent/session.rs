//! Saved Agent conversations: one append-only JSON Lines file per review session, which
//! `session show` reads and `session send` continues.
//!
//! `$STATE/agent-sessions/` (owner-only) holds `<sessionId>.jsonl`, an owner-only file of
//! one JSON event per line, and `<sessionId>.lock`, which serializes the sends to it:
//!
//! - `review`, first: the session, Run, request and eval ids, the producer and state id,
//!   the backend, model, reasoning, provider parameters, budgets and tool definitions;
//! - `message`: one rig [`Message`] exactly as the provider received or sent it, with the
//!   `turn` (the provider request) that carried it. The system prompt and instructions come
//!   first, then each answer with its reasoning (encrypted reasoning items and thinking
//!   signatures included), tool calls and their results. A message of tool results has
//!   `isError`, whether each result failed, in order. The repair prompt has `repair`, and
//!   the answer it replaced is the message before it;
//! - `attempt`: one provider attempt of a `turn`, its `usage` counters and any error;
//! - `end`: the review's `result`, or its `errorCode` and `error`;
//! - `send` and `answer` around each follow-up, whose events carry its `send` number.
//!
//! Every event has its time in `at`. Writing never fails a review: an error is reported on
//! stderr and the review goes on without its conversation.

pub mod document;
mod events;
mod gc;
pub mod live;
mod outcome;
mod pages;
#[cfg(test)]
#[path = "session/tests/pages.rs"]
mod pages_tests;
pub mod transcript;
#[cfg(test)]
#[path = "session/tests/transcript.rs"]
mod transcript_tests;
pub use events::{
    Answer, Budgets, Delivery, DeliveryKind, DeliveryState, End, Event, Header, Kind, MessageEvent,
    Send,
};
#[cfg(test)]
#[path = "session/tests/recorder.rs"]
mod recorder_tests;
mod summary;

pub use gc::{Collection, Usage, collect, usage};
pub use summary::{Summary, tokens_text};

use std::{
    fmt,
    fs::File,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
};

use rig_core::message::{AssistantContent, Message, ToolResultContent, UserContent};
use serde::{Deserialize, Serialize};

use crate::{platform, store::Request};

/// The session store below the state directory.
pub const DIRECTORY: &str = "agent-sessions";
/// The version of the session file's events.
const VERSION: u32 = 1;

/// Where an Agent review's conversation lives: the producing `user@host`, the state (by its
/// stable id), and the Run, request and session ids. Its text form is
/// `user@host/<state>/<runId>/<requestId>/<sessionId>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRef {
    pub producer: crate::types::ProducerId,
    pub state: crate::types::StateId,
    pub run_id: crate::types::RunId,
    pub request_id: crate::types::RequestId,
    pub session_id: crate::types::SessionId,
}

impl fmt::Display for SessionRef {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}/{}/{}/{}/{}",
            self.producer, self.state, self.run_id, self.request_id, self.session_id
        )
    }
}

impl SessionRef {
    /// The text form; `None` for anything else, such as a bare request or session id.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.rsplitn(5, '/');
        let (session_id, request_id, run_id, state, producer) = (
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
        );
        let reference = Self {
            producer: producer.parse().ok()?,
            state: state.parse().ok()?,
            run_id: run_id.parse().ok()?,
            request_id: request_id.parse().ok()?,
            session_id: session_id.parse().ok()?,
        };
        reference.valid().then_some(reference)
    }

    /// Bounded, printable fields; the ids are single path segments. A reference from a remote
    /// record is checked before it is kept.
    pub fn valid(&self) -> bool {
        let printable = |value: &str| {
            (1..=crate::types::MAX_ID_BYTES).contains(&value.len())
                && !value.chars().any(char::is_control)
        };
        [
            self.state.as_str(),
            self.run_id.as_str(),
            self.request_id.as_str(),
            self.session_id.as_str(),
        ]
        .into_iter()
        .all(|id| printable(id) && valid_id(id))
    }
}

/// A session or state id: letters, digits, `-`, `_` and `.`, never only dots.
fn valid_id(id: &str) -> bool {
    id.parse::<crate::types::SessionId>().is_ok()
}

/// The session store of a state.
pub fn directory(state: &Path) -> PathBuf {
    state.join(DIRECTORY)
}

/// The conversation file of a session id.
pub fn path(state: &Path, id: &crate::types::SessionId) -> PathBuf {
    directory(state).join(format!("{id}.jsonl"))
}

/// Where new conversations are saved, and as which producer and state; `None` when saving is
/// off (`agentSessions.enabled: false` in `limits.json`).
#[derive(Debug, Clone)]
pub struct Saving {
    pub state: PathBuf,
    pub state_id: crate::types::StateId,
    pub producer: crate::types::ProducerId,
}

fn warn(message: &str) {
    let _ = writeln!(std::io::stderr().lock(), "{message}");
}

/// Appends one session's events. It writes nothing when saving is off, and after a failed
/// write it reports the error once and writes nothing more.
pub struct Recorder {
    id: crate::types::SessionId,
    state: Recording,
    publisher: crate::changes::Publisher,
}

/// Only a successfully flushed review owns a saved reference. Follow-ups have a send number
/// instead; a later write failure retains the review's reference but drops its file.
enum Recording {
    Off,
    Pending(Box<Pending>),
    Review { file: File, reference: SessionRef },
    FollowUp { file: File, send: usize },
    Failed,
    SavedFailure(SessionRef),
}
struct Pending {
    path: PathBuf,
    reference: SessionRef,
    eval_id: Option<crate::types::EvalId>,
    target: Option<crate::types::ArtifactName>,
}

impl Recorder {
    /// A session that is not saved.
    pub fn off(id: &crate::types::SessionId) -> Self {
        Self {
            id: id.clone(),
            state: Recording::Off,
            publisher: crate::changes::Publisher::default(),
        }
    }

    /// The recorder of a request's new review session `id`. No file is created until start.
    pub fn new(saving: Option<&Saving>, request: &Request, id: &crate::types::SessionId) -> Self {
        let Some(saving) = saving else {
            return Self::off(id);
        };
        let path = path(&saving.state, id);
        Self {
            id: id.clone(),
            state: Recording::Pending(Box::new(Pending {
                path,
                reference: SessionRef {
                    producer: saving.producer.clone(),
                    state: saving.state_id.clone(),
                    run_id: request.run_id.clone(),
                    request_id: request.id.clone(),
                    session_id: id.clone(),
                },
                eval_id: Some(request.eval_id.clone()),
                target: Some(request.target.clone()),
            })),
            publisher: crate::changes::Publisher::new(&saving.state),
        }
    }

    /// Append follow-up `send` to the saved conversation at `path` without a new review header.
    pub(crate) fn append(
        state: &Path,
        path: &Path,
        id: &crate::types::SessionId,
        send: usize,
    ) -> Result<Self, String> {
        let file = platform::open_no_follow(File::options().append(true), path)
            .map_err(|error| format!("Cannot open Agent session {id}: {error}"))?;
        Ok(Self {
            id: id.clone(),
            state: Recording::FollowUp { file, send },
            publisher: crate::changes::Publisher::new(state),
        })
    }

    pub fn id(&self) -> &crate::types::SessionId {
        &self.id
    }

    /// The saved review's reference, after its header flush, even if a later append fails.
    pub fn reference(&self) -> Option<&SessionRef> {
        match &self.state {
            Recording::Review { reference, .. } | Recording::SavedFailure(reference) => {
                Some(reference)
            }
            Recording::Off
            | Recording::Pending(_)
            | Recording::FollowUp { .. }
            | Recording::Failed => None,
        }
    }

    /// Create the session file with its `review` event: the identity, then `details`.
    pub fn start(&mut self, mut details: Header) {
        let state = std::mem::replace(&mut self.state, Recording::Off);
        let pending = match state {
            Recording::Pending(pending) => pending,
            other => {
                self.state = other;
                return;
            }
        };
        let reference = pending.reference;
        details.version = Some(VERSION);
        details.producer = Some(reference.producer.clone());
        details.state = Some(reference.state.clone());
        details.run_id = Some(reference.run_id.clone());
        details.request_id = Some(reference.request_id.clone());
        details.session_id = Some(reference.session_id.clone());
        details.eval_id = pending.eval_id;
        details.target = pending.target;
        match create(&pending.path) {
            Ok(file) => self.start_file(file, reference, details),
            Err(error) => self.fail(&error),
        }
    }

    /// Promote the reference only after the initial header has been flushed.
    fn start_file(&mut self, mut file: File, reference: SessionRef, details: Header) {
        match write_event(&mut file, None, Kind::Review(Box::new(details))) {
            Ok(()) => {
                self.state = Recording::Review { file, reference };
                self.notify();
            }
            Err(error) => self.fail(&error.to_string()),
        }
    }

    fn active(&self) -> bool {
        matches!(
            self.state,
            Recording::Review { .. } | Recording::FollowUp { .. }
        )
    }

    /// One message of `turn`; `repair` marks the prompt that asked for the verdict again.
    pub(crate) fn message(&mut self, turn: usize, message: &Message, repair: bool) {
        if !self.active() {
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
        if !self.active() {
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

    /// Append an event, stamped with its time and the follow-up it belongs to. End events do
    /// not close the writer; the caller owns its lifetime and session GC scheduling.
    pub fn event(&mut self, kind: Kind) {
        let result = match &mut self.state {
            Recording::Review { file, .. } => write_event(file, None, kind),
            Recording::FollowUp { file, send } => write_event(file, Some(*send), kind),
            Recording::Off
            | Recording::Pending(_)
            | Recording::Failed
            | Recording::SavedFailure(_) => return,
        };
        match result {
            Ok(()) => self.notify(),
            Err(error) => self.fail(&error.to_string()),
        }
    }

    pub(crate) fn notify(&self) {
        self.publisher
            .notify(crate::changes::Change::SessionInvalidated(self.id.clone()));
    }

    fn fail(&mut self, error: &str) {
        self.state = match std::mem::replace(&mut self.state, Recording::Failed) {
            Recording::Review { reference, .. } | Recording::SavedFailure(reference) => {
                Recording::SavedFailure(reference)
            }
            Recording::Off
            | Recording::Pending(_)
            | Recording::FollowUp { .. }
            | Recording::Failed => Recording::Failed,
        };
        warn(&format!(
            "Cannot save Agent session {}: {error}; the review goes on without saving it.",
            self.id
        ));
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
    file.write_all(&line).and_then(|()| file.flush())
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

/// A saved conversation, read whole.
#[derive(Debug)]
pub struct Conversation {
    pub path: PathBuf,
    header: Box<Header>,
    header_at: Option<crate::types::Timestamp>,
    events: Vec<Event>,
    /// Original events for the lossless --json output; computations use events.
    original: Vec<Box<serde_json::value::RawValue>>,
}

impl Conversation {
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
        let mut reader = BufReader::new(file);
        let mut events = Vec::new();
        let mut original = Vec::new();
        for number in 1.. {
            let mut line = String::new();
            if reader
                .read_line(&mut line)
                .map_err(|error| format!("Cannot read {}: {error}", platform::path_text(path)))?
                == 0
            {
                break;
            }
            match Event::parse(line.as_bytes()) {
                Ok(event) => {
                    let json = serde_json::value::RawValue::from_string(line)
                        .expect("a decoded event is valid JSON");
                    original.push(json);
                    events.push(event);
                }
                Err(error) if error.is_eof() && !line.ends_with('\n') => break,
                Err(error) => {
                    return Err(format!(
                        "{} line {number} is not a session event: {error}",
                        platform::path_text(path)
                    ));
                }
            }
        }
        Self::from_events(path, events, original).map(Some)
    }

    fn from_events(
        path: &Path,
        events: Vec<Event>,
        original: Vec<Box<serde_json::value::RawValue>>,
    ) -> Result<Self, String> {
        let mut events = events.into_iter();
        let Some(Event {
            at: header_at,
            kind: Kind::Review(header),
            ..
        }) = events.next()
        else {
            return Err(format!(
                "{} has no review event.",
                crate::platform::path_text(path)
            ));
        };
        Ok(Self {
            path: path.into(),
            header,
            header_at,
            events: events.collect(),
            original,
        })
    }

    /// The required `review` header.
    pub fn header(&self) -> &Header {
        &self.header
    }

    /// Events after the review header, in file order.
    pub fn events(&self) -> &[Event] {
        &self.events
    }

    /// Original records, including the header, in file order.
    pub(crate) fn into_original(self) -> Vec<Box<serde_json::value::RawValue>> {
        self.original
    }

    /// How many follow-ups were sent.
    pub fn sends(&self) -> usize {
        self.events
            .iter()
            .filter(|event| matches!(event.kind, Kind::Send(_)))
            .count()
    }

    /// Every message in order, the review's and its follow-ups', ready to send again. Tool
    /// calls anywhere in the history whose turn stopped before answering get an error result
    /// right after that assistant message, preserving any already-recorded `ToolOutcome` results
    /// so an interrupted follow-up never drops saved tool outcomes or sends unanswered
    /// `ToolCall`s to Anthropic/OpenAI.
    pub fn history(&self) -> Result<Vec<Message>, String> {
        enum HistoryEntry {
            Message(Message),
            ToolOutcome(Message),
        }

        let raw: Vec<HistoryEntry> = self
            .events
            .iter()
            .filter_map(|event| match &event.kind {
                Kind::Message(event) => Some(HistoryEntry::Message(event.message().clone())),
                Kind::ToolOutcome(event) => {
                    Some(HistoryEntry::ToolOutcome(event.message().clone()))
                }
                _ => None,
            })
            .collect();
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

/// Hold `<sessionId>.lock` until the returned file drops: sends to one session take turns.
pub async fn lock(state: &Path, id: &crate::types::SessionId) -> Result<File, String> {
    let path = path(state, id).with_extension("lock");
    let file = platform::open_no_follow(
        platform::private_options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false),
        &path,
    )
    .map_err(|e| format!("Cannot lock Agent session {id}: {e}"))?;
    loop {
        match crate::platform::paths::try_lock(&file) {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) => {
                tokio::time::sleep(platform::FILE_LOCK_RETRY_INTERVAL).await;
            }
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(format!("Cannot lock Agent session {id}: {error}"));
            }
        }
    }
}

#[cfg(test)]
#[path = "session/tests/fixtures.rs"]
mod fixtures;
#[cfg(test)]
#[path = "session/tests/live.rs"]
pub(crate) mod live_tests;
#[cfg(test)]
mod tests;
