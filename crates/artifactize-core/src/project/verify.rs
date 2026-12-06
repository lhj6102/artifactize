use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
};

use tokio_util::sync::CancellationToken;

use crate::{
    broker::{self, now},
    cache,
    config::{self, ProfileKind, read_workspace_declarations_with},
    graph::{EvalStatus, Evidence, Graph},
    project::selection::Selection,
    remote::Session,
    store::{self, ExecutionOptions, Receipts, Request, Run, RunView},
    workspace,
};

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct VerifyOptions {
    pub modes: crate::runs::RunModes,
    /// Optional per-Run concurrency cap; absent admits every READY eval.
    pub jobs: Option<usize>,
    /// Fingerprints computed at once, in preparation and end-of-review rechecks; `None` uses
    /// the available CPUs.
    pub fingerprint_jobs: Option<usize>,
    pub max_executions: Option<u64>,
    /// Kinds whose evals only reuse a result, from the cache or the review store; one with
    /// nothing to reuse is not executed, and the Run ends INCOMPLETE.
    pub reuse_only: BTreeSet<ProfileKind>,
    pub recursive: bool,
    /// Force only explicitly selected Evals, never recursive dependencies.
    pub force: bool,
    /// What the requester is working on, shown with the Run; it changes nothing it does.
    pub comment: Option<crate::types::RunComment>,
    /// Override only declared profile matches for this Run. `None` selects the default branch.
    pub profile_variables: BTreeMap<String, Option<String>>,
}

/// Submit to artifactize and observe settlement. Cancelling this future/token only stops watching.
pub async fn verify(
    repo: &Path,
    state_dir: Option<&Path>,
    selection: &Selection,
    options: &VerifyOptions,
    cancellation: CancellationToken,
) -> Result<RunView, String> {
    super::fingerprint_parallelism(options)?;
    let context = crate::runs::Context::discover(repo, state_dir)?;
    let observation = crate::runs::start(&context, selection, options, None).await?;
    crate::runs::wait(&context, &observation.run, None, cancellation).await?;
    crate::runs::view(&context, &observation.run).await
}
/// Outcome of reserving a Run inside the store or Verify engine.
pub(crate) enum Reserved {
    Accepted(Box<Run>),
    Existing(crate::types::RunId),
}

/// Validate declarations and reserve initial requests; fingerprints and remote I/O follow admission.
#[cfg(test)]
pub(crate) async fn reserve(
    repo: &Path,
    state_dir: Option<&Path>,
    selection: &Selection,
    options: &VerifyOptions,
    request_key: Option<&crate::types::RequestKey>,
    request_args_hash: Option<&str>,
    origin: &crate::runs::Origin,
) -> Result<(crate::types::RunId, bool), String> {
    let state = store::state_dir(state_dir)?;
    let repo_canonical = crate::workspace::canonical_target(repo).map_err(|e| e.to_string())?;
    let receipts = Receipts::open(&state, &repo_canonical).await?;
    let result = reserve_in(
        repo,
        &state,
        &receipts,
        selection,
        options,
        request_key,
        request_args_hash,
        origin,
        None,
        None,
    )
    .await
    .map(|reserved| match reserved {
        Reserved::Accepted(run) => (run.id, true),
        Reserved::Existing(id) => (id, false),
    });
    let closed = receipts.close().await;
    result.and_then(|reserved| closed.map(|()| reserved))
}

