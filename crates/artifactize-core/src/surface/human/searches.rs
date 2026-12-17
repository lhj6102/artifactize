//! Share an in-flight Review query across windows and hints, never a settled cache.
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::OnceCell;

use super::search::ReviewPage;
use crate::surface::Failure;

type Reply = Result<ReviewPage, Failure>;
type InFlight = OnceCell<Reply>;
type Queries = BTreeMap<(String, u32), Weak<InFlight>>;

#[derive(Default)]
pub(super) struct Searches {
    pending: Mutex<Queries>,
    // Different queries can still arrive from multiple windows. Keep one database reader.
    reader: tokio::sync::Mutex<()>,
    listed: Mutex<BTreeMap<PathBuf, bool>>,
}

impl Searches {
    pub(super) fn watch(&self, page: &ReviewPage) {
        let mut listed = self.listed.lock().expect("Review repository list lock");
        for review in &page.reviews {
            listed.insert(review.worktree.to_path(), true);
        }
    }

    pub(super) fn watch_workspaces(&self, workspaces: impl IntoIterator<Item = PathBuf>) {
        let mut listed = self.listed.lock().expect("Review repository list lock");
        for workspace in workspaces {
            listed
                .entry(workspace)
                .or_insert_with_key(|path| crate::platform::is_directory(path));
        }
    }

    /// A directory can be removed without any matching Verify or SQLite change.
    pub fn rescan(&self) -> bool {
        let mut listed = self.listed.lock().expect("Review repository list lock");
        let mut changed = false;
        for (path, exists) in &mut *listed {
            let present = crate::platform::is_directory(path);
            changed |= present != *exists;
            *exists = present;
        }
        changed
    }

    /// A request following an invalidation must not join an older in-flight page.
    pub(super) fn invalidate(&self) {
        self.pending.lock().expect("Review searches lock").clear();
    }

    pub(super) async fn read(
        &self,
        query: String,
        start: u32,
        load: impl Future<Output = Reply>,
    ) -> Reply {
        let pending = {
            let mut in_flight = self.pending.lock().expect("Review searches lock");
            in_flight.retain(|_, read| read.strong_count() != 0);
            let entry = in_flight.entry((query, start)).or_default();
            entry.upgrade().unwrap_or_else(|| {
                let created = Arc::new(OnceCell::new());
                *entry = Arc::downgrade(&created);
                created
            })
        };
        pending
            .get_or_init(|| async {
                let _reader = self.reader.lock().await;
                load.await
            })
            .await
            .clone()
    }
}

#[cfg(test)]
mod tests;
