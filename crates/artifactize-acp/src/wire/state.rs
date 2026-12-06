//! What an agent reports about a session besides the conversation: the commands it offers, its
//! context usage, its title, and, while no request is outstanding, its options and mode.
//!
//! The stdout reader folds these reports into one pending [`SessionState`] per session in
//! receive order. A report that arrives while the connection is idle is only folded: it is not
//! a frame the next request has to read, so it neither leaves the connection busy nor makes a
//! parked agent look active.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use serde::Deserialize;
use tokio::sync::watch;

use super::{SessionEvent, safe_label};
use crate::{
    AgentCommand, ConfigCategory, ConfigOption, ContextUsage, UsageCost, redactor::StreamRedactor,
};

/// At most this many commands of one session are kept.
const MAX_COMMANDS: usize = 256;
/// A command's name, hint, a title and a currency are kept to this many bytes.
const LABEL_BYTES: usize = 256;
/// A command's description is kept to this many bytes.
const DESCRIPTION_BYTES: usize = 1024;
/// Reports are kept for at most this many sessions of one connection, the newest first.
const MAX_SESSIONS: usize = 8;

/// What an agent reported about one session since it was last taken.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionState {
    pub commands: Option<Vec<AgentCommand>>,
    pub usage: Option<ContextUsage>,
    pub title: Option<String>,
    /// A full option list reported while the connection was idle.
    pub options: Option<Vec<ConfigOption>>,
    /// The mode the agent switched to while the connection was idle, after `options`.
    pub mode: Option<String>,
}

impl SessionState {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The options as they stand with the idle mode change applied over `options`, or over
    /// `known` when the agent reported no full list.
    pub fn options_over(&self, known: &[ConfigOption]) -> Option<Vec<ConfigOption>> {
        if self.options.is_none() && self.mode.is_none() {
            return None;
        }
        let mut options = self.options.clone().unwrap_or_else(|| known.to_vec());
        if let Some(mode) = &self.mode
            && let Some(option) = options
                .iter_mut()
                .find(|option| option.category == ConfigCategory::Mode)
        {
            option.current_value.clone_from(mode);
        }
        Some(options)
    }

    fn fold(&mut self, event: &SessionEvent, idle: bool) {
        match event {
            SessionEvent::CommandsUpdated { commands } => self.commands = Some(commands.clone()),
            SessionEvent::UsageUpdated { usage } => self.usage = Some(usage.clone()),
            SessionEvent::TitleUpdated { title } => self.title = Some(title.clone()),
            // A turn checks options and modes against the person's choice itself; only what
            // changes while nothing runs is display state to keep.
            SessionEvent::ConfigOptionsUpdated { options } if idle => {
                self.options = Some(options.clone());
                self.mode = None;
            }
            SessionEvent::ModeChanged { mode_id } if idle => self.mode = Some(mode_id.clone()),
            _ => {}
        }
    }
}

/// Whether an event only reports session state, which [`Reported::fold`] keeps.
pub(super) fn is_state(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::CommandsUpdated { .. }
            | SessionEvent::UsageUpdated { .. }
            | SessionEvent::TitleUpdated { .. }
            | SessionEvent::ConfigOptionsUpdated { .. }
            | SessionEvent::ModeChanged { .. }
    )
}

/// The reports of one connection, shared by its stdout reader and whoever follows them.
pub(super) struct Reported {
    sessions: Mutex<VecDeque<(String, Report)>>,
    changed: watch::Sender<()>,
}

#[derive(Default)]
struct Report {
    pending: SessionState,
    // The display follower consumes `pending`; the next prompt still needs the latest idle
    // config changes to verify the chosen mode before writing session/prompt.
    idle_config: SessionState,
}

impl Default for Reported {
    fn default() -> Self {
        Self {
            sessions: Mutex::default(),
            changed: watch::Sender::new(()),
        }
    }
}

impl Reported {
    fn fold_locked(
        sessions: &mut VecDeque<(String, Report)>,
        session_id: &str,
        event: &SessionEvent,
        idle: bool,
    ) {
        if let Some(index) = sessions.iter().position(|(id, _)| id == session_id) {
            let entry = sessions.remove(index).expect("reported session entry");
            sessions.push_front(entry);
        } else {
            sessions.push_front((session_id.to_owned(), Report::default()));
            sessions.truncate(MAX_SESSIONS);
        }
        let report = &mut sessions[0].1;
        report.pending.fold(event, idle);
        if idle
            && matches!(
                event,
                SessionEvent::ConfigOptionsUpdated { .. } | SessionEvent::ModeChanged { .. }
            )
        {
            report.idle_config.fold(event, true);
        }
    }

