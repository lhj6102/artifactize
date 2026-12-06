//! Single-owner in-memory eval deduplication, capacity/mutex arbitration, and active-Run
//! tracking inside the Verify engine process.
//!
//! Because one Verify engine owns scheduling and state writes for a state directory:
//! - Concurrent Runs with identical `(ReuseKey, ProfileIdentity)` deduplicate in memory
//!   without contending on SQLite claim rows or polling on 1-second timers.
//! - Machine-wide backend limits (`limits.json`) and `mutex` tag conflicts are arbitrated
//!   in memory and wake waiting Runs immediately when a slot or tag is freed.
//! - Every claimed execution receives an RAII [`ExecutionLease`] so cancellation, errors,
//!   or task drops always release capacity and wake joined waiters.

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;

use crate::{
    config::{Backend, MutexTag, StoredProfile},
    process::ChildIdentity,
    store::{Capacity, Claim, Execution, Receipts, Request},
    types::{EvalId, ExecutionId, ReuseKey, RunId},
};

/// Unique in-flight deduplication identity: reuse key + canonical serialized profile JSON.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SharingKey {
    reuse_key: ReuseKey,
    profile_json: String,
}

impl SharingKey {
    fn new(key: &ReuseKey, profile: &StoredProfile) -> Result<Self, String> {
        Ok(Self {
            reuse_key: key.clone(),
            profile_json: serde_json::to_string(profile).map_err(|error| error.to_string())?,
        })
    }
}

/// Two-phase state of an in-flight execution in memory so concurrent Runs never observe an
/// uncommitted `execution_id` before SQLite `claim_execution` persists it (preventing
/// `FOREIGN KEY constraint failed` races on `requests.execution_id`).
enum InFlightState {
    /// Producer is persisting the execution row in SQLite. Waiters receive `Some(Some(id))`
    /// once committed, or `Some(None)` if rolled back (reuse/wait-human/error).
    Reserving {
        execution_id: ExecutionId,
        notify: watch::Sender<Option<Option<ExecutionId>>>,
    },
    /// Execution row is committed in SQLite and actively running.
    Committed(ExecutionId),
}

impl InFlightState {
    fn execution_id(&self) -> &ExecutionId {
        match self {
            Self::Reserving { execution_id, .. } | Self::Committed(execution_id) => execution_id,
        }
    }
}

struct HeldMutex {
    execution_id: ExecutionId,
    eval_id: EvalId,
    run_id: RunId,
    tags: Vec<MutexTag>,
}

/// Serialized engine lifecycle state held inside `Mutex<Registry>` so idle shutdown and
/// incoming submissions cannot race.
enum Lifecycle {
    Running { pending_submissions: usize },
    ShuttingDown,
}

impl Default for Lifecycle {
    fn default() -> Self {
        Self::Running {
            pending_submissions: 0,
        }
    }
}

#[derive(Default)]
struct Registry {
    lifecycle: Lifecycle,
    in_flight: BTreeMap<SharingKey, InFlightState>,
    held_backends: BTreeMap<Backend, u32>,
    held_mutexes: Vec<HeldMutex>,
    active_runs: BTreeMap<RunId, CancellationToken>,
}

/// Outcome of claiming an execution through the single-owner [`Coordinator`].
pub(crate) enum EngineClaim {
    Owned(ExecutionLease),
    BudgetExhausted,
    Full,
    Mutex { eval_id: EvalId, run_id: RunId },
    Reuse(Box<Execution>),
    Wait(ExecutionId),
    WaitHuman(ExecutionId),
}

/// RAII guard for one owned execution's in-memory deduplication slot, backend capacity slot,
/// and mutex tags. Always releases on finish or drop so waiters never deadlock.
pub(crate) struct ExecutionLease {
    coordinator: Arc<Coordinator>,
    sharing_key: Option<SharingKey>,
    execution_id: ExecutionId,
    backend: Option<Backend>,
    has_mutex: bool,
    released: bool,
}

impl ExecutionLease {
    /// Promote this reservation from `Reserving` to `Committed` after SQLite `claim_execution`
    /// persists the execution row, releasing any concurrent claimers waiting on the key.
    fn commit(&self) {
        if let Some(sharing) = &self.sharing_key {
            self.coordinator
                .commit_in_flight(sharing, &self.execution_id);
        }
    }

    /// Release this lease explicitly after persisting settlement to SQLite, waking waiters.
    pub(crate) fn complete(mut self) {
        self.release_inner();
    }

