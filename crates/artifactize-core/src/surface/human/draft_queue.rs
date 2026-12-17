//! Draft writes and verdict submission share the original request's FIFO, across windows.
use std::{
    collections::{BTreeMap, BTreeSet},
    future::{Future, poll_fn},
    sync::{Arc, Mutex, Weak},
    task::Poll,
};

use crate::types::RequestId;
use tokio::sync::{Mutex as Gate, MutexGuard, OwnedMutexGuard};

use crate::surface::Failure;

#[derive(Default)]
pub(super) struct DraftQueue {
    /// Resolve aliases and enqueue in admission order before letting the next command resolve.
    admit: Gate<()>,
    owners: Mutex<BTreeMap<RequestId, Weak<Gate<()>>>>,
}

pub(crate) struct Turns {
    pub(crate) owners: Vec<RequestId>,
    _held: Vec<OwnedMutexGuard<()>>,
}

pub struct Drained<'a> {
    _admission: MutexGuard<'a, ()>,
    _held: Vec<OwnedMutexGuard<()>>,
}

impl DraftQueue {
    /// Hold admission closed for quit and drain every operation already accepted.
    pub(super) async fn drain(&self) -> Drained<'_> {
        let admission = self.admit.lock().await;
        let gates: Vec<_> = self
            .owners
            .lock()
            .expect("draft queues lock")
            .values()
            .filter_map(Weak::upgrade)
            .collect();
        let mut held = Vec::with_capacity(gates.len());
        for gate in gates {
            held.push(gate.lock_owned().await);
        }
        Drained {
            _admission: admission,
            _held: held,
        }
    }

    pub(super) async fn enter(
        &self,
        resolve: impl Future<Output = Result<Vec<RequestId>, Failure>>,
    ) -> Result<Turns, Failure> {
        let admission = self.admit.lock().await;
        let owners: Vec<_> = resolve
            .await?
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let gates: Vec<_> = {
            let mut gates = self.owners.lock().expect("draft queues lock");
            gates.retain(|_, gate| gate.strong_count() != 0);
            owners
                .iter()
                .map(|owner| {
                    let slot = gates.entry(owner.clone()).or_default();
                    slot.upgrade().unwrap_or_else(|| {
                        let gate = Arc::new(Gate::new(()));
                        *slot = Arc::downgrade(&gate);
                        gate
                    })
                })
                .collect()
        };
        let mut held = Vec::new();
        let mut waiting = Vec::new();
        for gate in gates {
            let mut turn = Box::pin(gate.lock_owned());
            // Tokio's fair mutex records the waiter on the first poll. Do this before
            // unlocking admission, but never hold admission while another review writes.
            match poll_fn(|cx| Poll::Ready(turn.as_mut().poll(cx))).await {
                Poll::Ready(guard) => held.push(guard),
                Poll::Pending => waiting.push(turn),
            }
        }
        drop(admission);
        for turn in waiting {
            held.push(turn.await);
        }
        Ok(Turns {
            owners,
            _held: held,
        })
    }
}

#[cfg(test)]
mod tests;
