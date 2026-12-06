//! Finish a dropped child's owned scope and wait for its exact native child.

use std::{
    io,
    sync::{Mutex, OnceLock},
};
use tokio::{
    process::Child,
    runtime::{Builder, Handle},
    signal::unix::{SignalKind, signal},
};

use super::{Scope, wait_empty};
use crate::platform::{executable::Lease, process::ChildIdentity};

pub(super) fn reap(mut child: Child, lease: Option<Lease>, scope: Option<(ChildIdentity, Scope)>) {
    let job = async move {
        let _lease = lease;
        if let Some((identity, scope)) = scope {
            let _ = tokio::task::spawn_blocking(move || wait_empty(identity, &scope)).await;
        }
        // The child's Tokio pidfd (if any) is registered with the original runtime.
        // Listen on this runtime instead, but reap only via the child's own handle.
        let Ok(mut exited) = signal(SignalKind::child()) else {
            return;
        };
        while matches!(child.try_wait(), Ok(None)) && exited.recv().await.is_some() {}
    };
    if let Ok(executor) = executor() {
        executor.spawn(job);
    } else if let Ok(caller) = Handle::try_current() {
        caller.spawn(job);
    }
}

fn executor() -> io::Result<&'static Handle> {
    static EXECUTOR: OnceLock<Handle> = OnceLock::new();
    static START: Mutex<()> = Mutex::new(());
    if let Some(executor) = EXECUTOR.get() {
        return Ok(executor);
    }
    // Initialize once without caching an operating-system error forever.
    let _start = START.lock().expect("child reaper startup lock");
    if let Some(executor) = EXECUTOR.get() {
        return Ok(executor);
    }
    let runtime = Builder::new_current_thread().enable_io().build()?;
    let handle = runtime.handle().clone();
    std::thread::Builder::new()
        .name("child-reaper".into())
        .spawn(move || runtime.block_on(std::future::pending::<()>()))?;
    Ok(EXECUTOR.get_or_init(|| handle))
}