    fn release_inner(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        self.coordinator.release(
            self.sharing_key.as_ref(),
            &self.execution_id,
            self.backend.as_ref(),
            self.has_mutex,
        );
    }
}

impl Drop for ExecutionLease {
    fn drop(&mut self) {
        self.release_inner();
    }
}

/// Single-owner coordinator living inside the Verify engine process.
pub(crate) struct Coordinator {
    state_dir: PathBuf,
    owner: ChildIdentity,
    receipts: Receipts,
    registry: Mutex<Registry>,
    /// Monotonic generation bumped whenever a backend slot, mutex tag, or in-flight execution
    /// frees up. Using a `watch` channel guarantees schedulers never miss a wakeup between their
    /// claim pass and entering `select!`.
    wake: watch::Sender<u64>,
    /// Wakes the idle shutdown watcher whenever active Runs or pending submissions change.
    activity: Notify,
}

impl Coordinator {
    pub(crate) fn new(state_dir: PathBuf, owner: ChildIdentity, receipts: Receipts) -> Arc<Self> {
        let (wake, _) = watch::channel(0u64);
        Arc::new(Self {
            state_dir,
            owner,
            receipts,
            registry: Mutex::default(),
            wake,
            activity: Notify::new(),
        })
    }

    pub(crate) fn state_dir(&self) -> &std::path::Path {
        &self.state_dir
    }

    pub(crate) fn owner(&self) -> ChildIdentity {
        self.owner
    }

    pub(crate) fn receipts(&self) -> &Receipts {
        &self.receipts
    }

    pub(crate) fn is_shutting_down(&self) -> bool {
        matches!(
            self.registry.lock().unwrap().lifecycle,
            Lifecycle::ShuttingDown
        )
    }

    /// Atomically begin shutdown only if no Runs or pending submissions are active.
    pub(crate) fn try_begin_shutdown(&self) -> bool {
        let mut registry = self.registry.lock().unwrap();
        match registry.lifecycle {
            Lifecycle::Running {
                pending_submissions: 0,
            } if registry.active_runs.is_empty() => {
                registry.lifecycle = Lifecycle::ShuttingDown;
                true
            }
            Lifecycle::ShuttingDown => true,
            _ => false,
        }
    }

    /// Force transition to shutting down (e.g. fatal listener error or removed state dir),
    /// rejecting any new submissions while active Runs drain.
    pub(crate) fn begin_draining(&self) {
        let mut registry = self.registry.lock().unwrap();
        registry.lifecycle = Lifecycle::ShuttingDown;
    }

    pub(crate) fn is_idle(&self) -> bool {
        let registry = self.registry.lock().unwrap();
        registry.active_runs.is_empty()
            && matches!(
                registry.lifecycle,
                Lifecycle::Running {
                    pending_submissions: 0
                } | Lifecycle::ShuttingDown
            )
    }

