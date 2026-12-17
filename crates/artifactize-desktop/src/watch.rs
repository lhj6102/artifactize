//! Live updates: the state's invalidation hub, as the terminal monitor subscribes to it, and
//! a rescan of which worktrees exist, which no state change reports. Hints only say what to
//! read again: the next load reads what they named, and the frontend reads through the
//! commands.
use crate::App;
use artifactize_core::{
    changes::Change,
    runs::{Follow, FollowUpdate},
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tauri::Manager;
use tauri_specta::Event;

use artifactize_core::surface::RESCAN;

/// The state changed, or (`resync`) hints may have been missed: read it afresh.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct StateChanged {
    pub resync: bool,
}

/// A saved Run finished, even if Verify is not showing its branch.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct RunFinished {
    pub run: crate::ids::RunKey,
    pub branch: crate::browse::BranchKey,
}

/// An Agent session's transcript or a Chat session changed; what shows it reads it again.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct SessionChanged {
    pub session: crate::ids::SessionKey,
}

/// Chat sessions read by a window may be the only record of a live worktree.
#[derive(Default, Clone)]
pub(crate) struct ChatWorktrees(Arc<Mutex<BTreeMap<PathBuf, Checkout>>>);

type Checkout = Option<artifactize_core::repository::Identity>;

/// The checkout Chat recorded for a session, as the Verify library names one.
fn checkout(
    identity: Option<&artifactize_chat_client::Identity>,
) -> artifactize_core::repository::Identity {
    let identity = identity.cloned().unwrap_or_default();
    artifactize_core::repository::Identity {
        common_dir: identity.common_dir,
        worktree_path: identity.worktree_path,
        branch: identity.branch,
    }
}

impl ChatWorktrees {
    pub(crate) fn watch(&self, sessions: &[artifactize_chat_client::Session]) {
        let mut known = self.0.lock().expect("Chat worktrees lock");
        for session in sessions {
            // Use the observation sent to the frontend, not a second filesystem read.
            // A change since the library's read must be visible to the next rescan.
            let checkout = session
                .unavailable
                .is_none()
                .then(|| checkout(session.repository.as_ref()));
            // Once registered, only the rescan consumes filesystem transitions.
            known.entry(session.worktree.clone()).or_insert(checkout);
        }
    }

    fn rescan(&self) -> bool {
        let snapshot = self.0.lock().expect("Chat worktrees lock").clone();
        let changed: Vec<_> = snapshot
            .into_iter()
            .filter_map(|(path, before)| {
                let current = artifactize_core::platform::is_directory(&path)
                    .then(|| artifactize_core::repository::identify(&path));
                (before != current).then_some((path, current))
            })
            .collect();
        if changed.is_empty() {
            return false;
        }
        self.0.lock().expect("Chat worktrees lock").extend(changed);
        true
    }
}

/// Forward the hub's hints to every window until the app exits. The subscription itself
/// reconciles missed commits and database replacement every few seconds. Every [`RESCAN`]
/// the live branches are listed again, and a change is a hint as well.
pub fn spawn<R: tauri::Runtime>(app: tauri::AppHandle<R>, state: PathBuf) {
    let hub = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut follow = Follow::new(&state).await;
        loop {
            let FollowUpdate { change, finished } = follow.next().await;
            let state = hub.state::<App>();
            for completion in finished {
                let event = RunFinished {
                    branch: crate::browse::BranchKey::new(&completion.place),
                    run: completion.run.into(),
                };
                if event.emit(&hub).is_err() {
                    return;
                }
            }
            let Some(change) = change else { continue };
            state.invalidate(&change).await;
            let sent = match change {
                Change::StateInvalidated | Change::RunInvalidated(_) => {
                    StateChanged { resync: false }.emit(&hub)
                }
                Change::Resync => StateChanged { resync: true }.emit(&hub),
                Change::DraftInvalidated(id) => HumanDraftChanged { id: id.into() }.emit(&hub),
                Change::SessionInvalidated(id) => SessionChanged { session: id.into() }.emit(&hub),
            };
            // The app is closing; nobody listens any more.
            if sent.is_err() {
                return;
            }
        }
    });
    tauri::async_runtime::spawn(async move {
        let mut ticks = tokio::time::interval(RESCAN);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            // A failed read is the next load's notice; the rescan tries again next tick.
            let app_state = app.state::<App>();
            for session in app_state.chat.changed_sessions().await {
                if (SessionChanged { session }).emit(&app).is_err() {
                    return;
                }
            }
            let branches_changed = app_state.rescan().await;
            let observed = app_state.chat_worktrees.clone();
            let chat_worktrees_changed = crate::failure::joined(
                tokio::task::spawn_blocking(move || observed.rescan()).await,
            )
            .unwrap_or(false);
            if (branches_changed || chat_worktrees_changed)
                && (StateChanged { resync: false }).emit(&app).is_err()
            {
                return;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chat_only_worktree_disappearing_invalidates_once() {
        let root = tempfile::tempdir().unwrap();
        let worktree = root.path().join("chat-only");
        std::fs::create_dir(&worktree).unwrap();
        let watched = ChatWorktrees::default();
        watched
            .0
            .lock()
            .unwrap()
            .insert(worktree.clone(), Some(Default::default()));
        assert!(!watched.rescan());
        std::fs::remove_dir(worktree).unwrap();
        assert!(watched.rescan());
        assert!(!watched.rescan());
    }
}

#[derive(Debug, Clone, Serialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct ActiveReviewChanged {
    pub request: Option<crate::ids::RequestKey>,
}

#[derive(Debug, Clone, Serialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct HumanToolLog {
    pub logs: Vec<artifactize_core::surface::human::log::KeyedLog>,
}

#[derive(Debug, Clone, Serialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct CurrentChanged {
    pub branch: crate::browse::BranchKey,
}

#[derive(Debug, Clone, Serialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct HumanDraftChanged {
    pub id: crate::ids::RequestKey,
}
