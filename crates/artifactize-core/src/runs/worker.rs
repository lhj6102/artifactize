//! Internal admission gate, execution and identity-checked dead-worker settlement.
use super::{Context, Worker};
use crate::{
    process,
    store::{self, Receipts, RunView},
    types::{FailureCode, RequestStatus, RunId},
};
use tokio_util::sync::CancellationToken;
/// Bound only the internal handoff, not a verification's lifetime.
const ADMISSION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Wait until this process is the Run's admitted worker. Only the Run's compact control is
/// read, never its definitions or requests, so admission costs the same for any catalog.
async fn admission(context: &Context, id: &RunId) -> Result<(), String> {
    let identity = process::child_identity(std::process::id()).map_err(|e| e.to_string())?;
    let mut changes = crate::changes::Subscription::new(&context.state).await;
    let admitted = async {
        let mut current = store::run_control::observe(&context.state, id).await?;
        loop {
            if !current.status.is_open() {
                return Err("Run already settled before admission.".into());
            }
            let worker = current.control.as_ref().map(|control| control.worker);
            match worker {
                Some(Worker::Admitted { owner }) if owner == identity => {
                    return Ok::<_, String>(());
                }
                Some(Worker::Starting { launcher })
                | Some(Worker::Admitted { owner: launcher }) => {
                    if process::is_alive(Some(launcher)).map_err(|e| e.to_string())? {
                        changes.next_reconciled().await;
                        current = store::run_control::observe(&context.state, id).await?;
                    } else {
                        // The submitter may commit admission and exit after this control was
                        // read. A dead old identity is not a rejected handoff: read the control
                        // again before refusing it.
                        let fresh = store::run_control::observe(&context.state, id).await?;
                        if fresh.status.is_open()
                            && fresh.control.as_ref().map(|control| control.worker) == worker
                        {
                            return Err("Run worker identity was not admitted.".into());
                        }
                        current = fresh;
                    }
                }
                _ => return Err("Run worker identity was not admitted.".into()),
            }
        }
    };
    let result = tokio::time::timeout(ADMISSION_TIMEOUT, admitted)
        .await
        .map_err(|_| "Run admission expired.".to_owned())
        .and_then(std::convert::identity);
    let closed = changes.close().await;
    match (result, closed) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Err(error), Err(close)) => {
            Err(format!("{error}; closing admission subscription: {close}"))
        }
    }
}

/// A separate artifactize supervisor settles an executor crash even with no observers.
pub async fn supervise(context: &Context, id: &RunId) -> Result<(), String> {
    supervise_observing_launch(context, id, || Ok(|_| Ok(()))).await
}

/// A launch observer may take an ownership guard before spawn and register the executor
/// while the guard is held, before the executor is admitted to run anything.
#[doc(hidden)]
pub async fn supervise_observing_launch<F>(
    context: &Context,
    id: &RunId,
    before_launch: impl FnOnce() -> Result<F, String>,
) -> Result<(), String>
where
    F: FnOnce(process::ChildIdentity) -> Result<(), String>,
{
    admission(context, id).await?;
    let receipts = Receipts::open(&context.state, &context.repo).await?;
    let result = supervise_open(context, id, &receipts, before_launch).await;
    let closed = receipts.close().await;
    result.and(closed)
}

async fn supervise_open<F>(
    context: &Context,
    id: &RunId,
    receipts: &Receipts,
    before_launch: impl FnOnce() -> Result<F, String>,
) -> Result<(), String>
where
    F: FnOnce(process::ChildIdentity) -> Result<(), String>,
{
    let launched = before_launch()?;
    let supervisor = process::child_identity(std::process::id()).map_err(|e| e.to_string())?;
    let (owner, mut child) = match process::spawn_run(
        &context.executable,
        id,
        &context.repo,
        &context.state,
        process::RunEntry::Executor,
    ) {
        Ok(child) => child,
        Err(error) => {
            return fail(receipts, id, FailureCode::SpawnFailed, error.to_string()).await;
        }
    };
    if let Err(error) = launched(owner) {
        child.kill().await.map_err(|error| error.to_string())?;
        return fail(receipts, id, FailureCode::SpawnFailed, error).await;
    }
    let handed = receipts
        .control(id, move |_, control| {
            let control = control.as_mut().ok_or("Run has no worker control.")?;
            if !matches!(control.worker, Worker::Admitted { owner } if owner == supervisor) {
                return Err("Run supervision identity changed.".into());
            }
            control.worker = Worker::Admitted { owner };
            Ok(())
        })
        .await;
    if let Err(error) = handed {
        fail(receipts, id, FailureCode::SpawnFailed, error).await?;
    }
    child.wait().await.map_err(|e| e.to_string())?;
    // Only a Run its executor left open is read whole, to settle it.
    if store::run_control::observe(&context.state, id)
        .await?
        .status
        .is_open()
    {
        let view = store::read_run(&context.state, id).await?;
        if view.run.status().is_open() {
            recover(&context.state, &view).await?;
        }
    }
    Ok(())
}