    pub(crate) fn activity_notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.activity.notified()
    }

    pub(crate) fn wake_generation(&self) -> u64 {
        *self.wake.borrow()
    }

    pub(crate) async fn wait_wake(&self, since: u64) {
        let mut rx = self.wake.subscribe();
        let _ = rx.wait_for(|generation| *generation != since).await;
    }

    pub(crate) fn begin_submission(self: &Arc<Self>) -> Option<SubmissionGuard> {
        let mut registry = self.registry.lock().unwrap();
        match &mut registry.lifecycle {
            Lifecycle::Running {
                pending_submissions,
            } => {
                *pending_submissions += 1;
                drop(registry);
                self.activity.notify_waiters();
                Some(SubmissionGuard {
                    coordinator: self.clone(),
                })
            }
            Lifecycle::ShuttingDown => None,
        }
    }

    pub(crate) fn register_run(&self, id: RunId, cancellation: CancellationToken) {
        self.registry
            .lock()
            .unwrap()
            .active_runs
            .insert(id, cancellation);
        self.activity.notify_waiters();
    }

    pub(crate) fn finish_run(&self, id: &RunId) {
        self.registry.lock().unwrap().active_runs.remove(id);
        self.activity.notify_waiters();
    }

    /// Immediately cancel an active Run in memory if owned by this engine.
    pub(crate) fn cancel_active(&self, id: &RunId) -> bool {
        if let Some(token) = self.registry.lock().unwrap().active_runs.get(id) {
            token.cancel();
            true
        } else {
            false
        }
    }

    /// Cancel every currently active Run (used when the engine must shut down abruptly).
    pub(crate) fn cancel_all_active(&self) {
        let tokens: Vec<_> = self
            .registry
            .lock()
            .unwrap()
            .active_runs
            .values()
            .cloned()
            .collect();
        for token in tokens {
            token.cancel();
        }
    }

    fn commit_in_flight(&self, sharing_key: &SharingKey, execution_id: &ExecutionId) {
        let notify = {
            let mut registry = self.registry.lock().unwrap();
            match registry.in_flight.get(sharing_key) {
                Some(InFlightState::Reserving {
                    execution_id: current,
                    ..
                }) if current == execution_id => {
                    let Some(InFlightState::Reserving { notify, .. }) = registry.in_flight.insert(
                        sharing_key.clone(),
                        InFlightState::Committed(execution_id.clone()),
                    ) else {
                        unreachable!()
                    };
                    Some(notify)
                }
                _ => None,
            }
        };
        if let Some(notify) = notify {
            let _ = notify.send(Some(Some(execution_id.clone())));
        }
    }

    /// Claim an execution through the engine's single-owner registry, then persist to SQLite
    /// through the engine's single `Receipts` connection.
    pub(crate) async fn claim(
        self: &Arc<Self>,
        remote: Option<&crate::remote::Session>,
        run_force: bool,
        execution: &Execution,
        request: &Request,
        allow_start: bool,
        capacity: Option<Capacity>,
    ) -> Result<EngineClaim, String> {
        let keyed = execution.key.is_some() && !request.force;
        let sharing_key = if keyed {
            execution
                .key
                .as_ref()
                .map(|key| SharingKey::new(key, &execution.profile))
                .transpose()?
        } else {
            None
        };

        // 1. Check remote mirror if enabled and keyed.
        if let (Some(remote), Some(key), true, false) = (remote, &execution.key, keyed, run_force) {
            remote.refresh(&self.receipts, vec![key.clone()]).await?;
        }

        // 2. If this request already joined a specific execution, resolve that exact execution
        //    first (even if a forced execution completed earlier or the cache entry was evicted).
        let mut joined_for_db = request.execution_id.as_ref();
        if let Some(joined_id) = request.execution_id.as_ref() {
            let still_in_flight = {
                let registry = self.registry.lock().unwrap();
                registry
                    .in_flight
                    .values()
                    .any(|entry| matches!(entry, InFlightState::Committed(id) if id == joined_id))
            };
            if still_in_flight {
                return Ok(EngineClaim::Wait(joined_id.clone()));
            }
            // Probe SQLite read-only/retire-only (`allow_start = false`) for the joined execution.
            match self
                .receipts
                .claim_execution(execution, keyed, Some(joined_id), false, None)
                .await?
            {
                Claim::Reuse(exec) => return Ok(EngineClaim::Reuse(exec)),
                Claim::Wait(id) => return Ok(EngineClaim::Wait(id)),
                Claim::WaitHuman(id) => return Ok(EngineClaim::WaitHuman(id)),
                Claim::BudgetExhausted => {
                    if !allow_start {
                        return Ok(EngineClaim::BudgetExhausted);
                    }
                    // The joined execution ended without a reusable result (e.g. cancelled or
                    // dead owner); fall through to start or join a replacement cleanly.
                    joined_for_db = None;
                }
                Claim::Full => return Ok(EngineClaim::Full),
                Claim::Mutex { eval_id, run_id } => {
                    return Ok(EngineClaim::Mutex { eval_id, run_id });
                }
                Claim::Owned => unreachable!("allow_start=false never returns Claim::Owned"),
            }
        } else if let Some(key) = execution.key.as_ref().filter(|_| keyed)
            && let Some(cached) = self.receipts.lookup_cached(key).await?
        {
            return Ok(EngineClaim::Reuse(Box::new(cached)));
        }

        // 3. In-memory single-owner deduplication, mutex, and backend slot arbitration.
        let mut capacity = capacity;
        let backend_limit = capacity.as_ref().map(|cap| cap.limit);
        let backend = backend_limit.and_then(|_| execution.options.backend.clone());
        let has_mutex = !execution.options.mutex.is_empty();
        let reserved = loop {
            let pending_wait =
                {
                    let mut registry = self.registry.lock().unwrap();
                    // Deduplicate identical in-flight evals across concurrent Runs in memory.
                    // Never expose an uncommitted `execution_id`: if another task is still
                    // persisting its claim in SQLite, wait for that reservation to commit or roll back.
                    if let Some(sharing) = &sharing_key
                        && let Some(entry) = registry.in_flight.get(sharing)
                    {
                        match entry {
                            InFlightState::Committed(id) => {
                                return Ok(EngineClaim::Wait(id.clone()));
                            }
                            InFlightState::Reserving { notify, .. } => Some(notify.subscribe()),
                        }
                    } else {
                        if !allow_start {
                            break None;
                        }
                        // Check backend stop before reserving a slot.
                        if let Some(cap) = capacity.take()
                            && (cap.stopped)()
                        {
                            return Ok(EngineClaim::BudgetExhausted);
                        }
                        // Check in-memory mutex tag conflicts.
                        if has_mutex {
                            for held in &registry.held_mutexes {
                                if execution.options.mutex.iter().any(|tag| {
                                    held.tags.iter().any(|existing| tag.conflicts(existing))
                                }) {
                                    return Ok(EngineClaim::Mutex {
                                        eval_id: held.eval_id.clone(),
                                        run_id: held.run_id.clone(),
                                    });
                                }
                            }
                        }
                        // Check in-memory backend slot limit.
                        if let (Some(backend_name), Some(limit)) = (&backend, backend_limit) {
                            let held = registry
                                .held_backends
                                .get(backend_name)
                                .copied()
                                .unwrap_or(0);
                            if held >= limit {
                                return Ok(EngineClaim::Full);
                            }
                            *registry
                                .held_backends
                                .entry(backend_name.clone())
                                .or_insert(0) += 1;
                        }
                        if has_mutex {
                            registry.held_mutexes.push(HeldMutex {
                                execution_id: execution.id.clone(),
                                eval_id: execution.provenance.eval_id.clone(),
                                run_id: execution.provenance.run_id.clone(),
                                tags: execution.options.mutex.clone(),
                            });
                        }
                        if let Some(sharing) = &sharing_key {
                            let (notify, _) = watch::channel(None);
                            registry.in_flight.insert(
                                sharing.clone(),
                                InFlightState::Reserving {
                                    execution_id: execution.id.clone(),
                                    notify,
                                },
                            );
                        }
                        break Some(ExecutionLease {
                            coordinator: self.clone(),
                            sharing_key: sharing_key.clone(),
                            execution_id: execution.id.clone(),
                            backend: backend.clone(),
                            has_mutex,
                            released: false,
                        });
                    }
                };
            if let Some(mut rx) = pending_wait {
                if let Ok(resolved) = rx.wait_for(|state| state.is_some()).await
                    && let Some(Some(committed_id)) = resolved.as_ref()
                {
                    return Ok(EngineClaim::Wait(committed_id.clone()));
                }
                // Reservation rolled back (e.g. producer hit Reuse / WaitHuman / error);
                // retry the claim loop cleanly so we observe the real DB state.
                if request.execution_id.is_none()
                    && let Some(key) = execution.key.as_ref().filter(|_| keyed)
                    && let Some(cached) = self.receipts.lookup_cached(key).await?
                {
                    return Ok(EngineClaim::Reuse(Box::new(cached)));
                }
            }
        };

        // 4. Persist or check existing DB records (e.g. pre-existing WAITING_HUMAN or
        //    previously completed execution) through the engine's single writer connection.
        //    Note: capacity/mutex were already checked and reserved in memory above, so SQLite
        //    only handles key uniqueness / WAITING_HUMAN / RUNNING persistence.
        let db_claim = self
            .receipts
            .claim_execution(
                execution,
                keyed,
                joined_for_db,
                allow_start,
                backend_limit.map(|limit| Capacity {
                    limit,
                    stopped: Box::new(|| false),
                }),
            )
            .await;

        match db_claim {
            Ok(Claim::Owned) => {
                let lease = reserved.expect("allow_start was true when DB returned Owned");
                lease.commit();
                Ok(EngineClaim::Owned(lease))
            }
            Ok(other) => {
                // Drop `reserved` immediately so in-memory slots/in_flight roll back cleanly.
                drop(reserved);
                Ok(match other {
                    Claim::Owned => unreachable!(),
                    Claim::BudgetExhausted => EngineClaim::BudgetExhausted,
                    Claim::Full => EngineClaim::Full,
                    Claim::Mutex { eval_id, run_id } => EngineClaim::Mutex { eval_id, run_id },
                    Claim::Reuse(exec) => EngineClaim::Reuse(exec),
                    Claim::Wait(execution_id) => EngineClaim::Wait(execution_id),
                    Claim::WaitHuman(id) => EngineClaim::WaitHuman(id),
                })
            }
            Err(error) => {
                drop(reserved);
                Err(error)
            }
        }
    }

    fn release(
        &self,
        sharing_key: Option<&SharingKey>,
        execution_id: &ExecutionId,
        backend: Option<&Backend>,
        has_mutex: bool,
    ) {
        let aborted_notify = {
            let mut registry = self.registry.lock().unwrap();
            if let Some(backend) = backend
                && let Some(count) = registry.held_backends.get_mut(backend)
            {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    registry.held_backends.remove(backend);
                }
            }
            if has_mutex {
                registry
                    .held_mutexes
                    .retain(|held| &held.execution_id != execution_id);
            }
            sharing_key.and_then(|key| {
                if registry
                    .in_flight
                    .get(key)
                    .is_some_and(|entry| entry.execution_id() == execution_id)
                {
                    match registry.in_flight.remove(key) {
                        Some(InFlightState::Reserving { notify, .. }) => Some(notify),
                        _ => None,
                    }
                } else {
                    None
                }
            })
        };
        if let Some(notify) = aborted_notify {
            let _ = notify.send(Some(None));
        }
        self.wake.send_modify(|generation| {
            *generation = generation.wrapping_add(1);
        });
    }
}

