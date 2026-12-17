//! The Tool log: what Human tools print while a review or an Artifact's Detail shows them, line
//! by line as it arrives.
//!
//! A screen opens a [`channel`]. Each tool run it starts is a [`Run`] of one log [`Key`]: a
//! review's, or an Artifact's own for the tools run from its Detail. Its output lines and its
//! end reach the channel as [`Event`]s, a launched program's for as long as it runs. A run keeps
//! draining its program's output whether or not anyone still receives; what nobody shows is
//! discarded. Nothing is saved.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
};

use time::OffsetDateTime;
use tokio::sync::mpsc;

use crate::types::{ArtifactName, RequestId};

/// Whose Tool log a run belongs to.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Key {
    /// A Human review's: the tools its reviewer ran.
    Review(RequestId),
    /// An Artifact's own, in the workspace at `repo`: the tools run from its Detail, for no
    /// review.
    Artifact {
        repo: PathBuf,
        branch: crate::monitor::live::Place,
        artifact: ArtifactName,
    },
}

impl Key {
    /// The review this log belongs to, if it is a review's.
    pub fn request(&self) -> Option<&RequestId> {
        match self {
            Self::Review(request) => Some(request),
            Self::Artifact { .. } => None,
        }
    }
}

impl From<&RequestId> for Key {
    fn from(request: &RequestId) -> Self {
        Self::Review(request.clone())
    }
}

/// Output bytes one run shows at most: a launched program may print for hours, and the log
/// is held in memory for as long as the review is open.
const RUN_BYTES: usize = 1024 * 1024;
/// A line longer than this is shown in pieces, so output without newlines still appears.
const LINE_BYTES: usize = 4096;
/// Shown once, as an error line, when a run printed more than the log keeps.
const DROPPED: &str = "[more output than the Tool log keeps; the rest is not shown]";

/// Numbers every run of this process, so lines arriving later find their own entry.
static NEXT_RUN: AtomicU64 = AtomicU64::new(1);

/// One tool run, unique in this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RunNo(u64);

impl RunNo {
    pub fn get(self) -> u64 {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

/// How a run ended, as its last log line says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// The program exited: its exit code, or how it ended without one.
    Exited {
        code: Option<i32>,
        text: String,
    },
    /// Handed to the desktop's own opener; its output is not the tool's.
    Launched,
    /// A builtin finished.
    Done,
    Cancelled,
    TimedOut,
    /// The run could not start or failed, and why.
    Failed(String),
}

impl End {
    pub(crate) fn exited(status: &crate::platform::ProcessOutcome) -> Self {
        Self::Exited {
            code: status.code(),
            text: status.to_string(),
        }
    }

    /// The end line: `■ exit 0`, `■ launched`, `■ error: …`.
    pub fn text(&self) -> String {
        match self {
            Self::Exited {
                code: Some(code), ..
            } => format!("■ exit {code}"),
            Self::Exited { text, .. } => format!("■ {text}"),
            Self::Launched => "■ launched".into(),
            Self::Done => "■ done".into(),
            Self::Cancelled => "■ cancelled".into(),
            Self::TimedOut => "■ timed out".into(),
            Self::Failed(error) => format!("■ error: {error}"),
        }
    }

    /// The run did not end well.
    pub fn error(&self) -> bool {
        !matches!(
            self,
            Self::Exited { code: Some(0), .. } | Self::Launched | Self::Done
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Start {
        at: OffsetDateTime,
        operation: String,
        /// The Artifact that declares the tool.
        artifact: String,
    },
    Line {
        stream: Stream,
        text: String,
    },
    End(End),
}

/// One thing a run logged, for the log of `key`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub key: Key,
    pub run: RunNo,
    pub kind: Kind,
}

/// Where runs send their events; cloned into each job a review starts.
#[derive(Debug, Clone)]
pub struct Sink {
    sender: mpsc::UnboundedSender<Event>,
    launch: Launch,
}

/// Where a tool run hands off opening a view, if the caller hosts one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Launch {
    Direct,
    Desktop,
    Browser,
}

/// The review's end of the log. Every run bounds its output, so the channel is unbounded.
pub type Events = mpsc::UnboundedReceiver<Event>;

pub fn channel() -> (Sink, Events) {
    let (sender, receiver) = mpsc::unbounded_channel();
    (
        Sink {
            sender,
            launch: Launch::Direct,
        },
        receiver,
    )
}

impl Sink {
    /// The desktop will complete a Viewer run after opening its native window.
    pub fn with_viewer_launch(mut self) -> Self {
        self.launch = Launch::Desktop;
        self
    }