    /// Fold a queued state report when parking a connection.
    pub(super) fn fold(&self, session_id: &str, event: &SessionEvent, idle: bool) {
        Self::fold_locked(
            &mut self.sessions.lock().expect("ACP session reports lock"),
            session_id,
            event,
            idle,
        );
        self.changed.send_replace(());
    }

    pub(super) fn receive(
        &self,
        session_id: &str,
        event: &SessionEvent,
        engaged: &AtomicBool,
    ) -> bool {
        let mut sessions = self.sessions.lock().expect("ACP session reports lock");
        let idle = !engaged.load(Ordering::SeqCst);
        Self::fold_locked(&mut sessions, session_id, event, idle);
        drop(sessions);
        self.changed.send_replace(());
        idle
    }

    pub(super) fn engage(
        &self,
        session_id: &str,
        engaged: &AtomicBool,
        known: &[ConfigOption],
    ) -> Option<Vec<ConfigOption>> {
        let mut sessions = self.sessions.lock().expect("ACP session reports lock");
        engaged.store(true, Ordering::SeqCst);
        let (_, report) = sessions.iter_mut().find(|(id, _)| id == session_id)?;
        std::mem::take(&mut report.idle_config).options_over(known)
    }

    pub(super) fn follow(self: &Arc<Self>) -> StateFollow {
        StateFollow {
            reported: self.clone(),
            changed: self.changed.subscribe(),
        }
    }
}

/// Follows what an agent reports about its sessions for as long as its connection reads.
pub struct StateFollow {
    reported: Arc<Reported>,
    changed: watch::Receiver<()>,
}

impl StateFollow {
    /// Wait for a new report; `false` once the connection stopped reading.
    pub async fn changed(&mut self) -> bool {
        self.changed.changed().await.is_ok()
    }

    /// Take what was reported about `session_id` since the last take.
    pub fn take(&self, session_id: &str) -> Option<SessionState> {
        let mut sessions = self
            .reported
            .sessions
            .lock()
            .expect("ACP session reports lock");
        let index = sessions.iter().position(|(id, _)| id == session_id)?;
        let state = std::mem::take(&mut sessions[index].1.pending);
        (!state.is_empty()).then_some(state)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RawCommand {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    input: Option<RawCommandInput>,
}

#[derive(Deserialize)]
pub(super) struct RawCommandInput {
    #[serde(default)]
    hint: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct RawCost {
    amount: f64,
    currency: String,
}

/// The commands as Chat offers them: bounded, redacted, each name once and without a leading
/// `/`. A name that is empty or holds whitespace cannot be typed as a command and is dropped.
pub(super) fn commands(raw: Vec<RawCommand>, redactor: &StreamRedactor) -> Vec<AgentCommand> {
    let mut commands: Vec<AgentCommand> = Vec::new();
    for command in raw {
        let name = command.name.trim().trim_start_matches('/');
        if name.is_empty()
            || name.chars().any(char::is_whitespace)
            || name.len() > LABEL_BYTES
            || safe_label(redactor, name) != name
            || commands.iter().any(|known| known.name == name)
        {
            continue;
        }
        commands.push(AgentCommand {
            name: name.to_owned(),
            description: bounded(redactor, command.description.trim(), DESCRIPTION_BYTES),
            hint: command
                .input
                .and_then(|input| input.hint)
                .map(|hint| bounded(redactor, hint.trim(), LABEL_BYTES))
                .filter(|hint| !hint.is_empty()),
        });
        if commands.len() == MAX_COMMANDS {
            break;
        }
    }
    commands
}

pub(super) fn usage(used: u64, size: u64, cost: Option<RawCost>) -> Option<ContextUsage> {
    (size > 0).then(|| ContextUsage {
        used,
        size,
        cost: cost
            .filter(|cost| cost.amount.is_finite() && cost.amount >= 0.0)
            .map(|cost| UsageCost {
                amount: cost.amount,
                currency: cost.currency.trim().chars().take(LABEL_BYTES).collect(),
            })
            .filter(|cost| !cost.currency.is_empty()),
    })
}

/// A title the agent set; `None` when it cleared it or sent only whitespace.
pub(super) fn title(raw: Option<String>, redactor: &StreamRedactor) -> Option<String> {
    let collapsed = raw?.split_whitespace().collect::<Vec<_>>().join(" ");
    let title = bounded(redactor, &collapsed, LABEL_BYTES);
    (!title.is_empty()).then_some(title)
}

fn bounded(redactor: &StreamRedactor, text: &str, max_bytes: usize) -> String {
    super::bound_text(&redactor.redact_all(text), max_bytes).0
}