/// Keeps `pending_submissions` incremented while a `SubmitRun` RPC is being admitted so
/// idle shutdown cannot race with an in-progress submission.
pub(crate) struct SubmissionGuard {
    coordinator: Arc<Coordinator>,
}

impl Drop for SubmissionGuard {
    fn drop(&mut self) {
        {
            let mut registry = self.coordinator.registry.lock().unwrap();
            if let Lifecycle::Running {
                pending_submissions,
            } = &mut registry.lifecycle
            {
                *pending_submissions = pending_submissions.saturating_sub(1);
            }
        }
        self.coordinator.activity.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::{Backend, Field, MutexTag, Provider, StoredProfile},
        store::{ExecutionOptions, ExecutionState, Provenance, RequestState},
        types::{ArtifactName, DefinitionHash, RequestId, ReuseKey, Timestamp},
    };
    use std::collections::BTreeMap;

    fn sample_execution(
        id: &str,
        run_id: &str,
        repo: &std::path::Path,
        key: Option<ReuseKey>,
        backend: Option<Backend>,
        mutex: Vec<MutexTag>,
        owner: ChildIdentity,
    ) -> Execution {
        let eval_def_hash: DefinitionHash =
            "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"
                .parse()
                .unwrap();
        let profile = StoredProfile::Runtime {
            command: "true".into(),
            args: Vec::new(),
            timeout_ms: Field::Missing,
        };
        Execution {
            state: ExecutionState::Running,
            id: id.parse().unwrap(),
            key,
            fingerprint: None,
            fingerprints: BTreeMap::new(),
            artifact_kinds: BTreeMap::new(),
            eval_def_hash: eval_def_hash.clone(),
            owner: Some(owner),
            profile,
            options: ExecutionOptions {
                backend,
                mutex,
                ..Default::default()
            },
            usage: None,
            provenance: Provenance {
                repo_path: repo.to_path_buf(),
                run_id: run_id.parse().unwrap(),
                request_id: format!("{run_id}-1").parse::<RequestId>().unwrap(),
                eval_id: "app/check".parse().unwrap(),
                eval_def_hash,
                completed_at: None,
                execution_paths: Default::default(),
            },
            started_at: Timestamp::now(),
            producer: None,
            reviewer: None,
            origin: None,
            manifest: None,
        }
    }

