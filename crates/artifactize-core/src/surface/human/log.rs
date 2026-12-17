//! The Tool log as UI events: the library's runs log their lines to one channel per app,
//! the library's [`ToolLog`] of each review (or each Artifact whose tool runs without one)
//! takes them in, and this sends the logs they changed to the frontend. A log nobody has open
//! is dropped by the frontend; nothing is saved.
use crate::review::log::{Entry, Events, Key, Stream, ToolLog};
use crate::surface::App;
use crate::surface::browse::PathKey;
use crate::surface::ids::{RequestKey, ToolRunKey};
use serde::Serialize;
use specta::Type;

/// Events taken in before one update at most, so a program printing fast reaches the
/// frontend in a few large updates rather than one per line.
const BATCH: usize = 256;

/// The Tool logs that changed, each whole.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HumanToolLog {
    pub logs: Vec<KeyedLog>,
}

/// Whose Tool log it is: a review's, or an Artifact's in a worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum LogKey {
    Review {
        request: RequestKey,
    },
    Artifact {
        workspace: PathKey,
        branch: crate::surface::browse::BranchKey,
        artifact: String,
    },
}

impl From<&Key> for LogKey {
    fn from(key: &Key) -> Self {
        match key {
            Key::Review(request) => Self::Review {
                request: request.clone().into(),
            },
            Key::Artifact {
                repo,
                branch,
                artifact,
            } => Self::Artifact {
                workspace: PathKey::new(repo),
                branch: crate::surface::browse::BranchKey::new(branch),
                artifact: artifact.to_string(),
            },
        }
    }
}

/// One Tool log: one entry per run, in the order they started.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct KeyedLog {
    pub key: LogKey,
    pub entries: Vec<LogEntry>,
}

/// One tool run: its start line's facts, what it printed as it ran, and its end line once it
/// ended. A launched program's lines keep arriving after its tool returned.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    /// The run, unique while the app runs.
    pub run: ToolRunKey,
    /// Its start, at milliseconds since the Unix epoch.
    pub at: crate::surface::ids::EpochMillis,
    pub operation: String,
    pub artifact: String,
    pub lines: Vec<LogText>,
    /// The run's end line, `■ exit 0` or how it ended.
    pub end: Option<LogText>,
}

/// One line of a run: what it printed, red when it went to stderr or the run failed.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LogText {
    pub text: String,
    pub error: bool,
}

fn entry(entry: &Entry) -> LogEntry {
    LogEntry {
        run: entry.run.into(),
        at: entry.at.into(),
        operation: entry.operation.clone(),
        artifact: entry.artifact.clone(),
        lines: entry
            .lines
            .iter()
            .map(|(stream, text)| LogText {
                text: text.clone(),
                error: *stream == Stream::Stderr,
            })
            .collect(),
        end: entry.end.as_ref().map(|end| LogText {
            text: end.text(),
            error: end.error(),
        }),
    }
}

/// `log` of `key`, as the frontend shows it.
pub fn keyed_log(key: &Key, log: &ToolLog) -> KeyedLog {
    KeyedLog {
        key: key.into(),
        entries: log.entries().iter().map(entry).collect(),
    }
}

/// Forward the app's Tool log to every window until the app exits.
pub async fn forward(state: &App, mut events: Events, emit: impl Fn(HumanToolLog) -> bool) {
    loop {
        let first = tokio::select! {
            biased;
            () = state.human.wait_for_review_status() => {
                let logs = state.human.clear_settled_logs(&state.launch.state).await;
                if !logs.is_empty() && !emit(HumanToolLog { logs }) {
                    return;
                }
                continue;
            }
            event = events.recv() => event,
        };
        let Some(first) = first else { return };
        let mut batch = vec![first];
        while batch.len() < BATCH
            && let Ok(event) = events.try_recv()
        {
            batch.push(event);
        }
        let starts_review = batch.iter().any(|event| {
            matches!(event.key, Key::Review(_))
                && matches!(event.kind, crate::review::log::Kind::Start { .. })
        });
        let mut logs = state.human.logged(batch);
        // A delayed Start can be the first event since another process submitted.
        // Recheck then, and otherwise let the state watcher reconcile settlements.
        if starts_review {
            let cleared = state.human.clear_settled_logs(&state.launch.state).await;
            logs.retain(|log| !cleared.iter().any(|clear| clear.key == log.key));
            logs.extend(cleared);
        }
        // The app is closing; what runs still print is discarded.
        if !logs.is_empty() && !emit(HumanToolLog { logs }) {
            return;
        }
    }
}

#[cfg(test)]
mod tests;