    /// The browser host opens both Artifact viewers and the current graph. It takes the
    /// pending launch from the tool result and finishes that run's log.
    pub fn with_browser_launch(mut self) -> Self {
        self.launch = Launch::Browser;
        self
    }

    pub(crate) fn in_browser(&self) -> bool {
        self.launch == Launch::Browser
    }

    /// Start a run of `operation` of `artifact` in the log of `key`: its start line is logged
    /// now.
    pub fn start(&self, key: impl Into<Key>, operation: &str, artifact: &str) -> Run {
        let run = Run::new(Some((self.clone(), key.into())));
        run.shared.send(Kind::Start {
            at: OffsetDateTime::now_utc(),
            operation: operation.to_owned(),
            artifact: artifact.to_owned(),
        });
        run
    }
}

struct Shared {
    /// Where the run's events go and the log they belong to; `None` when nobody watches.
    watch: Option<(Sink, Key)>,
    run: RunNo,
    /// Output bytes this run may still show.
    left: AtomicUsize,
    dropped: AtomicBool,
}

impl Shared {
    fn send(&self, kind: Kind) {
        if let Some((sink, key)) = &self.watch {
            // A closed review discards what its runs still print.
            let _ = sink.sender.send(Event {
                key: key.clone(),
                run: self.run,
                kind,
            });
        }
    }

    fn line(&self, stream: Stream, bytes: &[u8]) {
        if !self.watched() {
            return;
        }
        let text = crate::platform::clean_program_text(bytes);
        let size = text.len().max(1);
        // A compare-and-swap loop rather than `fetch_update`, which newer toolchains
        // deprecate under another name.
        let mut left = self.left.load(Ordering::Relaxed);
        let kept = loop {
            let Some(next) = left.checked_sub(size) else {
                break false;
            };
            match self
                .left
                .compare_exchange_weak(left, next, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => break true,
                Err(current) => left = current,
            }
        };
        if kept {
            self.send(Kind::Line { stream, text });
        } else if !self.dropped.swap(true, Ordering::Relaxed) {
            self.send(Kind::Line {
                stream: Stream::Stderr,
                text: DROPPED.into(),
            });
        }
    }
}

/// One tool run's log: lines while it runs, then exactly one end. A run dropped without an
/// end was cancelled.
pub struct Run {
    shared: Arc<Shared>,
    ended: bool,
    launch: Option<Box<dyn FnOnce(crate::process::ChildIdentity) + Send + Sync>>,
}

impl std::fmt::Debug for Run {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Run")
            .field("run", &self.shared.run)
            .finish()
    }
}

impl Run {
    fn new(watch: Option<(Sink, Key)>) -> Self {
        Self {
            shared: Arc::new(Shared {
                watch,
                run: RunNo(NEXT_RUN.fetch_add(1, Ordering::Relaxed)),
                left: AtomicUsize::new(RUN_BYTES),
                dropped: AtomicBool::new(false),
            }),
            ended: false,
            launch: None,
        }
    }

    /// A run nobody shows, such as `tool check`'s: launched programs get no pipes at all.
    pub fn unwatched() -> Self {
        Self::new(None)
    }

    /// Observe the native birth identity at successful spawn, before a detached program's
    /// own startup protocol. This does not change the log or the launch's lifetime.
    pub fn observe_launch(
        mut self,
        observe: impl FnOnce(crate::process::ChildIdentity) + Send + Sync + 'static,
    ) -> Self {
        self.launch = Some(Box::new(observe));
        self
    }