    fn sample_request(run_id: &str, key: Option<ReuseKey>) -> Request {
        let eval_def_hash: DefinitionHash =
            "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"
                .parse()
                .unwrap();
        let profile = StoredProfile::Runtime {
            command: "true".into(),
            args: Vec::new(),
            timeout_ms: Field::Missing,
        };
        Request {
            state: RequestState::Queued {
                at: None,
                reason: None,
            },
            id: format!("{run_id}-1").parse().unwrap(),
            run_id: run_id.parse().unwrap(),
            eval_id: "app/check".parse().unwrap(),
            target: "app".parse::<ArtifactName>().unwrap(),
            title: "Check".into(),
            profile: profile.clone(),
            requested_profile: profile,
            eval_def_hash,
            options: ExecutionOptions::default(),
            execution_id: None,
            provenance: None,
            usage: None,
            reused_usage: None,
            joined: false,
            producer: None,
            reviewer: None,
            origin: None,
            session_id: None,
            session: None,
            review_notes: None,
            human_definition: None,
            payload: serde_json::from_value(serde_json::json!({})).unwrap(),
            references: BTreeMap::new(),
            deps: Vec::new(),
            force: false,
            fingerprint: None,
            key,
            fingerprints: BTreeMap::new(),
            created_at: Timestamp::now(),
            started_at: None,
            cwd: PathBuf::from("."),
            run_dir: None,
            argv: None,
            child: None,
            blocked_reason: None,
            blocked_by: Vec::new(),
        }
    }

