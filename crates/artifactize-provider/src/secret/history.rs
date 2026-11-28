//! A live conversation remembers the credentials its sources know, not just their latest values.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};

use super::Inventory;
use crate::auth::Location;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Providers,
    Codex,
}

type Values = Mutex<Inventory>;

struct Subscription {
    source: Source,
    directory: PathBuf,
    history: Weak<Values>,
}

// Weak entries never keep secrets (or a conversation) alive after the client drops.
static SUBSCRIBERS: Mutex<Vec<Subscription>> = Mutex::new(Vec::new());

#[derive(Default)]
pub(crate) struct History(Arc<Values>);

impl History {
    pub(crate) fn watch(providers: Option<&Location>, codex: Option<&Location>) -> Self {
        let history = Self::default();
        let mut subscribers = SUBSCRIBERS.lock().unwrap();
        subscribers.retain(|entry| entry.history.strong_count() != 0);
        for (source, location) in [(Source::Providers, providers), (Source::Codex, codex)] {
            if let Some(location) = location.filter(|location| !location.is_refused()) {
                subscribers.push(Subscription {
                    source,
                    directory: location.path().to_owned(),
                    history: Arc::downgrade(&history.0),
                });
            }
        }
        history
    }

    pub(crate) fn update(&self, observed: Inventory) -> Inventory {
        let mut known = self.0.lock().unwrap();
        known.merge(observed);
        known.clone()
    }
}

/// Record values before a provider store can expose or replace them. A client sees both
/// sides of a rotation even if no turn or delivery snapshot runs between successive writes.
pub(crate) fn record<'a>(source: Source, directory: &Path, values: impl Iterator<Item = &'a str>) {
    let mut subscribers = SUBSCRIBERS.lock().unwrap();
    let mut values = Some(values);
    let mut observed = Inventory::default();
    subscribers.retain(|entry| {
        let Some(history) = entry.history.upgrade() else {
            return false;
        };
        if entry.source == source && entry.directory == directory {
            if let Some(values) = values.take() {
                observed = Inventory::new(values.map(str::to_owned));
            }
            history.lock().unwrap().merge(observed.clone());
        }
        true
    });
}
