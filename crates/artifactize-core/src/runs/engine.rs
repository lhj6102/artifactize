//! Single-owner Verify engine daemon: owns scheduling, the global eval queue, cross-Run
//! deduplication, and SQLite state writes for one state directory.

mod client;
mod coordinator;
mod transport;

pub(crate) use client::{cancel_run, submit_run};
pub(crate) use coordinator::{Coordinator, EngineClaim, ExecutionLease, InFlightOutcome};

use std::{path::Path, sync::Arc, time::Duration};

use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::{
    platform, process,
    runs::{CancelAcknowledgement, Control, observe, worker},
    store::{self, Receipts},
    types::{FailureCode, RunId},
};

use transport::{
    ClientFrame, EngineEndpoint, ServerFrame, Stream, VERSION, read_frame, validate_peer,
    write_frame,
};

/// Brief drain window after the last active Run settles before stopping the idle engine:
/// keeps the engine warm across back-to-back submissions while exiting promptly when idle.
const IDLE_DRAIN: Duration = Duration::from_millis(150);
/// Bound one client's handshake so an abandoned connection cannot occupy an engine slot.
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
/// Check periodically whether the state directory itself was removed while idle.
const STATE_CHECK: Duration = Duration::from_millis(500);

/// Run the single-owner Verify engine daemon for `state`. Exits `Ok(())` cleanly if another
/// engine already owns `state` or once all submitted Runs have settled and the engine drains.
pub async fn serve(state: &Path) -> Result<(), String> {
    serve_with_hook(state, None).await
}

/// Optional test hook invoked inside the engine right before executing a newly submitted Run
/// (allows deterministic admission-gate tests without shipping test logic in production CLI).
#[doc(hidden)]
pub type BeforeRunHook = Arc<
    dyn Fn(
            &Path,
            &RunId,
        )
            -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>>
        + Send
        + Sync,
>;

/// How long a newly spawned Verify engine retries taking `engine.lock` when a previous
/// engine is mid-shutdown (unlinked its socket but still flushing its final WAL checkpoint).
const TAKEOVER_WAIT: Duration = Duration::from_secs(2);
/// Retry interval while waiting for a draining Verify engine to release `engine.lock`.
const TAKEOVER_POLL: Duration = Duration::from_millis(20);

#[doc(hidden)]
pub async fn serve_with_hook(
    state: &Path,
    before_run: Option<BeforeRunHook>,
) -> Result<(), String> {
    let state = crate::workspace::canonical_target(&store::state_dir(Some(state))?)
        .map_err(|error| error.to_string())?;
    platform::create_private_dir_all(&state).map_err(|error| error.to_string())?;
    let endpoint = EngineEndpoint::new(&state).map_err(|error| error.to_string())?;
    let takeover_deadline = tokio::time::Instant::now() + TAKEOVER_WAIT;
    let _owner_lock = loop {
        if let Some(lock) = endpoint.take_owner().map_err(|error| error.to_string())? {
            break lock;
        }
        // If another Verify engine is already actively accepting connections, exit cleanly;
        // otherwise it may be mid-shutdown flushing its final checkpoint, so retry briefly.
        if endpoint.connect().await.is_ok() || tokio::time::Instant::now() >= takeover_deadline {
            return Ok(());
        }
        tokio::time::sleep(TAKEOVER_POLL).await;
    };
    let owner = process::child_identity(std::process::id()).map_err(|error| error.to_string())?;

    // Recover any Runs left open by a previously crashed engine before accepting new work.
    if platform::paths::target_is_file(&state.join(store::DATABASE)) {
        crate::runs::reconcile_open(&state).await;
    }

    let receipts = Receipts::open_state(&state).await?;
    let listener = endpoint.listen().map_err(|error| error.to_string())?;
    let coordinator = Coordinator::new(state.clone(), owner, receipts.clone());
    let shutdown = CancellationToken::new();

    let result = run_server(
        listener,
        endpoint,
        coordinator.clone(),
        before_run,
        shutdown.clone(),
    )
    .await;

    // Best-effort clean WAL truncation on idle exit before closing SQLite handles.
    let _ = receipts.checkpoint_truncate().await;
    let closed = receipts.close().await;
    result.and(closed)
}