    fn sample_run(id: &str, repo: &std::path::Path, state: &std::path::Path) -> crate::store::Run {
        crate::store::Run {
            modes: Default::default(),
            control: None,
            request_key: None,
            request_args_hash: None,
            origin: None,
            comment: None,
            id: id.parse().unwrap(),
            repo_path: repo.to_path_buf(),
            repository: Default::default(),
            state_dir: state.to_path_buf(),
            state: crate::store::RunState::Running,
            created_at: Timestamp::now(),
            selection: crate::project::selection::Selection::All,
            definitions: Default::default(),
            jobs: None,
            fingerprint_jobs: None,
            max_executions: None,
            executions_started: 0,
            wait_timeout_ms: None,
            wait_timed_out: false,
            reuse_only: Default::default(),
            recursive: false,
            force: false,
            validation: Default::default(),
            stopped_backends: Vec::new(),
            evidence: BTreeMap::new(),
        }
    }

    #[tokio::test]
    async fn coordinator_deduplicates_and_arbitrates_capacity_and_mutex_in_memory() {
        let root = crate::test_os::tempdir();
        let state = root.path().join("state");
        let repo = root.path().join("repo");
        let receipts = Receipts::open_state(&state).await.unwrap();
        let owner = crate::process::child_identity(std::process::id()).unwrap();
        let coordinator = Coordinator::new(state.clone(), owner, receipts);

        let key: ReuseKey = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            .parse()
            .unwrap();
        let exec1 = sample_execution(
            "exec-1",
            "run-1",
            &repo,
            Some(key.clone()),
            None,
            vec![],
            owner,
        );
        let req1 = sample_request("run-1", Some(key.clone()));
        let exec2 = sample_execution(
            "exec-2",
            "run-2",
            &repo,
            Some(key.clone()),
            None,
            vec![],
            owner,
        );
        let req2 = sample_request("run-2", Some(key));
        for (run_id, req) in [("run-1", &req1), ("run-2", &req2)] {
            coordinator
                .receipts()
                .create_run(
                    &sample_run(run_id, &repo, &state),
                    std::slice::from_ref(req),
                )
                .await
                .unwrap();
        }

        let gen0 = coordinator.wake_generation();
        let lease1 = match coordinator
            .claim(None, false, &exec1, &req1, true, None)
            .await
            .unwrap()
        {
            EngineClaim::Owned(lease) => lease,
            _ => panic!("first claim must be owned"),
        };
        match coordinator
            .claim(None, false, &exec2, &req2, true, None)
            .await
            .unwrap()
        {
            EngineClaim::Wait(id) => assert_eq!(id, exec1.id),
            _ => panic!("duplicate in-flight claim must wait on exec-1"),
        }
        let complete_in_store = |mut execution: Execution, mut request: Request| async move {
            let at = Timestamp::now();
            let result = crate::store::ExecutionResult::Runtime(
                crate::store::RuntimeResult::exited(0, String::new, std::time::Duration::ZERO),
            );
            execution.state = ExecutionState::Completed {
                result: result.clone(),
                at,
            };
            execution.provenance.completed_at = Some(at);
            request.execution_id = Some(execution.id.clone());
            request.provenance = Some(execution.provenance.clone());
            request.state = RequestState::Completed { result, at };
            (execution, request)
        };
        let (done_exec, done_req) = complete_in_store(exec1.clone(), req1.clone()).await;
        coordinator
            .receipts()
            .complete_execution(&done_exec, &done_req)
            .await
            .unwrap();
        drop(lease1);
        assert_ne!(coordinator.wake_generation(), gen0);

        // Backend slot limit = 1
        let backend: Backend = Provider::Codex.into();
        let b1 = sample_execution(
            "exec-b1",
            "run-b1",
            &repo,
            None,
            Some(backend.clone()),
            vec![],
            owner,
        );
        let rb1 = sample_request("run-b1", None);
        let b2 = sample_execution(
            "exec-b2",
            "run-b2",
            &repo,
            None,
            Some(backend),
            vec![],
            owner,
        );
        let rb2 = sample_request("run-b2", None);
        for (run_id, req) in [("run-b1", &rb1), ("run-b2", &rb2)] {
            coordinator
                .receipts()
                .create_run(
                    &sample_run(run_id, &repo, &state),
                    std::slice::from_ref(req),
                )
                .await
                .unwrap();
        }
        let cap = || {
            Some(Capacity {
                limit: 1,
                stopped: Box::new(|| false),
            })
        };
        let b_lease = match coordinator
            .claim(None, false, &b1, &rb1, true, cap())
            .await
            .unwrap()
        {
            EngineClaim::Owned(lease) => lease,
            _ => panic!("first backend claim must be owned"),
        };
        assert!(matches!(
            coordinator
                .claim(None, false, &b2, &rb2, true, cap())
                .await
                .unwrap(),
            EngineClaim::Full
        ));
        let (done_b1, done_rb1) = complete_in_store(b1, rb1).await;
        coordinator
            .receipts()
            .complete_execution(&done_b1, &done_rb1)
            .await
            .unwrap();
        drop(b_lease);
        let b_lease2 = match coordinator
            .claim(None, false, &b2, &rb2, true, cap())
            .await
            .unwrap()
        {
            EngineClaim::Owned(lease) => lease,
            _ => panic!("backend slot must be reusable immediately after drop"),
        };
        let (done_b2, done_rb2) = complete_in_store(b2, rb2).await;
        coordinator
            .receipts()
            .complete_execution(&done_b2, &done_rb2)
            .await
            .unwrap();
        drop(b_lease2);

        // Mutex tag arbitration
        let tag: MutexTag = "use-computer:display".parse().unwrap();
        let m1 = sample_execution(
            "exec-m1",
            "run-m1",
            &repo,
            None,
            None,
            vec![tag.clone()],
            owner,
        );
        let rm1 = sample_request("run-m1", None);
        let m2 = sample_execution("exec-m2", "run-m2", &repo, None, None, vec![tag], owner);
        let rm2 = sample_request("run-m2", None);
        for (run_id, req) in [("run-m1", &rm1), ("run-m2", &rm2)] {
            coordinator
                .receipts()
                .create_run(
                    &sample_run(run_id, &repo, &state),
                    std::slice::from_ref(req),
                )
                .await
                .unwrap();
        }
        let m_lease = match coordinator
            .claim(None, false, &m1, &rm1, true, None)
            .await
            .unwrap()
        {
            EngineClaim::Owned(lease) => lease,
            _ => panic!("first mutex claim must be owned"),
        };
        assert!(matches!(
            coordinator
                .claim(None, false, &m2, &rm2, true, None)
                .await
                .unwrap(),
            EngineClaim::Mutex { .. }
        ));
        let (done_m1, done_rm1) = complete_in_store(m1, rm1).await;
        coordinator
            .receipts()
            .complete_execution(&done_m1, &done_rm1)
            .await
            .unwrap();
        drop(m_lease);
        let m_lease2 = match coordinator
            .claim(None, false, &m2, &rm2, true, None)
            .await
            .unwrap()
        {
            EngineClaim::Owned(lease) => lease,
            _ => panic!("mutex must be reusable immediately after drop"),
        };
        let (done_m2, done_rm2) = complete_in_store(m2, rm2).await;
        coordinator
            .receipts()
            .complete_execution(&done_m2, &done_rm2)
            .await
            .unwrap();
        drop(m_lease2);

        // Idle shutdown and submission guard coordination
        let guard = coordinator.begin_submission().unwrap();
        assert!(!coordinator.is_idle());
        assert!(!coordinator.try_begin_shutdown());
        let run_id: RunId = "run-active".parse().unwrap();
        let cancel = CancellationToken::new();
        coordinator.register_run(run_id.clone(), cancel.clone());
        drop(guard);
        assert!(!coordinator.is_idle());
        assert!(!coordinator.try_begin_shutdown());
        assert!(coordinator.cancel_active(&run_id));
        assert!(cancel.is_cancelled());
        coordinator.finish_run(&run_id);
        assert!(coordinator.is_idle());
        assert!(coordinator.try_begin_shutdown());
        assert!(coordinator.is_shutting_down());
        assert!(coordinator.begin_submission().is_none());

        let receipts = coordinator.receipts().clone();
        drop(coordinator);
        receipts.close().await.unwrap();
    }

