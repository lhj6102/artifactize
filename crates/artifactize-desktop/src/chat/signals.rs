//! What the bar's Chat count and the OS notifications say (J-CHAT-ATTENTION, J-SET-NOTIFY):
//! each session's turn as its row last stood, from the sessions the daemon lists and the state
//! the sessions this app follows stream. A session needs a look while its turn waits on a
//! permission or a question, or once a turn ended that nobody has looked at since; the session
//! the person is looking at never counts. Pure: the service feeds it and tells what it says.
use super::session_key;
use crate::ids::SessionKey;
use artifactize_chat_client::{self as client, SessionId};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeMap;
use tauri_specta::Event;

/// The bar's Chat count changed, or turns ended or began to wait: the count of sessions that
/// need a look, and what just happened in which session (J-CHAT-ATTENTION). Told as an event,
/// and as the answer to `chat_look`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct ChatAttention {
    pub count: u32,
    pub signals: Vec<ChatSignal>,
    /// Counts up with each telling: an older one that arrives late changes nothing.
    pub sequence: u32,
}

/// A turn that just ended, or just began to wait on a person, in one session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatSignal {
    pub session: SessionKey,
    pub title: String,
    pub project: String,
    pub branch: String,
    pub kind: ChatSignalKind,
}

/// What happened to the turn: how it ended, or that it waits on a permission or a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ChatSignalKind {
    Waiting,
    Completed,
    Failed,
    Stopped,
    Interrupted,
}

/// Where a session's turn stands, as its Pane row marks it (J-CHAT).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turn {
    /// A turn waits on a permission or a question: on a person.
    Waiting,
    Running,
    /// No turn runs: the last one ended as `ended` (none before the first turn), and `unseen`
    /// while its session has not been shown since.
    Idle {
        ended: Option<ChatSignalKind>,
        unseen: bool,
    },
}

impl Turn {
    fn of(session: &client::Session) -> Self {
        // The library sets `waiting_permission` for a blocking agent question as well as for a
        // permission request, so both mark the session waiting.
        if session.waiting_permission {
            return Self::Waiting;
        }
        let ended = match session.outcome {
            Some(client::Outcome::Running) => return Self::Running,
            _ if session.running => return Self::Running,
            Some(client::Outcome::Completed) => Some(ChatSignalKind::Completed),
            Some(client::Outcome::Failed) => Some(ChatSignalKind::Failed),
            Some(client::Outcome::Stopped) => Some(ChatSignalKind::Stopped),
            Some(client::Outcome::Interrupted) => Some(ChatSignalKind::Interrupted),
            None => None,
        };
        Self::Idle {
            ended,
            unseen: session.unseen && ended.is_some(),
        }
    }

    fn busy(self) -> bool {
        !matches!(self, Self::Idle { .. })
    }

    fn needs_look(self) -> bool {
        matches!(self, Self::Waiting | Self::Idle { unseen: true, .. })
    }
}

#[derive(Debug, Clone)]
struct Row {
    title: String,
    project: String,
    branch: String,
    turn: Turn,
    /// When the session last changed: one ended turn is told once, however often it is read.
    updated_at: String,
}

impl Row {
    fn of(session: &client::Session) -> Self {
        Self {
            title: session.title.clone(),
            project: session.label.project.clone(),
            branch: session.label.branch.clone(),
            turn: Turn::of(session),
            updated_at: session.updated_at.clone(),
        }
    }

    fn signal(&self, id: &SessionId, kind: ChatSignalKind) -> ChatSignal {
        ChatSignal {
            session: session_key(id),
            title: self.title.clone(),
            project: self.project.clone(),
            branch: self.branch.clone(),
            kind,
        }
    }
}

/// Every session's row as last read, the session the person looks at, and what was last told.
#[derive(Debug, Default)]
pub(crate) struct Board {
    rows: BTreeMap<SessionId, Row>,
    looking: Option<SessionId>,
    /// The ended turn last told for each session, by when its session last changed.
    told: BTreeMap<SessionId, String>,
    /// The count last told; `None` before the first.
    counted: Option<u32>,
    /// How many times it was told.
    sequence: u32,
}

