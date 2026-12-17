//! Verify and Review's typed view models and actions. A host supplies a window identity,
//! optional additional checkout lookup and a way to deliver events. It never opens the store.
pub mod browse;
mod browser;
pub mod code;
pub mod definitions;
pub mod detail;
pub mod failure;
mod generation;
pub mod graph;
pub mod human;
pub mod ids;
pub mod request;
pub mod status;
pub mod tools;
pub mod transcript;
pub mod viewer;

use crate::{changes::Change, monitor::Origin, types::ReviewerId};
pub use browser::Browser;
pub use failure::Failure;
use futures_util::future::BoxFuture;
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock, atomic::AtomicBool},
    time::Duration,
};

/// Worktree changes don't require a state write. Rescan them on both surfaces.
pub const RESCAN: Duration = Duration::from_secs(2);

type Lookup = Box<
    dyn Fn(browse::BranchKey, Failure) -> BoxFuture<'static, Result<PathBuf, Failure>>
        + Send
        + Sync,
>;

struct Launch {
    state: PathBuf,
    reviewer: ReviewerId,
}

/// The host discards windows tied to replaced state, or hides an inactive overlay.
#[derive(Clone, Copy)]
pub enum WindowEvent {
    Replaced,
    Inactive,
}

/// One independent navigation and snapshot, sharing review jobs, viewer sessions and drafts
/// with other windows of this host. Closing a tab never owns the lifetime of a Run.
pub struct App {
    launch: Arc<Launch>,
    pub browse: browse::Browse,
    code: code::Saved,
    pub human: Arc<human::Reviews>,
    pub currents: Arc<graph::current::Currents>,
    sites: tools::Sites,
    transcripts: transcript::Transcripts,
    generation: Arc<generation::Generation>,
    pub viewers: Arc<viewer::Sessions>,
    pub closing: AtomicBool,
    lookup: Option<Lookup>,
    windows: OnceLock<Box<dyn Fn(WindowEvent) + Send + Sync>>,
}

impl App {
    pub fn desktop<F, Fut>(
        state: PathBuf,
        reviewer: ReviewerId,
        repo: Option<PathBuf>,
        lookup: F,
    ) -> Self
    where
        F: Fn(browse::BranchKey, Failure) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<PathBuf, Failure>> + Send + 'static,
    {
        Self {
            lookup: Some(Box::new(move |branch, error| {
                Box::pin(lookup(branch, error))
            })),
            ..Self::new(Launch { state, reviewer }, repo, human::Reviews::default())
        }
    }

    fn new(launch: Launch, repo: Option<PathBuf>, reviews: human::Reviews) -> Self {
        Self {
            launch: Arc::new(launch),
            browse: browse::Browse::new(repo),
            code: code::Saved::default(),
            human: Arc::new(reviews),
            currents: Arc::default(),
            sites: tools::Sites::default(),
            transcripts: transcript::Transcripts::default(),
            generation: Arc::default(),
            viewers: Arc::default(),
            closing: AtomicBool::default(),
            lookup: None,
            windows: OnceLock::new(),
        }
    }

    fn tab(&self) -> Self {
        Self {
            launch: self.launch.clone(),
            browse: browse::Browse::new(None),
            code: code::Saved::default(),
            human: self.human.clone(),
            currents: Arc::default(),
            sites: tools::Sites::default(),
            transcripts: transcript::Transcripts::default(),
            generation: self.generation.clone(),
            viewers: self.viewers.clone(),
            closing: AtomicBool::default(),
            lookup: None,
            windows: OnceLock::new(),
        }
    }

    pub fn on_window(&self, notify: impl Fn(WindowEvent) + Send + Sync + 'static) {
        let _ = self.windows.set(Box::new(notify));
    }

    fn notify(&self, event: WindowEvent) {
        if let Some(notify) = self.windows.get() {
            notify(event);
        }
    }

    pub async fn current_workspace(&self, branch: &browse::BranchKey) -> Result<PathBuf, Failure> {
        let place = branch.to_place();
        let error = match self.browse.branch(&place) {
            Ok(listed) => match place.checked_workspace(listed.workspace).await {
                Ok(workspace) => return Ok(workspace),
                Err(error) => Failure::Missing(error),
            },
            Err(error) => error,
        };
        match &self.lookup {
            Some(lookup) => lookup(branch.clone(), error).await,
            None => Err(error),
        }
    }

    fn observe(&self, origin: Origin) -> u32 {
        self.generation.observe(origin, || {
            self.human.reset();
            self.currents.reset();
            self.viewers.reset();
            self.notify(WindowEvent::Replaced);
        })
    }

    /// Apply a state hint to the underlying snapshots before asking the UI to read again.
    pub async fn invalidate(&self, change: &Change) {
        self.browse.invalidate(change);
        if !matches!(change, Change::SessionInvalidated(_)) {
            viewer::refresh_active(self).await;
        }
        if matches!(
            change,
            Change::RunInvalidated(_) | Change::StateInvalidated | Change::Resync
        ) {
            self.human.review_status_changed();
            self.human.invalidate_searches();
        }
    }

    pub async fn rescan(&self) -> bool {
        let branches = browse::rescan(self).await.unwrap_or(false);
        let reviews = self.human.review_worktrees_changed();
        if reviews {
            self.human.invalidate_searches();
        }
        branches || reviews
    }
}
