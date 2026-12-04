//! Keeps a session's agent state current for as long as its agent process runs: the commands,
//! usage, title, options and mode the agent reports, in a turn and while the process is parked.

use std::sync::{Arc, Mutex};

use tokio::{sync::Notify, task::JoinHandle};

use super::transport::StateFollow;
use crate::{store::Receipts, types::SessionId};

/// The task that writes one agent process's reports into its Chat session.
pub(crate) struct Follower {
    remote: Arc<Remote>,
    task: JoinHandle<()>,
}

/// The remote session whose reports are this Chat session's, once a turn opened it.
#[derive(Default)]
struct Remote {
    id: Mutex<Option<String>>,
    bound: Notify,
}

impl Follower {
    pub(crate) fn start(
        session: SessionId,
        mut follow: StateFollow,
        receipts: Receipts,
        changed: Arc<Notify>,
    ) -> Self {
        let remote = Arc::new(Remote::default());
        let bound = remote.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    alive = follow.changed() => if !alive { return },
                    () = bound.bound.notified() => {}
                }
                let id = bound.id.lock().expect("followed remote session").clone();
                let Some((id, reported)) =
                    id.and_then(|id| follow.take(&id).map(|reported| (id, reported)))
                else {
                    continue;
                };
                if receipts
                    .record_agent_state(&session, &id, reported, false)
                    .await
                    == Ok(true)
                {
                    changed.notify_waiters();
                }
            }
        });
        Self { remote, task }
    }

    /// Take the reports of `remote` from now on, and those that came before it was bound.
    pub(crate) fn bind(&self, remote: &str) {
        *self.remote.id.lock().expect("followed remote session") = Some(remote.to_owned());
        self.remote.bound.notify_one();
    }
}

impl Drop for Follower {
    fn drop(&mut self) {
        self.task.abort();
    }
}