pub async fn execute(context: &Context, id: &RunId) -> Result<(), String> {
    admission(context, id).await?;
    let run = store::read_run_record(&context.state, id).await?;
    let receipts = Receipts::open(&context.state, &context.repo).await?;
    let mut changes = crate::changes::Subscription::new(&context.state).await;
    let result = execute_admitted(context, id, run, &mut changes, &receipts).await;
    let closed = changes.close().await;
    let result = match (result, closed) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Err(error), Err(close)) => Err(format!("{error}; closing worker subscription: {close}")),
    };
    let closed = receipts.close().await;
    result.and(closed)
}

async fn execute_admitted(
    context: &Context,
    id: &RunId,
    run: store::Run,
    changes: &mut crate::changes::Subscription,
    receipts: &Receipts,
) -> Result<(), String> {
    // Cancellation is in the Run's compact control: watching for it never decodes the Run.
    let cancelling = async || {
        store::run_control::observe(&context.state, id)
            .await
            .map(|current| {
                current
                    .control
                    .as_ref()
                    .is_some_and(super::Control::is_cancelling)
            })
    };
    let changed = async || {
        changes.next_reconciled().await;
    };
    execute_watched(id, run, receipts, until_cancelling(cancelling, changed)).await
}

/// Return once the Run's control asks for cancellation. A read that fails, such as one that
/// outwaited [`store::SQLITE_BUSY_TIMEOUT`] behind another process's write, observed nothing:
/// it is no reason to end the Run (#534), whose own writes report a state that stays unusable.
/// The next change or reconciliation reads again, so a cancellation still counts once a read
/// succeeds. Only the first failure of a streak and the recovery are logged, to the Run's
/// worker diagnostics, so a long outage adds two lines.
async fn until_cancelling(
    mut cancelling: impl AsyncFnMut() -> Result<bool, String>,
    mut changed: impl AsyncFnMut(),
) {
    let mut failed = 0_u64;
    loop {
        match cancelling().await {
            Ok(true) => return,
            Ok(false) if failed > 0 => {
                eprintln!("Run control read again after {failed} failed reads.");
                failed = 0;
            }
            Ok(false) => {}
            Err(error) => {
                if failed == 0 {
                    eprintln!("Run control could not be read; reading it again: {error}");
                }
                failed += 1;
            }
        }
        changed().await;
    }
}

/// Execute the admitted Run, cancelling it once `cancelled` completes.
async fn execute_watched(
    id: &RunId,
    run: store::Run,
    receipts: &Receipts,
    cancelled: impl std::future::Future<Output = ()>,
) -> Result<(), String> {
    let cancellation = CancellationToken::new();
    if run
        .control
        .as_ref()
        .is_some_and(super::Control::is_cancelling)
    {
        cancellation.cancel();
    }
    tokio::pin!(cancelled);
    let execution = crate::project::verify::execute(run, receipts, cancellation.clone());
    tokio::pin!(execution);
    let result = tokio::select! {
        result = &mut execution => result,
        () = &mut cancelled => {
            cancellation.cancel();
            execution.await
        }
    };
    match result {
        Ok(_) => Ok(()),
        Err(error) => {
            let code = if cancellation.is_cancelled() {
                FailureCode::Cancelled
            } else {
                error.code()
            };
            fail(receipts, id, code, error.to_string()).await
        }
    }
}

pub(super) async fn fail(
    receipts: &Receipts,
    id: &RunId,
    code: FailureCode,
    error: String,
) -> Result<(), String> {
    receipts.fail_run(id, code, error).await
}

pub(super) async fn recover(state: &std::path::Path, view: &RunView) -> Result<(), String> {
    let receipts = Receipts::open(state, &view.run.repo_path).await?;
    let result = recover_in(&receipts, state, view).await;
    let closed = receipts.close().await;
    result.and(closed)
}

pub(super) async fn recover_in(
    receipts: &Receipts,
    state: &std::path::Path,
    view: &RunView,
) -> Result<(), String> {
    if let Some(super::Control {
        worker: Worker::Admitted { owner },
        ..
    }) = &view.run.control
    {
        crate::platform::kill_saved_session(*owner).map_err(|e| e.to_string())?;
    }
    // Joined requests never confer ownership of another Run's child.
    for request in &view.requests {
        if !request.joined
            && let Some(child) = &request.child
        {
            crate::platform::kill_saved_group(process::ChildIdentity {
                pid: child.pid,
                start_time: child.start_time,
            })
            .map_err(|e| e.to_string())?;
        }
    }
    crate::tools::sessions::recover(state).map_err(|e| e.to_string())?;
    receipts
        .retire_worker(&view.run.id, FailureCode::OwnerDied)
        .await?;
    let mut run = view.run.clone();
    run.state = store::RunState::Error {
        at: crate::broker::now(),
        error: Some("Run worker died; interrupted work is not replayed.".into()),
    };
    if let Some(control) = &mut run.control {
        control.failure_code = Some(FailureCode::OwnerDied);
    }
    let requests: Vec<_> = view
        .requests
        .iter()
        .map(|view| {
            let mut request = store::Request::clone(view);
            if !matches!(
                request.status(),
                RequestStatus::Green | RequestStatus::Red | RequestStatus::Error
            ) {
                request.state = store::RequestState::failed(
                    "Run worker died.".into(),
                    Some(FailureCode::OwnerDied),
                    crate::broker::now(),
                );
            }
            request
        })
        .collect();
    receipts.finish(&run, &requests).await
}

#[cfg(test)]
#[path = "tests/worker.rs"]
mod tests;