async fn run_server(
    mut listener: transport::Listener,
    endpoint: EngineEndpoint,
    coordinator: Arc<Coordinator>,
    before_run: Option<BeforeRunHook>,
    shutdown: CancellationToken,
) -> Result<(), String> {
    let mut clients = JoinSet::new();
    let mut run_tasks = JoinSet::new();
    let (run_tx, mut run_rx) = tokio::sync::mpsc::unbounded_channel::<SpawnedRun>();
    let mut state_check = tokio::time::interval(STATE_CHECK);
    state_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    state_check.tick().await;

    let mut idle_since: Option<tokio::time::Instant> = Some(tokio::time::Instant::now());

    loop {
        if coordinator.is_idle() {
            if idle_since.is_none() {
                idle_since = Some(tokio::time::Instant::now());
            }
        } else {
            idle_since = None;
        }
        let idle_deadline = idle_since.map(|since| since + IDLE_DRAIN);
        if let Some(deadline) = idle_deadline
            && tokio::time::Instant::now() >= deadline
            && coordinator.try_begin_shutdown()
        {
            break;
        }

        let activity = coordinator.activity_notified();
        tokio::select! {
            _ = shutdown.cancelled() => {
                coordinator.try_begin_shutdown();
                break;
            }
            Some(spawned) = run_rx.recv() => {
                idle_since = None;
                let coord = coordinator.clone();
                let hook = before_run.clone();
                run_tasks.spawn(async move {
                    execute_managed_run(coord, spawned, hook).await;
                });
            }
            Some(joined) = run_tasks.join_next(), if !run_tasks.is_empty() => {
                let _ = crate::task::joined(joined);
            }
            Some(joined) = clients.join_next(), if !clients.is_empty() => {
                let _ = crate::task::joined(joined);
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok(stream) => {
                        let coord = coordinator.clone();
                        let id = endpoint.identity.clone();
                        let tx = run_tx.clone();
                        let stop = shutdown.clone();
                        clients.spawn(async move {
                            let _ = handle_client(stream, id, coord, tx, stop).await;
                        });
                    }
                    Err(error) => {
                        return Err(format!("Verify engine accept failed: {error}"));
                    }
                }
            }
            _ = activity => {}
            _ = tokio::time::sleep_until(idle_deadline.unwrap_or_else(tokio::time::Instant::now)),
                if idle_deadline.is_some() => {}
            _ = state_check.tick() => {
                if !platform::paths::target_is_dir(coordinator.state_dir())
                    && coordinator.try_begin_shutdown()
                {
                    break;
                }
            }
        }
    }

    drop(listener);
    while let Some(joined) = clients.join_next().await {
        let _ = crate::task::joined(joined);
    }
    while let Some(joined) = run_tasks.join_next().await {
        let _ = crate::task::joined(joined);
    }
    Ok(())
}

struct SpawnedRun {
    run: store::Run,
    caller_env: Arc<std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>>,
    cancellation: CancellationToken,
}