impl Board {
    /// Take in sessions as the daemon says them; `whole` when they are every session, so a
    /// session missing from them is gone. What changed for a session read before is a signal:
    /// a turn that began to wait, or a turn that ended. A session read for the first time says
    /// nothing, so what happened before this app looked is never told as new.
    pub(crate) fn observe<'a>(
        &mut self,
        sessions: impl IntoIterator<Item = &'a client::Session>,
        whole: bool,
    ) -> Vec<ChatSignal> {
        let mut listed = Vec::new();
        let mut signals = Vec::new();
        for session in sessions {
            // An archived session is out of the list and its agent closed: it never needs a look
            // (J-CHAT-ATTENTION), and once unarchived its next read is a first read again. A
            // side chat is not listed either: its panel shows how its turn stands (J-CHAT-SIDE).
            if session.shelf == client::Shelf::Archived || session.side_of.is_some() {
                self.rows.remove(&session.id);
                self.told.remove(&session.id);
                continue;
            }
            let row = Row::of(session);
            if let Some(before) = self.rows.get(&session.id) {
                signals.extend(self.signal(&session.id, before.turn, &row));
            }
            listed.push(session.id.clone());
            self.rows.insert(session.id.clone(), row);
        }
        if whole {
            self.rows.retain(|id, _| listed.contains(id));
            self.told.retain(|id, _| listed.contains(id));
        }
        signals
    }

    fn signal(&mut self, id: &SessionId, before: Turn, after: &Row) -> Option<ChatSignal> {
        match after.turn {
            Turn::Waiting if before != Turn::Waiting => {
                Some(after.signal(id, ChatSignalKind::Waiting))
            }
            Turn::Idle {
                ended: Some(kind), ..
            } if before.busy() && self.told.get(id) != Some(&after.updated_at) => {
                self.told.insert(id.clone(), after.updated_at.clone());
                Some(after.signal(id, kind))
            }
            _ => None,
        }
    }

    /// The session the person looks at now: Chat shown with it open; `None` elsewhere.
    pub(crate) fn look(&mut self, looking: Option<SessionId>) {
        self.looking = looking;
    }

    /// The session was shown: its ended turn has been seen.
    pub(crate) fn seen(&mut self, id: &SessionId) {
        if let Some(Turn::Idle { unseen, .. }) = self.rows.get_mut(id).map(|row| &mut row.turn) {
            *unseen = false;
        }
    }

    /// How many sessions need a look, the one looked at aside.
    pub(crate) fn count(&self) -> u32 {
        let count = self
            .rows
            .iter()
            .filter(|(id, row)| row.turn.needs_look() && self.looking.as_ref() != Some(*id))
            .count();
        u32::try_from(count).unwrap_or(u32::MAX)
    }

    /// Whether a turn of the session runs or waits: a session to follow while it does.
    pub(crate) fn busy(&self, id: &SessionId) -> bool {
        self.rows.get(id).is_some_and(|row| row.turn.busy())
    }

    /// The sessions whose turn runs or waits.
    pub(crate) fn busy_sessions(&self) -> Vec<SessionId> {
        self.rows
            .iter()
            .filter(|(_, row)| row.turn.busy())
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// What to tell now: the count when it changed since it was last told (always when
    /// `again`), with the signals; nothing when neither changed.
    pub(crate) fn tell(&mut self, signals: Vec<ChatSignal>, again: bool) -> Option<ChatAttention> {
        let count = self.count();
        if !again && signals.is_empty() && self.counted == Some(count) {
            return None;
        }
        self.counted = Some(count);
        self.sequence = self.sequence.wrapping_add(1);
        Some(ChatAttention {
            count,
            signals,
            sequence: self.sequence,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, at: &str) -> client::Session {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "title": format!("Session {id}"),
            "worktree": "/checkout",
            "repository": null,
            "branch": {"folder": "/checkout"},
            "label": {"project": "repo", "branch": "main"},
            "target": null,
            "view": "conversation",
            "createdAt": "2026-12-05T10:00:00Z",
            "updatedAt": at,
            "running": false,
            "waitingPermission": false,
            "outcome": null,
            "unseen": false,
            "unavailable": null,
        }))
        .expect("a session the daemon could send")
    }

    fn running(id: &str, at: &str) -> client::Session {
        client::Session {
            running: true,
            outcome: Some(client::Outcome::Running),
            ..session(id, at)
        }
    }

    fn waiting(id: &str, at: &str) -> client::Session {
        client::Session {
            waiting_permission: true,
            ..running(id, at)
        }
    }

    fn ended(id: &str, at: &str, outcome: client::Outcome, unseen: bool) -> client::Session {
        client::Session {
            outcome: Some(outcome),
            unseen,
            ..session(id, at)
        }
    }

    fn kinds(signals: &[ChatSignal]) -> Vec<(String, ChatSignalKind)> {
        signals
            .iter()
            .map(|signal| (String::from(signal.session.clone()), signal.kind))
            .collect()
    }

    fn id(text: &str) -> SessionId {
        text.parse().expect("a Chat ID")
    }

    #[test]
    fn what_happened_before_the_first_read_is_not_new() {
        let mut board = Board::default();
        let signals = board.observe(
            &[
                ended("chat-a", "1", client::Outcome::Completed, true),
                waiting("chat-b", "1"),
            ],
            true,
        );
        assert!(signals.is_empty());
        // Both still need a look: an unseen end and a wait.
        assert_eq!(board.count(), 2);
    }

    #[test]
    fn a_turn_that_ends_or_waits_is_told_once_with_its_session() {
        let mut board = Board::default();
        board.observe(&[running("chat-a", "1"), running("chat-b", "1")], true);
        let signals = board.observe(&[waiting("chat-b", "1")], false);
        assert_eq!(
            kinds(&signals),
            [("chat-b".into(), ChatSignalKind::Waiting)]
        );
        assert_eq!(signals[0].title, "Session chat-b");
        assert_eq!(
            (signals[0].project.as_str(), signals[0].branch.as_str()),
            ("repo", "main")
        );
        assert!(
            board.observe(&[waiting("chat-b", "1")], false).is_empty(),
            "a wait read again is the same wait"
        );
        let end = ended("chat-a", "2", client::Outcome::Failed, true);
        assert_eq!(
            kinds(&board.observe([&end], false)),
            [("chat-a".into(), ChatSignalKind::Failed)]
        );
        // A late read from before the end and the end read again do not tell it twice.
        board.observe(&[running("chat-a", "1")], false);
        assert!(board.observe([&end], false).is_empty());
        assert_eq!(board.count(), 2);
    }

    #[test]
    fn the_session_looked_at_and_a_seen_end_do_not_count() {
        let mut board = Board::default();
        board.observe(
            &[
                ended("chat-a", "1", client::Outcome::Completed, true),
                waiting("chat-b", "1"),
                ended("chat-c", "1", client::Outcome::Stopped, false),
                session("chat-d", "1"),
            ],
            true,
        );
        assert_eq!(board.count(), 2);
        board.look(Some(id("chat-b")));
        assert_eq!(board.count(), 1, "the waiting session is open");
        board.look(None);
        board.seen(&id("chat-a"));
        assert_eq!(
            board.count(),
            1,
            "the ended turn was seen; the wait still counts once Chat is left"
        );
        assert_eq!(board.busy_sessions(), [id("chat-b")]);
    }

    #[test]
    fn an_archived_session_never_counts_nor_tells() {
        let mut board = Board::default();
        let archived = |session: client::Session| client::Session {
            shelf: client::Shelf::Archived,
            ..session
        };
        board.observe(
            &[
                ended("chat-a", "1", client::Outcome::Completed, true),
                running("chat-b", "1"),
            ],
            true,
        );
        assert_eq!(board.count(), 1);
        // Archived with its end unseen: it leaves the count, read alone or with every session.
        board.observe(
            &[archived(ended(
                "chat-a",
                "1",
                client::Outcome::Completed,
                true,
            ))],
            false,
        );
        assert_eq!(board.count(), 0);
        let signals = board.observe(
            &[archived(ended(
                "chat-b",
                "2",
                client::Outcome::Failed,
                true,
            ))],
            true,
        );
        assert!(signals.is_empty(), "an archived session's end is not told");
        assert_eq!(board.count(), 0);
        assert!(board.busy_sessions().is_empty());
        // Unarchived, it is read afresh: its unseen end counts, without being told as new.
        let signals = board.observe(
            &[ended("chat-a", "1", client::Outcome::Completed, true)],
            true,
        );
        assert!(signals.is_empty());
        assert_eq!(board.count(), 1);
    }

    #[test]
    fn the_count_is_told_when_it_changes_and_a_gone_session_leaves_it() {
        let mut board = Board::default();
        board.observe(&[waiting("chat-a", "1")], true);
        assert_eq!(
            board.tell(Vec::new(), false),
            Some(ChatAttention {
                count: 1,
                signals: Vec::new(),
                sequence: 1,
            })
        );
        assert_eq!(board.tell(Vec::new(), false), None);
        assert_eq!(
            board.tell(Vec::new(), true).map(|told| told.sequence),
            Some(2),
            "asked again, it is told again"
        );
        board.observe(&[session("chat-b", "1")], true);
        assert_eq!(
            board.tell(Vec::new(), false).map(|told| told.count),
            Some(0)
        );
        assert!(!board.busy(&id("chat-a")));
    }
}