    pub(crate) fn launched(&mut self, pid: u32) {
        if let Some(observe) = self.launch.take()
            && let Ok(identity) = crate::process::child_identity(pid)
        {
            observe(identity);
        }
    }

    pub(crate) fn waits_for_viewer(&self) -> bool {
        self.shared
            .watch
            .as_ref()
            .is_some_and(|(sink, _)| sink.launch != Launch::Direct)
    }

    pub(crate) fn waits_for_graph(&self) -> bool {
        self.shared
            .watch
            .as_ref()
            .is_some_and(|(sink, _)| sink.in_browser())
    }

    pub(crate) fn watched(&self) -> bool {
        self.shared.watched()
    }

    /// A splitter of one output stream into this run's lines.
    pub(crate) fn lines(&self, stream: Stream) -> Lines {
        Lines {
            shared: self.shared.clone(),
            stream,
            pending: Vec::new(),
        }
    }

    /// Log `text`, a finished output, line by line.
    pub fn text(&self, stream: Stream, text: &str) {
        let mut lines = self.lines(stream);
        lines.push(text.as_bytes());
        lines.finish();
    }

    pub fn end(mut self, end: End) {
        self.ended = true;
        self.shared.send(Kind::End(end));
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        if !self.ended {
            self.shared.send(Kind::End(End::Cancelled));
        }
    }
}

/// Bytes of one stream cut into lines: at each newline, and in pieces of [`LINE_BYTES`].
pub(crate) struct Lines {
    shared: Arc<Shared>,
    stream: Stream,
    pending: Vec<u8>,
}

impl Lines {
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        if !self.shared.watched() {
            return;
        }
        self.pending.extend_from_slice(bytes);
        let mut remaining = self.pending.as_slice();
        while let Some((line, rest)) = crate::platform::output_piece(remaining, LINE_BYTES) {
            self.shared.line(self.stream, line);
            remaining = rest;
        }
        // Move the partial line once, not the entire unread suffix after every newline.
        self.pending.drain(..self.pending.len() - remaining.len());
    }

    /// The stream closed: its last line, if it had no newline.
    pub(crate) fn finish(&mut self) {
        if !self.pending.is_empty() {
            let line = std::mem::take(&mut self.pending);
            self.shared.line(self.stream, &line);
        }
    }
}

impl Shared {
    fn watched(&self) -> bool {
        self.watch.is_some()
    }
}

/// The Tool log of one review as a screen shows it: one entry per run, in the order they
/// started, each with its output and, once known, its end.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolLog {
    entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub run: RunNo,
    pub at: OffsetDateTime,
    pub operation: String,
    pub artifact: String,
    pub lines: Vec<(Stream, String)>,
    pub end: Option<End>,
}

impl Entry {
    /// The start line, `▶ HH:MM:SS · operation · Artifact`, at `offset` from UTC.
    pub fn start_text(&self, offset: time::UtcOffset) -> String {
        start_text(
            self.at.to_offset(offset).time(),
            &self.operation,
            &self.artifact,
        )
    }
}

/// `▶ HH:MM:SS · operation · Artifact`.
pub fn start_text(at: time::Time, operation: &str, artifact: &str) -> String {
    format!(
        "▶ {:02}:{:02}:{:02} · {operation} · {artifact}",
        at.hour(),
        at.minute(),
        at.second()
    )
}

impl ToolLog {
    /// Take `event` in: a start opens an entry; lines and the end join their run's entry.
    /// Lines of a run this log never saw start (it was cleared since) are dropped.
    pub fn apply(&mut self, event: Event) {
        match event.kind {
            Kind::Start {
                at,
                operation,
                artifact,
            } => self.entries.push(Entry {
                run: event.run,
                at,
                operation,
                artifact,
                lines: Vec::new(),
                end: None,
            }),
            kind => {
                let Some(entry) = self.entries.iter_mut().find(|entry| entry.run == event.run)
                else {
                    return;
                };
                match kind {
                    Kind::Line { stream, text } => entry.lines.push((stream, text)),
                    Kind::End(end) => entry.end = Some(end),
                    Kind::Start { .. } => unreachable!("handled above"),
                }
            }
        }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests;