async fn handle_client(
    mut stream: Stream,
    expected_identity: crate::config::EndpointId,
    coordinator: Arc<Coordinator>,
    run_tx: tokio::sync::mpsc::UnboundedSender<SpawnedRun>,
    shutdown: CancellationToken,
) -> std::io::Result<()> {
    validate_peer(&stream)?;
    let hello: ClientFrame = tokio::time::timeout(HELLO_TIMEOUT, read_frame(&mut stream)).await??;
    let ClientFrame::Hello { version, identity } = hello else {
        return Err(std::io::ErrorKind::InvalidData.into());
    };
    if identity != expected_identity {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    if version != VERSION {
        write_frame(
            &mut stream,
            &ServerFrame::Incompatible {
                server_version: VERSION,
            },
        )
        .await?;
        return Ok(());
    }
    if coordinator.is_shutting_down() {
        write_frame(&mut stream, &ServerFrame::ShuttingDown).await?;
        return Ok(());
    }
    write_frame(
        &mut stream,
        &ServerFrame::Welcome {
            version: VERSION,
            owner: coordinator.owner(),
        },
    )
    .await?;

    let request: ClientFrame = read_frame(&mut stream).await?;
    let response = match request {
        ClientFrame::SubmitRun {
            repo,
            selection,
            options,
            env,
            request_key,
            request_args_hash,
            origin,
        } => {
            let Some(_guard) = coordinator.begin_submission() else {
                write_frame(&mut stream, &ServerFrame::ShuttingDown).await?;
                return Ok(());
            };
            let caller_env = Arc::new(platform::environment::from_text(&env));
            match handle_submit(
                &coordinator,
                &run_tx,
                &repo,
                &selection,
                &options,
                caller_env,
                request_key.as_ref(),
                request_args_hash.as_deref(),
                &origin,
            )
            .await
            {
                Ok((run, accepted)) => ServerFrame::Submitted {
                    run,
                    accepted,
                    owner: coordinator.owner(),
                },
                Err(message) => ServerFrame::Error(message),
            }
        }
        ClientFrame::CancelRun { repo, run_id } => {
            match handle_cancel(&coordinator, &repo, &run_id).await {
                Ok(ack) => ServerFrame::Cancelled(ack),
                Err(message) => ServerFrame::Error(message),
            }
        }
        ClientFrame::ShutdownIfIdle => {
            if coordinator.try_begin_shutdown() {
                shutdown.cancel();
                ServerFrame::Ack
            } else {
                ServerFrame::Busy
            }
        }
        ClientFrame::Hello { .. } => ServerFrame::Error("Unexpected duplicate Hello.".into()),
    };
    write_frame(&mut stream, &response).await
}

#[expect(
    clippy::too_many_arguments,
    reason = "forwarding all SubmitRun RPC fields into reservation"
)]
async fn handle_submit(
    coordinator: &Arc<Coordinator>,
    run_tx: &tokio::sync::mpsc::UnboundedSender<SpawnedRun>,
    repo: &Path,
    selection: &crate::project::selection::Selection,
    options: &crate::project::VerifyOptions,
    caller_env: Arc<std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>>,
    request_key: Option<&crate::types::RequestKey>,
    request_args_hash: Option<&str>,
    origin: &crate::runs::Origin,
) -> Result<(RunId, bool), String> {
    if let Some(key) = request_key
        && let Some(existing) = coordinator
            .receipts()
            .keyed_run(repo, key, request_args_hash)
            .await?
    {
        return Ok((existing, false));
    }
    let reserved = crate::project::verify::reserve_in(
        repo,
        coordinator.state_dir(),
        coordinator.receipts(),
        selection,
        options,
        request_key,
        request_args_hash,
        origin,
        Some(caller_env.as_ref()),
        Some(coordinator.owner()),
    )
    .await?;
    let (run, accepted) = match reserved {
        crate::project::verify::Reserved::Accepted(run) => (*run, true),
        crate::project::verify::Reserved::Existing(id) => return Ok((id, false)),
    };
    let id = run.id.clone();
    process::ensure_worker_stderr(coordinator.state_dir(), &id)
        .map_err(|error| error.to_string())?;
    let cancellation = CancellationToken::new();
    coordinator.register_run(id.clone(), cancellation.clone());
    if run_tx
        .send(SpawnedRun {
            run,
            caller_env,
            cancellation,
        })
        .is_err()
    {
        coordinator.finish_run(&id);
        return Err("Verify engine stopped before accepting Run.".into());
    }
    Ok((id, accepted))
}

async fn handle_cancel(
    coordinator: &Arc<Coordinator>,
    repo: &Path,
    id: &RunId,
) -> Result<CancelAcknowledgement, String> {
    let saved = store::run_control::observe(coordinator.state_dir(), id).await?;
    if !platform::paths_equal(&saved.repo, repo) {
        return Err("Run not found in this repository.".into());
    }
    coordinator.cancel_active(id);
    let (status, control) = coordinator.receipts().request_cancel(id).await?;
    let counts = observe::counts(saved.counts);
    Ok(CancelAcknowledgement {
        run: id.clone(),
        state: observe::state_for(status, control.as_ref(), &counts),
        cancellation_requested: control.as_ref().is_some_and(Control::is_cancelling),
    })
}

async fn execute_managed_run(
    coordinator: Arc<Coordinator>,
    spawned: SpawnedRun,
    before_run: Option<BeforeRunHook>,
) {
    let id = spawned.run.id.clone();
    let result = async {
        if let Some(hook) = before_run {
            hook(coordinator.state_dir(), &id).await?;
        }
        if spawned.cancellation.is_cancelled() {
            return Err(crate::project::verify::Error::Preparation(
                "Run was cancelled.".into(),
            ));
        }
        crate::project::verify::execute_in(
            spawned.run,
            coordinator.receipts(),
            spawned.cancellation.clone(),
            Some(spawned.caller_env),
            Some(coordinator.clone()),
        )
        .await
    }
    .await;
    if let Err(error) = result {
        let code = if spawned.cancellation.is_cancelled() {
            FailureCode::Cancelled
        } else {
            error.code()
        };
        let message = error.to_string();
        process::append_worker_diagnostic(coordinator.state_dir(), &id, &message);
        let _ = worker::fail(coordinator.receipts(), &id, code, message).await;
    }
    coordinator.finish_run(&id);
}
