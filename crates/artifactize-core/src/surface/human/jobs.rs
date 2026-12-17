//! Coordinate review actions across the IPC surfaces which share one desktop app.
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use crate::types::RequestId;
use tokio_util::sync::CancellationToken;

use crate::surface::{Failure, ids::JobId};

/// Job numbers are local to the WebView that sent them, not part of the JSON payload.
#[derive(Clone, PartialEq, Eq)]
pub struct Caller(String);

impl Caller {
    pub fn new(label: &str) -> Self {
        Self(label.to_owned())
    }
    pub(crate) fn label(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
impl Caller {
    pub(crate) fn test_main() -> Self {
        Self("main".into())
    }
}

type Key = (String, JobId);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Ordinary,
    Tool,
    /// Submit after stopping tools on the affected reviews.
    Finish,
    /// Release and quit can stop tools and submissions from another webview.
    Quit,
}

struct Running {
    ids: Vec<RequestId>,
    action: Action,
    cancel: CancellationToken,
    done: CancellationToken,
}

#[derive(Clone, Default)]
pub(super) struct Jobs(Arc<Mutex<BTreeMap<Key, Running>>>);

impl Jobs {
    pub(super) fn begin(
        &self,
        caller: Caller,
        job: JobId,
        ids: Vec<RequestId>,
        action: Action,
    ) -> Result<Lease, Failure> {
        let mut lease = self.register(caller, job, action)?;
        lease.admit(ids)?;
        Ok(lease)
    }

    /// Register before the first asynchronous read, so cancellation can reach preparation.
    pub(super) fn register(
        &self,
        caller: Caller,
        job: JobId,
        action: Action,
    ) -> Result<Lease, Failure> {
        let key = (caller.0, job);
        let mut live = self.0.lock().expect("jobs lock");
        if live.contains_key(&key) {
            return Err(Failure::Action(
                "That job is already running in this window.".into(),
            ));
        }
        let cancel = CancellationToken::new();
        live.insert(
            key.clone(),
            Running {
                ids: Vec::new(),
                action,
                cancel: cancel.clone(),
                done: CancellationToken::new(),
            },
        );
        Ok(Lease {
            jobs: self.clone(),
            key,
            cancel,
            tools: Vec::new(),
        })
    }

    pub(super) fn cancel(&self, caller: Caller, job: JobId) {
        if let Some(work) = self.0.lock().expect("jobs lock").get(&(caller.0, job)) {
            work.cancel.cancel();
        }
    }

    pub(super) fn cancel_all(&self) {
        for work in self.0.lock().expect("jobs lock").values() {
            work.cancel.cancel();
        }
    }
}

/// Holds admission until the IPC operation, including tool cleanup, has finished.
pub(crate) struct Lease {
    jobs: Jobs,
    key: Key,
    pub(crate) cancel: CancellationToken,
    tools: Vec<CancellationToken>,
}

impl Lease {
    /// After resolving the exact owner, reserve it against the other review surfaces.
    pub(super) fn admit(&mut self, ids: Vec<RequestId>) -> Result<(), Failure> {
        let mut live = self.jobs.0.lock().expect("jobs lock");
        if self.cancel.is_cancelled() {
            return Err(Failure::Action("Review action cancelled.".into()));
        }
        let action = live[&self.key].action;
        let mut tools = Vec::new();
        for (key, work) in &*live {
            if key == &self.key || !work.ids.iter().any(|id| ids.contains(id)) {
                continue;
            }
            if matches!(
                (action, work.action),
                (Action::Finish | Action::Quit, Action::Tool) | (Action::Quit, Action::Finish)
            ) {
                tools.push((work.cancel.clone(), work.done.clone()));
            } else {
                return Err(Failure::Action(
                    "This review already has work in progress.".into(),
                ));
            }
        }
        live.get_mut(&self.key).expect("live lease").ids = ids;
        // Reserve the submit before cancellation; no other tool can start in the gap.
        self.tools = tools
            .into_iter()
            .map(|(cancel, done)| {
                cancel.cancel();
                done
            })
            .collect();
        Ok(())
    }

    /// A lookup does not hold a job open after its caller cancels it.
    pub(crate) fn belongs_to(&self, caller: &Caller, job: JobId) -> bool {
        self.key.0 == caller.0 && self.key.1 == job
    }

    pub(crate) async fn prepare<T>(
        &self,
        read: impl Future<Output = Result<T, Failure>>,
    ) -> Result<T, Failure> {
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => Err(Failure::Action("Review action cancelled.".into())),
            result = read => result,
        }
    }

    pub(super) async fn ready(&self) -> Result<(), Failure> {
        for tool in &self.tools {
            tool.cancelled().await;
        }
        if self.cancel.is_cancelled() {
            return Err(Failure::Action("Review action cancelled.".into()));
        }
        Ok(())
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut live = self.jobs.0.lock().expect("jobs lock");
        if let Some(work) = live.remove(&self.key) {
            work.done.cancel();
        }
    }
}

#[cfg(test)]
mod tests;