/// Pure read-only preflight check before launching or contacting the Verify engine daemon.
/// Rejects invalid options, declarations, selections, profile variables, or `limits.json`
/// without creating the state directory or touching SQLite.
pub(crate) fn validate_submission(
    repo: &Path,
    state: &Path,
    selection: &Selection,
    options: &VerifyOptions,
) -> Result<(), String> {
    if options.jobs == Some(0) {
        return Err("jobs must be at least 1.".into());
    }
    let _ = super::fingerprint_parallelism(options)?;
    let config =
        read_workspace_declarations_with(repo, &|name| match options.profile_variables.get(name) {
            Some(value) => value.clone(),
            None => config::lang::process_environment(name),
        })
        .map_err(|e| e.to_string())?;
    for (name, value) in &options.profile_variables {
        if !config
            .program
            .as_ref()
            .is_some_and(|program| program.environment.contains_key(name))
        {
            return Err(format!("No profile matches variable `{name}`."));
        }
        if value.as_ref().is_some_and(|value| value.trim().is_empty()) {
            return Err(format!(
                "Profile variable `{name}` needs a branch name or null."
            ));
        }
    }
    let graph = Graph::new(&config).map_err(|e| e.to_string())?;
    let _ = selection.plan(&config, &graph, options.recursive)?;
    workspace::outside_workspace(&config.root, state).map_err(|e| e.to_string())?;
    let _ = crate::limits::Limits::read(state)?;
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "reservation inputs plus optional Verify engine connection, caller environment, and admitted owner"
)]
pub(crate) async fn reserve_in(
    repo: &Path,
    state: &Path,
    receipts: &Receipts,
    selection: &Selection,
    options: &VerifyOptions,
    request_key: Option<&crate::types::RequestKey>,
    request_args_hash: Option<&str>,
    origin: &crate::runs::Origin,
    caller_env: Option<&std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>>,
    admitted_owner: Option<crate::process::ChildIdentity>,
) -> Result<Reserved, String> {
    if options.jobs == Some(0) {
        return Err("jobs must be at least 1.".into());
    }
    let parallelism = super::fingerprint_parallelism(options)?;
    let config =
        read_workspace_declarations_with(repo, &|name| match options.profile_variables.get(name) {
            Some(value) => value.clone(),
            None => match caller_env {
                Some(env) => crate::platform::environment::lookup_text(env, name),
                None => config::lang::process_environment(name),
            },
        })
        .map_err(|e| e.to_string())?;
    for (name, value) in &options.profile_variables {
        if !config
            .program
            .as_ref()
            .is_some_and(|program| program.environment.contains_key(name))
        {
            return Err(format!("No profile matches variable `{name}`."));
        }
        if value.as_ref().is_some_and(|value| value.trim().is_empty()) {
            return Err(format!(
                "Profile variable `{name}` needs a branch name or null."
            ));
        }
    }
    let graph = Graph::new(&config).map_err(|e| e.to_string())?;
    let plan = selection.plan(&config, &graph, options.recursive)?;
    let selected_ids: BTreeSet<_> = plan.selected.iter().map(|eval| &eval.id).collect();
    let mut definitions = store::definitions::Definitions::from_view(&crate::query::scoped_graph(
        &config,
        selection,
        &graph,
        plan.required.iter().copied(),
    ))
    .map_err(|error| error.to_string())?;
    // The Run keeps the code it read, so a reader shows its verdicts on that code later,
    // whatever the files say by then. Its declarations alone decide its acceptance.
    if let Some(program) = &config.program {
        definitions.remember_sources(program);
    }
    if plan.required.len() < config.artifacts.len() {
        definitions.remember_scope(crate::config::DeclarationScope::of(
            &config,
            plan.required.iter().copied(),
        ));
    }
    let state = store::state_dir(Some(state))?;
    let _limits = crate::limits::Limits::read(&state)?;
    let runs = workspace::prepare_directory(&state.join("runs"), &config.root)
        .map_err(|e| e.to_string())?;
    let directory =
        crate::platform::private_tempdir_in("run-", &runs).map_err(|e| e.to_string())?;
    let id = directory
        .path()
        .file_name()
        .unwrap()
        .to_str()
        .expect("generated run directory names are ASCII")
        .to_owned();
    directory.keep().map_err(|e| e.to_string())?;
    let control = match admitted_owner {
        Some(owner) => crate::runs::Control::admitted(owner),
        None => crate::runs::Control::starting()?,
    };
    let run = Run {
        modes: options.modes.clone(),
        control: Some(control),
        request_key: request_key.cloned(),
        request_args_hash: request_args_hash.map(str::to_owned),
        origin: Some(origin.clone()),
        comment: options.comment.clone(),
        id: id.parse()?,
        repo_path: config.root.clone(),
        repository: crate::repository::identify(&config.root),
        state_dir: state,
        state: crate::store::RunState::Running,
        created_at: now(),
        selection: selection.clone(),
        definitions,
        jobs: options.jobs,
        fingerprint_jobs: Some(parallelism.limit()),
        max_executions: options.max_executions,
        executions_started: 0,
        wait_timeout_ms: None,
        wait_timed_out: false,
        reuse_only: options.reuse_only.clone(),
        recursive: options.recursive,
        force: options.force,
        validation: Default::default(),
        stopped_backends: Vec::new(),
        evidence: BTreeMap::new(),
    };
    let requests: Vec<_> = plan
        .included
        .iter()
        .enumerate()
        .map(|(ordinal, eval)| Request {
            state: crate::store::RequestState::pending(crate::types::RequestStatus::Queued, None)
                .expect("queued state"),
            id: format!("{}-{}", run.id, ordinal + 1)
                .parse()
                .expect("generated request id is a safe segment"),
            run_id: run.id.clone(),
            eval_id: eval.id.clone(),
            target: eval.target.clone(),
            title: eval.declaration.title.clone(),
            profile: (eval.declaration.profile()).into(),
            requested_profile: (eval.declaration.profile()).into(),
            eval_def_hash: cache::eval_definition_hash(&eval.declaration),
            options: ExecutionOptions {
                mutex: eval.declaration.mutex.clone(),
                ..ExecutionOptions::new(eval.declaration.profile())
            },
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
            payload: eval.declaration.payload().into(),
            references: eval.references.clone(),
            deps: eval.deps.clone(),
            force: options.force && selected_ids.contains(&eval.id),
            fingerprint: None,
            key: None,
            fingerprints: Default::default(),
            created_at: run.created_at,
            started_at: None,
            cwd: config.root.join(config.artifacts[&eval.target].folder()),
            run_dir: None,
            argv: None,
            child: None,
            blocked_reason: None,
            blocked_by: Vec::new(),
        })
        .collect();
    let id = receipts.reserve(&run, &requests).await?;
    if id == run.id {
        Ok(Reserved::Accepted(Box::new(run)))
    } else {
        let _ = std::fs::remove_dir(run.state_dir.join("runs").join(run.id.as_str()));
        Ok(Reserved::Existing(id))
    }
}
/// Keep the failure kind typed through execution; prefixes belong only to display.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("INPUT_CHANGED: {0}")]
    InputChanged(String),
    #[error("{0}")]
    Preparation(String),
}
impl Error {
    pub(crate) fn code(&self) -> crate::types::FailureCode {
        match self {
            Self::InputChanged(_) => crate::types::FailureCode::InputChanged,
            Self::Preparation(_) => crate::types::FailureCode::PreparationFailed,
        }
    }
}
impl From<String> for Error {
    fn from(message: String) -> Self {
        Self::Preparation(message)
    }
}
impl From<&str> for Error {
    fn from(message: &str) -> Self {
        Self::Preparation(message.into())
    }
}