    #[tokio::test]
    async fn two_phase_reservation_hides_uncommitted_ids_and_recovers_on_rollback() {
        let dir = crate::test_os::tempdir();
        let state = dir.path().join("state");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let receipts = Receipts::open(&state, &repo).await.unwrap();
        let owner = crate::process::child_identity(std::process::id()).unwrap();
        let coordinator = Coordinator::new(state.clone(), owner, receipts);
        let key: ReuseKey = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
            .parse()
            .unwrap();
        let profile = StoredProfile::Runtime {
            command: "true".into(),
            args: Vec::new(),
            timeout_ms: Field::Missing,
        };
        let sharing = SharingKey {
            reuse_key: key.clone(),
            profile_json: serde_json::to_string(&profile).unwrap(),
        };

        // Case 1: While producer is in `Reserving`, a concurrent waiter blocks until commit
        // and only then receives `EngineClaim::Wait(committed_id)`.
        let r1 = sample_request("run-tp1", Some(key.clone()));
        let r2 = sample_request("run-tp2", Some(key.clone()));
        for (run_id, req) in [("run-tp1", &r1), ("run-tp2", &r2)] {
            coordinator
                .receipts()
                .create_run(
                    &sample_run(run_id, &repo, &state),
                    std::slice::from_ref(req),
                )
                .await
                .unwrap();
        }
        let e1 = sample_execution(
            "exec-tp1",
            "run-tp1",
            &repo,
            Some(key.clone()),
            None,
            Vec::new(),
            owner,
        );
        let e2 = sample_execution(
            "exec-tp2",
            "run-tp2",
            &repo,
            Some(key.clone()),
            None,
            Vec::new(),
            owner,
        );
        let (notify, _) = watch::channel(None);
        {
            let mut reg = coordinator.registry.lock().unwrap();
            reg.in_flight.insert(
                sharing.clone(),
                InFlightState::Reserving {
                    execution_id: e1.id.clone(),
                    notify,
                },
            );
        }
        let waiter_coord = coordinator.clone();
        let waiter_e2 = e2.clone();
        let waiter_r2 = r2.clone();
        let waiter = tokio::spawn(async move {
            waiter_coord
                .claim(None, true, &waiter_e2, &waiter_r2, true, None)
                .await
                .unwrap()
        });
        // Yield so waiter subscribes while still in `Reserving`.
        tokio::task::yield_now().await;
        assert!(
            !waiter.is_finished(),
            "waiter must not observe an uncommitted execution_id"
        );
        let lease = ExecutionLease {
            coordinator: coordinator.clone(),
            sharing_key: Some(sharing.clone()),
            execution_id: e1.id.clone(),
            backend: None,
            has_mutex: false,
            released: false,
        };
        lease.commit();
        match waiter.await.unwrap() {
            EngineClaim::Wait(id) => assert_eq!(id, e1.id),
            _ => panic!("expected Wait after commit"),
        }
        drop(lease);

        // Case 2: If a reserving producer rolls back without committing, the waiter wakes
        // up, retries, and cleanly acquires `EngineClaim::Owned`.
        let (notify2, _) = watch::channel(None);
        {
            let mut reg = coordinator.registry.lock().unwrap();
            reg.in_flight.insert(
                sharing.clone(),
                InFlightState::Reserving {
                    execution_id: e1.id.clone(),
                    notify: notify2,
                },
            );
        }
        let rollback_lease = ExecutionLease {
            coordinator: coordinator.clone(),
            sharing_key: Some(sharing),
            execution_id: e1.id.clone(),
            backend: None,
            has_mutex: false,
            released: false,
        };
        let waiter_coord = coordinator.clone();
        let waiter_e2 = e2.clone();
        let waiter_r2 = r2.clone();
        let waiter = tokio::spawn(async move {
            waiter_coord
                .claim(None, true, &waiter_e2, &waiter_r2, true, None)
                .await
                .unwrap()
        });
        tokio::task::yield_now().await;
        assert!(!waiter.is_finished());
        // Drop without committing -> notifies `Some(None)` so waiter retries and owns it.
        drop(rollback_lease);
        let owned_lease = match waiter.await.unwrap() {
            EngineClaim::Owned(lease) => lease,
            _ => panic!("expected Owned after producer rollback"),
        };
        let mut done_e2 = e2;
        let mut done_r2 = r2;
        let result = crate::store::ExecutionResult::Runtime(crate::store::RuntimeResult::exited(
            0,
            String::new,
            std::time::Duration::ZERO,
        ));
        let at = crate::broker::now();
        done_e2.state = ExecutionState::Completed {
            result: result.clone(),
            at,
        };
        done_r2.execution_id = Some(done_e2.id.clone());
        done_r2.state = RequestState::completed(result, at);
        coordinator
            .receipts()
            .complete_execution(&done_e2, &done_r2)
            .await
            .unwrap();
        owned_lease.complete();

        let receipts = coordinator.receipts().clone();
        drop(coordinator);
        receipts.close().await.unwrap();
    }
}