/// Execute exactly the admitted Run. Never reserve a second Run or substitute changed declarations.
pub(crate) async fn execute(
    run: Run,
    receipts: &Receipts,
    cancellation: CancellationToken,
) -> Result<(), Error> {
    execute_in(run, receipts, cancellation, None, None).await
}

pub(crate) async fn execute_in(
    mut run: Run,
    receipts: &Receipts,
    cancellation: CancellationToken,
    caller_env: Option<Arc<BTreeMap<std::ffi::OsString, std::ffi::OsString>>>,
    coordinator: Option<Arc<crate::runs::engine::Coordinator>>,
) -> Result<(), Error> {
    let selection = &run.selection.clone();
    let options = &VerifyOptions {
        modes: run.modes.clone(),
        jobs: run.jobs,
        fingerprint_jobs: run.fingerprint_jobs,
        max_executions: run.max_executions,
        reuse_only: run.reuse_only.clone(),
        recursive: run.recursive,
        force: run.force,
        comment: run.comment.clone(),
        ..VerifyOptions::default()
    };
    let repo = &run.repo_path;
    let state_dir = Some(run.state_dir.as_path());
    if options.jobs == Some(0) {
        return Err("jobs must be at least 1.".into());
    }
    let parallelism = super::fingerprint_parallelism(options)?;
    // The profiles read the environment the Run was submitted with, not this process's.
    let accepted = Accepted::new(selection, std::mem::take(&mut run.definitions))?;
    let state = store::state_dir(state_dir)?;
    let limits = crate::limits::Limits::read(&state)?;
    let runs =
        workspace::prepare_directory(&state.join("runs"), repo).map_err(|e| e.to_string())?;
    let inputs = {
        let config = accepted.read(repo)?;
        let graph = Graph::new(&config).map_err(|error| Error::InputChanged(error.to_string()))?;
        let plan = accepted.plan(&config, &graph, options.recursive)?;
        cache::Inputs::new(&config, &plan.evals)?
    };
    crate::platform::release_free_memory();
    let prepared = inputs
        .prepare(
            &runs,
            &parallelism,
            cancellation.clone(),
            caller_env.clone(),
        )
        .await?;
    if cancellation.is_cancelled() {
        return Err("Project preparation was cancelled.".into());
    }
    // The accepted declarations must still match at the execution boundary. The second
    // expansion is also what the broker uses; no expanded graph was kept during fingerprinting.
    let config = Arc::new(accepted.read(repo)?);
    let graph = Graph::new(&config).map_err(|error| Error::InputChanged(error.to_string()))?;
    let plan = accepted.plan(&config, &graph, options.recursive)?;
    let required = &plan.required;
    let fingerprints: BTreeMap<_, _> = prepared
        .into_iter()
        .map(|(id, value)| {
            let (id, _) = config
                .artifacts
                .get_key_value(&id)
                .expect("in accepted fingerprint scope");
            (id, value)
        })
        .collect();
    let keys: BTreeMap<_, _> = plan
        .evals
        .iter()
        .filter_map(|eval| {
            Some((
                &eval.id,
                cache::eval_key(&config, eval, &fingerprints).ok()?,
            ))
        })
        .collect();
    // The store is asked once for every key, and a record that completed after the local
    // latest is mirrored into the local history before the Run claims anything. A forced Run
    // reads nothing from the store, but publishes its results like any other.
    let remote =
        Session::open_for_run(&state, &config.root, run.id.clone(), caller_env.as_deref())?;
    // Results from a fake provider must never reach the shared review store.
    if remote.is_some()
        && let Some(variable) = crate::llm::active_test_endpoint_in(caller_env.as_ref())
    {
        return Err(format!(
            "{variable} points Agent reviews at a local test endpoint; set ARTIFACTIZE_REMOTE=off so their results stay out of the review store."
        ).into());
    }
    if let Some(remote) = &remote
        && !options.force
    {
        remote
            .refresh(
                receipts,
                keys.values().map(|key| key.value.clone()).collect(),
            )
            .await?;
        // The store can take time: don't start an eval against a declaration changed since
        // the execution-boundary read above.
        accepted.recheck(repo)?;
    }
    let mut requests = store::read_run_requests_only(&state, &run.id).await?;
    let included: BTreeMap<_, _> = plan.included.iter().map(|&eval| (&eval.id, eval)).collect();
    for request in &mut requests {
        request.fingerprint = fingerprints
            .get(&request.target)
            .map(|fingerprint| fingerprint.value.clone());
        request.key = keys.get(&request.eval_id).map(|key| key.value.clone());
        let eval = included.get(&request.eval_id)
            .ok_or_else(|| {
                format!(
                    "Saved request {} in Run {} refers to Eval {}, which is missing from the workspace configuration.",
                    request.id, request.run_id, request.eval_id
                )
            })?;
        request.fingerprints = cache::dependencies(&config, eval)
            .into_iter()
            .filter_map(|name| {
                fingerprints
                    .get(name)
                    .map(|fingerprint| (name.clone(), fingerprint.value.clone()))
            })
            .collect();
    }
    receipts.save_requests(&requests).await?;
    run.control.as_mut().expect("owned Run").activity = crate::runs::Activity::Executing;
    receipts.save_run(&run).await?;
    let mut evidence = match broker::schedule_in(
        config.clone(),
        &graph,
        &plan.evals,
        &fingerprints,
        &keys,
        &parallelism,
        &limits,
        &mut run,
        &mut requests,
        receipts,
        remote.clone(),
        cancellation.clone(),
        caller_env,
        coordinator,
    )
    .await
    {
        Ok(evidence) => evidence,
        Err(error) => {
            return Err(error.into());
        }
    };
    let evaluation = graph.evaluate_for_run(&evidence, run.modes.gating());
    // Freeze cancellation once at settlement so the Run and its requests agree.
    let cancelled = cancellation.is_cancelled();
    let at = now();
    for request in &mut requests {
        // A cancelled Run withdraws its waiting sign-offs too, deferred ones included.
        let withdrawn = request.status().is_human_wait() && cancelled;
        if !withdrawn
            && (evidence.contains_key(request.eval_id.as_str()) || request.status().is_human_wait())
        {
            continue;
        }
        let eval = &evaluation.evals[request.eval_id.as_str()];
        if request.status() == crate::types::RequestStatus::Blocked && !cancelled {
            // A block saved mid-Run named the causes known then; the settled Run names all.
            if eval.status == EvalStatus::Blocked {
                request.blocked_by = eval.blocked_by.iter().copied().map(Into::into).collect();
                request.blocked_reason = Some(gate_reason(eval));
            }
            continue;
        }
        if cancelled {
            request.state = crate::store::RequestState::failed(
                "Run was cancelled.".into(),
                Some(crate::types::FailureCode::Cancelled),
                at,
            );
            evidence.insert(request.eval_id.clone(), Evidence::OperationalError);
        } else if request.status() == crate::types::RequestStatus::BudgetExhausted
            && eval.can_execute()
        {
            continue;
        } else {
            request.state =
                crate::store::RequestState::pending(status(eval.status), request.completed_at())
                    .expect("non-executed request state");
            request.blocked_reason = Some(gate_reason(eval));
        }
    }
    let evaluation = graph.evaluate_for_run(&evidence, run.modes.gating());
    let required_evals: Vec<_> = evaluation
        .evals
        .iter()
        .filter(|(id, _)| required.contains(&graph.eval_target(id).unwrap()))
        .collect();
    let satisfied = required
        .iter()
        .all(|id| evaluation.artifacts[id.as_str()].satisfied());
    let budget_exhausted = requests
        .iter()
        .any(|request| request.status() == crate::types::RequestStatus::BudgetExhausted);
    // Only a --reuse-only eval that had nothing to reuse leaves stale evidence in a Run.
    let not_reused = evidence
        .values()
        .filter(|evidence| matches!(evidence, Evidence::Stale))
        .count();
    run.state = terminal_state(
        TerminalFacts {
            required_evals: &required_evals,
            satisfied,
            required_have_review_basis: required.iter().all(|id| {
                // A parent without evals of its own is reviewed through its parts.
                let artifact = &graph.artifacts()[id.as_str()];
                artifact.basis || !artifact.evals.is_empty() || !artifact.parts.is_empty()
            }),
            budget_error: budget_exhausted.then(|| broker::budget_reason(&run)),
            not_reused,
        },
        at,
        cancelled,
    );
    if cancelled {
        run.control.as_mut().expect("owned Run").failure_code =
            Some(crate::types::FailureCode::Cancelled);
    }
    use crate::config::Field;
    run.validation = store::Validation(Some(store::ValidationSnapshot {
        selection: Field::Value(store::definitions::SavedSelection {
            known: run.selection.clone(),
            extra: Default::default(),
        }),
        recursive: Field::Value(run.recursive),
        force: Field::Value(run.force),
        selected_eval_ids: Field::Value(plan.selected.iter().map(|eval| eval.id.clone()).collect()),
        included_eval_ids: Field::Value(plan.included.iter().map(|eval| eval.id.clone()).collect()),
        satisfied: Field::Value(satisfied && !cancelled),
        obligations: Field::Value(
            evaluation
                .obligations
                .iter()
                .filter(|id| required.contains(*id))
                .map(|id| (*id).clone())
                .collect(),
        ),
        artifacts: Field::Value(
            required
                .iter()
                .map(|id| {
                    let artifact = &evaluation.artifacts[id.as_str()];
                    let (fingerprint_kind, fingerprint) = fingerprints.get(id).map_or(
                        (Field::Missing, Field::Missing),
                        |fingerprint| {
                            (
                                config.artifacts[*id]
                                    .fingerprint
                                    .as_ref()
                                    .map(crate::config::Fingerprint::kind)
                                    .into(),
                                Field::Value(fingerprint.value.clone()),
                            )
                        },
                    );
                    store::ArtifactValidation {
                        id: (*id).clone(),
                        status: Field::Value(artifact.status.into()),
                        passed: Field::Value(artifact.passed as u64),
                        total: Field::Value(artifact.total as u64),
                        satisfied: Field::Value(artifact.satisfied()),
                        fingerprint_kind,
                        fingerprint,
                        extra: Default::default(),
                    }
                })
                .collect(),
        ),
        evals: Field::Value(
            required_evals
                .iter()
                .map(|(id, eval)| store::EvalValidation {
                    id: (*id).clone(),
                    status: Field::Value(status(eval.status)),
                    blocked_by: Field::Value(
                        eval.blocked_by.iter().copied().map(Into::into).collect(),
                    ),
                    extra: Default::default(),
                })
                .collect(),
        ),
        extra: Default::default(),
    }));
    if cancelled {
        receipts
            .retire_worker(&run.id, crate::types::FailureCode::Cancelled)
            .await?;
    }
    if run.modes.speculate
        && let Some(remote) = remote
    {
        // A blocked result cannot be retracted from a team store. Publish survivors only
        // after scheduling/withdrawal finishes, while the owned Run still owns failures.
        let control = run.control.as_mut().expect("owned Run");
        control.activity = crate::runs::Activity::Publishing;
        control.only_signoffs = false;
        let mut publishing = run.clone();
        publishing.state = crate::store::RunState::Running;
        receipts.save_run(&publishing).await?;
        for request in &requests {
            remote.publish_request(receipts, request).await?;
        }
    }
    // The reuse history is collected once per Run when this Run added new key-history entries,
    // before it ends so that whoever waits for the end also sees a failure, which only warns.
    let evicted_executions = if receipts.take_history_grown() {
        match receipts.collect_history().await {
            Ok(evicted) => evicted,
            Err(error) => {
                crate::process::append_worker_diagnostic(
                    &run.state_dir,
                    &run.id,
                    &format!("Cache GC failed: {error}"),
                );
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    receipts.finish(&run, &requests).await?;
    match receipts
        .collect_retention_with_candidates(limits.state_retention(), evicted_executions)
        .await
    {
        Ok(report) if !report.removed_run_ids.is_empty() => {
            if let Err(error) =
                store::retention::remove_run_directories(&run.state_dir, report.removed_run_ids)
                    .await
            {
                crate::process::append_worker_diagnostic(
                    &run.state_dir,
                    &run.id,
                    &format!("State retention directory cleanup failed: {error}"),
                );
            }
        }
        Ok(_) => {}
        Err(error) => {
            crate::process::append_worker_diagnostic(
                &run.state_dir,
                &run.id,
                &format!("State retention failed: {error}"),
            );
        }
    }
    let _ = receipts.checkpoint_passive().await;
    // Saved Agent conversations past their size bound are collected; a failure only warns.
    let state = run.state_dir.clone();
    let bounds = limits.agent_sessions();
    let collected = crate::task::joined(
        tokio::task::spawn_blocking(move || crate::agent::session::collect(&state, bounds, false))
            .await,
    )
    .map_err(|e| e.to_string())
    .and_then(|collected| collected);
    if let Err(error) = collected {
        crate::process::append_worker_diagnostic(
            &run.state_dir,
            &run.id,
            &format!("Agent session collection failed: {error}"),
        );
    }
    Ok(())
}

struct TerminalFacts<'a, 'graph> {
    required_evals: &'a [(
        &'a crate::types::EvalId,
        &'a crate::graph::EvalEvaluation<'graph>,
    )],
    satisfied: bool,
    required_have_review_basis: bool,
    budget_error: Option<String>,
    not_reused: usize,
}

fn terminal_state(
    facts: TerminalFacts<'_, '_>,
    at: crate::types::Timestamp,
    cancelled: bool,
) -> store::RunState {
    use store::RunState;
    let TerminalFacts {
        required_evals,
        satisfied,
        required_have_review_basis,
        budget_error,
        not_reused,
    } = facts;
    if cancelled {
        RunState::Error {
            at,
            error: Some("Run was cancelled.".into()),
        }
    } else if let Some(error) = budget_error {
        RunState::Incomplete {
            at,
            error: Some(error),
        }
    } else if not_reused > 0 {
        RunState::Incomplete {
            at,
            error: Some(format!(
                "{not_reused} eval{} had no result to reuse and {} not executed (--reuse-only).",
                if not_reused == 1 { "" } else { "s" },
                if not_reused == 1 { "was" } else { "were" }
            )),
        }
    } else if required_evals
        .iter()
        .any(|(_, c)| c.status == EvalStatus::Error)
    {
        RunState::Error { at, error: None }
    } else if required_evals
        .iter()
        .any(|(_, c)| c.status == EvalStatus::Red)
    {
        RunState::Red { at }
    } else if required_evals
        .iter()
        .any(|(_, eval)| eval.status == EvalStatus::Deferred)
        && required_evals
            .iter()
            .all(|(_, eval)| eval.status.passes_gate())
        && required_have_review_basis
    {
        RunState::Yellow { at }
    } else if satisfied {
        RunState::Green { at }
    } else {
        RunState::Incomplete { at, error: None }
    }
}

pub(crate) fn status(status: EvalStatus) -> crate::types::RequestStatus {
    match status {
        EvalStatus::Deferred => crate::types::RequestStatus::Deferred,
        EvalStatus::Provisional => crate::types::RequestStatus::Provisional,
        EvalStatus::Green => crate::types::RequestStatus::Green,
        EvalStatus::Red => crate::types::RequestStatus::Red,
        EvalStatus::Error => crate::types::RequestStatus::Error,
        EvalStatus::Stale => crate::types::RequestStatus::Stale,
        EvalStatus::Unreviewed => crate::types::RequestStatus::Unreviewed,
        EvalStatus::Wait => crate::types::RequestStatus::WaitDependency,
        EvalStatus::Blocked => crate::types::RequestStatus::Blocked,
    }
}

/// The same gate explanation is saved during scheduling and at Run settlement.
pub(crate) fn gate_reason(eval: &crate::graph::EvalEvaluation<'_>) -> String {
    eval.blocked_reason().unwrap_or_else(|| {
        format!(
            "Waiting for current GREEN dependency evidence: {}",
            eval.unmet_gates
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

/// A compact identity of the immutable admitted definitions. This lives only for the
/// worker's lifetime; the published Run keeps the full definitions in its saved row.
struct Accepted<'a> {
    selection: &'a Selection,
    environment: BTreeMap<String, Option<String>>,
    scope: Option<crate::config::DeclarationScope>,
    digest: [u8; 32],
}

impl<'a> Accepted<'a> {
    fn new(
        selection: &'a Selection,
        mut saved: store::definitions::Definitions,
    ) -> Result<Self, Error> {
        let scope = saved.take_scope();
        Ok(Self {
            selection,
            environment: saved.environment(),
            scope,
            digest: definitions_digest(&saved)?,
        })
    }

    fn read(&self, repo: &Path) -> Result<crate::config::RepoConfig, Error> {
        let environment = |name: &str| self.environment.get(name).cloned().flatten();
        if let Some(scope) = &self.scope
            && let Ok(mut config) = scope.read(repo, crate::config::Evals::All, &environment)
        {
            // Preserve the environment snapshot of the admitted Run, including variables
            // belonging to profiles that the selected scope does not read.
            if let Some(program) = &mut config.program {
                Arc::make_mut(program)
                    .environment
                    .clone_from(&self.environment);
            }
            if let Ok(view) = crate::query::graph(&config, self.selection)
                && self.check(&view).is_ok()
            {
                return Ok(config);
            }
        }
        crate::config::read_workspace_declarations_with(repo, &environment)
            .map_err(|error| Error::InputChanged(error.to_string()))
    }

    fn plan<'b>(
        &self,
        config: &'b crate::config::RepoConfig,
        graph: &Graph<'b>,
        recursive: bool,
    ) -> Result<crate::project::selection::Plan<'b>, Error> {
        let plan = self
            .selection
            .plan(config, graph, recursive)
            .map_err(Error::InputChanged)?;
        self.check(&crate::query::scoped_graph(
            config,
            self.selection,
            graph,
            plan.required.iter().copied(),
        ))?;
        Ok(plan)
    }

    fn recheck(&self, repo: &Path) -> Result<(), Error> {
        let config = self.read(repo)?;
        let view = crate::query::graph(&config, self.selection).map_err(Error::InputChanged)?;
        self.check(&view)
    }

    fn check(&self, view: &crate::query::GraphView<'_>) -> Result<(), Error> {
        let current = store::definitions::Definitions::from_view(view)
            .map_err(|error| Error::InputChanged(error.to_string()))?;
        if definitions_digest(&current)? != self.digest {
            return Err(Error::InputChanged(
                "declarations changed after acceptance.".into(),
            ));
        }
        Ok(())
    }
}

fn definitions_digest(definitions: &store::definitions::Definitions) -> Result<[u8; 32], Error> {
    use sha2::{Digest, Sha256};
    let graph = definitions
        .graph()
        .ok_or_else(|| Error::InputChanged("The Run has no saved declarations.".into()))?;
    // Component numbers are positions in the caller's graph, not declarations. The
    // Artifact parts, eval inputs and labeled relations already determine the components;
    // a scope read and a workspace read may number the same component differently.
    let identity = (
        &graph.version,
        &graph.repo_path,
        &graph.selection,
        &graph.artifacts,
        &graph.evals,
        graph.relation_field(),
        &graph.extra,
    );
    let bytes =
        serde_json::to_vec(&identity).map_err(|error| Error::InputChanged(error.to_string()))?;
    Ok(Sha256::digest(bytes).into())
}

#[cfg(test)]
mod tests;
