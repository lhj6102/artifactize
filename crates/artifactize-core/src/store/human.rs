mod draft;

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{
    Execution, Receipts, Request, executions,
    receipts::{Error, schema_initialized, update_request},
};
use crate::{
    config::Field,
    types::{ExecutionId, ExecutionStatus, FailureCode, RequestId, RequestStatus, ReuseKey},
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HumanClaim {
    pub request_id: crate::types::RequestId,
    pub reviewer: crate::types::ReviewerId,
    pub claimed_at: crate::types::Timestamp,
}

fn waiting(
    db: &rusqlite::Connection,
    id: &crate::types::RequestId,
) -> Result<(Request, Execution), Error> {
    let data: Option<String> = db
        .query_row(
            "SELECT e.data FROM requests q JOIN executions e ON e.id=q.execution_id WHERE q.id=? AND q.status IN ('WAITING_HUMAN','DEFERRED') AND e.status='WAITING_HUMAN'",
            [id],
            |row| row.get(0),
        )
        .optional()?;
    let data =
        data.ok_or_else(|| Error::Invalid("Request is not waiting for a Human review.".into()))?;
    let execution: Execution = super::unreadable::evidence("execution", &data)
        .ok_or_else(|| Error::Invalid(format!("Request {id} has an unreadable execution.")))?;
    let data: String = db.query_row(
        "SELECT data FROM requests WHERE id=? AND status IN ('WAITING_HUMAN','DEFERRED')",
        [&execution.provenance.request_id],
        |row| row.get(0),
    )?;
    let request: Request =
        super::unreadable::decode("request", execution.provenance.request_id.as_str(), &data)
            .map_err(|error| Error::Invalid(error.to_string()))?;
    if request.profile.kind() != crate::config::ProfileKind::Human
        || request.human_definition.is_none()
    {
        return Err(Error::Invalid(
            "Request has no recorded Human definition.".into(),
        ));
    }
    Ok((request, execution))
}

fn claim(
    db: &rusqlite::Connection,
    request: &crate::types::RequestId,
) -> Result<HumanClaim, Error> {
    Ok(db.query_row(
        "SELECT id,claimed_by,claimed_at FROM requests WHERE id=? AND claimed_by IS NOT NULL",
        [request],
        |row| {
            Ok(HumanClaim {
                request_id: row.get(0)?,
                reviewer: row.get(1)?,
                claimed_at: row.get(2)?,
            })
        },
    )?)
}

/// Clear a request's Human claim.
fn unclaim(db: &rusqlite::Connection, request: &crate::types::RequestId) -> Result<(), Error> {
    db.execute(
        "UPDATE requests SET claimed_by=NULL,claimed_at=NULL WHERE id=?",
        [request],
    )?;
    Ok(())
}

fn claimant(
    db: &rusqlite::Connection,
    request: &crate::types::RequestId,
    reviewer: &crate::types::ReviewerId,
) -> Result<(), Error> {
    let owner: Option<crate::types::ReviewerId> = db
        .query_row(
            "SELECT claimed_by FROM requests WHERE id=?",
            [request],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    if owner.as_ref() != Some(reviewer) {
        return Err(Error::Invalid(
            "Only the Human claimant may perform this action.".into(),
        ));
    }
    Ok(())
}

impl Receipts {
    pub(crate) async fn settled_human_requests(
        &self,
        ids: Vec<crate::types::RequestId>,
    ) -> Result<Vec<Request>, String> {
        self.connection
            .call(move |db| -> Result<_, Error> {
                let mut statement = db.prepare(
                    "SELECT data FROM requests WHERE id IN (SELECT value FROM json_each(?)) AND status NOT IN ('WAITING_HUMAN','DEFERRED')",
                )?;
                let rows = statement.query_map([serde_json::to_string(&ids)?], |row| {
                    row.get::<_, String>(0)
                })?;
                rows.filter_map(|row| match row {
                    Ok(data) => super::unreadable::evidence("request", &data).map(Ok),
                    Err(error) => Some(Err(Error::Sql(error))),
                })
                .collect()
            })
            .await
            .map_err(|e| e.to_string())
    }

    /// Whether any of these sign-offs, waiting when the caller last looked, still has a person
    /// on it: a reviewer holds a claim, or it was submitted since. A claim is held on the request
    /// that issued the sign-off, so a request that joined it finds it through their shared
    /// execution. A submission also releases the claim, so it counts until the caller has taken
    /// its result.
    pub(crate) async fn signoff_attended(
        &self,
        ids: Vec<crate::types::RequestId>,
    ) -> Result<bool, String> {
        if ids.is_empty() {
            return Ok(false);
        }
        self.connection
            .call(move |db| -> Result<_, Error> {
                Ok(db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM requests q JOIN requests c ON c.execution_id=q.execution_id WHERE q.id IN (SELECT value FROM json_each(?1)) AND q.status IN ('WAITING_HUMAN','DEFERRED') AND c.claimed_by IS NOT NULL) OR EXISTS(SELECT 1 FROM requests WHERE id IN (SELECT value FROM json_each(?1)) AND status NOT IN ('WAITING_HUMAN','DEFERRED'))",
                    [serde_json::to_string(&ids)?],
                    |row| row.get(0),
                )?)
            })
            .await
            .map_err(|e| e.to_string())
    }

    pub(crate) async fn wait_for_human(
        &self,
        execution: &Execution,
        request: &Request,
    ) -> Result<(), String> {
        let execution = execution.clone();
        let request = request.clone();
        self.connection
            .call(move |db| -> Result<(), Error> {
                let transaction =
                    db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let data = serde_json::to_string(&execution)?;
                if execution.key.is_some() && !request.force {
                    if transaction.execute(
                        "UPDATE executions SET status='WAITING_HUMAN',data=? WHERE id=? AND owner_pid=? AND owner_start_time=? AND status='RUNNING'",
                        params![
                            data,
                            execution.id,
                            execution.owner_pid(),
                            execution.owner_start_time() as i64
                        ],
                    )? != 1
                    {
                        return Err(Error::Invalid("Active execution not found.".into()));
                    }
                } else {
                    // Unclaimed: a forced or unkeyed wait never holds its key's active slot.
                    transaction.execute(
                        "INSERT INTO executions(id,key,eval_def_hash,status,owner_pid,owner_start_time,data) VALUES (?,NULL,?,'WAITING_HUMAN',?,?,?)",
                        params![
                            execution.id,
                            execution.eval_def_hash,
                            execution.owner_pid(),
                            execution.owner_start_time() as i64,
                            data
                        ],
                    )?;
                }
                update_request(&transaction, &request)?;
                supersede_deferred(&transaction, &request)?;
                transaction.commit()?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())
    }

    pub(crate) async fn follow_human(&self, request: &Request) -> Result<Request, String> {
        let mut request = request.clone();
        self.connection
            .call(move |db| -> Result<_, Error> {
                let transaction =
                    db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let data: Option<String> = transaction
                    .query_row(
                        "SELECT data FROM executions WHERE id=? AND key=?",
                        params![request.execution_id, request.key],
                        |row| row.get(0),
                    )
                    .optional()?;
                let reset_to_queued = |request: &mut Request| {
                    request.execution_id = None;
                    request.provenance = None;
                    request.blocked_reason = None;
                    request.state =
                        super::RequestState::pending(crate::types::RequestStatus::Queued, None)
                            .expect("queued state");
                };
                let Some(execution) = data
                    .as_deref()
                    .and_then(|data| super::unreadable::evidence::<Execution>("execution", data))
                else {
                    reset_to_queued(&mut request);
                    update_request(&transaction, &request)?;
                    transaction.commit()?;
                    return Ok(request);
                };
                match execution.status() {
                    ExecutionStatus::WaitingHuman => {
                        if !owner_is_waiting(&transaction, &execution.provenance.request_id)? {
                            let _ = repair_stale_human_execution(
                                &transaction,
                                &execution.id,
                                crate::broker::now(),
                            )?;
                            reset_to_queued(&mut request);
                        }
                    }
                    ExecutionStatus::Green | ExecutionStatus::Red => {
                        receive(&mut request, &execution, crate::broker::now());
                    }
                    ExecutionStatus::Running | ExecutionStatus::Error => {
                        // Never share an ERROR Human execution by joining it; re-queue so
                        // admission starts or joins a live execution cleanly.
                        reset_to_queued(&mut request);
                    }
                }
                update_request(&transaction, &request)?;
                if request.status().is_human_wait() {
                    supersede_deferred(&transaction, &request)?;
                }
                transaction.commit()?;
                Ok(request)
            })
            .await
            .map_err(|e| e.to_string())
    }

    pub(crate) async fn claim_human(
        &self,
        id: &crate::types::RequestId,
        reviewer: &crate::types::ReviewerId,
    ) -> Result<(HumanClaim, bool), String> {
        let id = id.to_owned();
        let reviewer = reviewer.to_owned();
        self.connection
            .call(move |db| -> Result<_, Error> {
                let transaction =
                    db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let _ = repair_request_execution(&transaction, &id, crate::broker::now())?;
                let (request, _) = waiting(&transaction, &id)?;
                let changed = transaction.execute(
                    "UPDATE requests SET claimed_by=?,claimed_at=? WHERE id=? AND claimed_by IS NULL",
                    params![reviewer, crate::broker::now(), request.id],
                )?;
                claimant(&transaction, &request.id, &reviewer)?;
                let claim = claim(&transaction, &request.id)?;
                transaction.commit()?;
                Ok((claim, changed != 0))
            })
            .await
            .map_err(|e| e.to_string())
    }

    /// Release only the exact claim this caller took; a replacement is left alone.
    pub(crate) async fn release_exact_claim(&self, expected: HumanClaim) -> Result<bool, String> {
        self.connection.call(move |db| {
            let changed = db.execute("UPDATE requests SET claimed_by=NULL,claimed_at=NULL WHERE id=?1 AND claimed_by=?2 AND claimed_at=?3 AND status IN ('WAITING_HUMAN','DEFERRED')",
                params![expected.request_id, expected.reviewer, expected.claimed_at])?;
            Ok::<_, Error>(changed != 0)
        }).await.map_err(|error| error.to_string())
    }

    /// Only the claimant releases, and only while the original request still waits.
    pub(crate) async fn release_human(
        &self,
        id: &crate::types::RequestId,
        reviewer: &crate::types::ReviewerId,
    ) -> Result<HumanClaim, String> {
        let id = id.to_owned();
        let reviewer = reviewer.to_owned();
        self.connection
            .call(move |db| -> Result<_, Error> {
                let transaction =
                    db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let _ = repair_request_execution(&transaction, &id, crate::broker::now())?;
                let (request, _) = waiting(&transaction, &id)?;
                claimant(&transaction, &request.id, &reviewer)?;
                let claim = claim(&transaction, &request.id)?;
                unclaim(&transaction, &request.id)?;
                transaction.commit()?;
                Ok(claim)
            })
            .await
            .map_err(|e| e.to_string())
    }

    /// The original waiting request that a request or follower forwards Human actions to.
    pub(crate) async fn waiting_human(
        &self,
        id: &crate::types::RequestId,
    ) -> Result<Request, String> {
        let id = id.to_owned();
        self.connection
            .call(move |db| -> Result<_, Error> {
                let transaction = db.transaction()?;
                let (request, _) = waiting(&transaction, &id)?;
                transaction.commit()?;
                Ok(request)
            })
            .await
            .map_err(|e| e.to_string())
    }

    pub(crate) async fn human_request(
        &self,
        id: &crate::types::RequestId,
        reviewer: &crate::types::ReviewerId,
    ) -> Result<(Request, Execution), String> {
        let id = id.to_owned();
        let reviewer = reviewer.to_owned();
        self.connection
            .call(move |db| -> Result<_, Error> {
                let transaction = db.transaction()?;
                let (request, execution) = waiting(&transaction, &id)?;
                claimant(&transaction, &request.id, &reviewer)?;
                transaction.commit()?;
                Ok((request, execution))
            })
            .await
            .map_err(|e| e.to_string())
    }

    /// End a waiting request that can no longer be answered as recorded. Its Human execution
    /// closes with it while any surviving followers in other Runs move to a live execution
    /// without inheriting its error. No reviewer settles it, so it needs no claim, and a claim
    /// on it ends with it.
    pub(crate) async fn retire_human(
        &self,
        id: &crate::types::RequestId,
        code: crate::types::FailureCode,
        error: &'static str,
    ) -> Result<(), String> {
        let id = id.to_owned();
        self.connection
            .call(move |db| -> Result<(), Error> {
                let transaction =
                    db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let (request, execution) = waiting(&transaction, &id)?;
                let owner_id = request.id.clone();
                let at = crate::broker::now();
                draft::clear(&transaction, &owner_id)?;
                unclaim(&transaction, &owner_id)?;
                super::run_control::retire_request(&transaction, request, code, error, at)?;
                let _ = close_human_owner_execution(
                    &transaction,
                    &execution.id,
                    &owner_id,
                    Some(code),
                    error,
                    at,
                )?;
                transaction.commit()?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())
    }

    pub(crate) async fn settle_human(
        &self,
        request: &Request,
        reviewer: &crate::types::ReviewerId,
    ) -> Result<Request, String> {
        self.settle_human_if_draft(request, reviewer, None).await
    }

    pub(crate) async fn settle_human_if_draft(
        &self,
        request: &Request,
        reviewer: &crate::types::ReviewerId,
        expected: Option<crate::review::Draft>,
    ) -> Result<Request, String> {
        let mut request = request.clone();
        let reviewer = reviewer.to_owned();
        let (request, wrote_history) = self
            .connection
            .call(move |db| -> Result<(Request, bool), Error> {
                let transaction =
                    db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let _ = repair_request_execution(&transaction, &request.id, crate::broker::now())?;
                let (current, mut execution) = waiting(&transaction, &request.id)?;
                claimant(&transaction, &current.id, &reviewer)?;
                let settled_at = crate::broker::now();
                let mut wrote_history = false;
                match request.state {
                    super::RequestState::Completed { result, .. } => {
                        let latest = draft::read(&transaction, &current.id, &reviewer)?;
                        if let Some(expected) = &expected
                            && !latest
                                .as_ref()
                                .unwrap_or(&crate::review::Draft::default())
                                .same_answer(expected)
                        {
                            return Err(Error::Invalid("The review's verdict or issues changed while submitting. Review the saved draft and submit again.".into()));
                        }
                        draft::clear(&transaction, &current.id)?;
                        request.state = super::RequestState::completed(result, settled_at);
                        request.blocked_reason = None;
                        execution.state =
                            request.state.clone().try_into().map_err(Error::Invalid)?;
                        execution.reviewer = Some(reviewer.clone());
                        execution.provenance.completed_at = request.completed_at();
                        request.provenance = Some(execution.provenance.clone());
                        wrote_history = executions::settle(&transaction, &execution, &request)?;
                        let followers = {
                            let mut statement = transaction.prepare(
                                "SELECT data FROM requests WHERE execution_id=? AND status IN ('WAITING_HUMAN','DEFERRED')",
                            )?;
                            statement
                                .query_map([&execution.id], |row| row.get::<_, String>(0))?
                                .filter_map(|row| match row {
                                    Ok(data) => super::unreadable::evidence("request", &data).map(Ok),
                                    Err(error) => Some(Err(Error::Sql(error))),
                                })
                                .collect::<Result<Vec<Request>, Error>>()?
                        };
                        for mut follower in followers {
                            receive(&mut follower, &execution, settled_at);
                            update_request(&transaction, &follower)?;
                        }
                        unclaim(&transaction, &current.id)?;
                    }
                    super::RequestState::Failed { error, code, .. } => {
                        // A local failure (for example fingerprint recheck on this repository)
                        // ends this owner and its execution without sharing the error with
                        // followers waiting in other Runs or worktrees.
                        draft::clear(&transaction, &current.id)?;
                        request.state =
                            super::RequestState::failed(error.clone(), code, settled_at);
                        request.blocked_reason = None;
                        update_request(&transaction, &request)?;
                        unclaim(&transaction, &current.id)?;
                        let _ = close_human_owner_execution(
                            &transaction,
                            &execution.id,
                            &current.id,
                            code,
                            &error,
                            settled_at,
                        )?;
                    }
                    _ => {
                        return Err(Error::Invalid(
                            "A Human submission needs a result or error.".into(),
                        ));
                    }
                }
                transaction.commit()?;
                Ok((request, wrote_history))
            })
            .await
            .map_err(|e| e.to_string())?;
        if wrote_history {
            self.note_history_grown();
        }
        Ok(request)
    }
}

/// Issuance and retirement share the write lock, including when the new request joins.
fn supersede_deferred(db: &rusqlite::Connection, request: &Request) -> Result<(), Error> {
    let deferred = {
        let mut statement = db.prepare("SELECT q.data,json_extract(e.data,'$.provenance.requestId'),e.id FROM requests q JOIN executions e ON e.id=q.execution_id JOIN runs r ON r.id=q.run_id WHERE e.status='WAITING_HUMAN' AND q.status='DEFERRED' AND q.eval_id=?1 AND r.repo=(SELECT repo FROM runs WHERE id=?2) AND json_extract(q.data,'$.key') IS NOT ?3 AND q.id<>?4")?;
        statement
            .query_map(
                params![request.eval_id, request.run_id, request.key, request.id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, crate::types::RequestId>(1)?,
                        row.get::<_, crate::types::ExecutionId>(2)?,
                    ))
                },
            )?
            .collect::<Result<Vec<_>, _>>()?
    };
    let code = crate::types::FailureCode::Superseded;
    let error = "Superseded by a newer Human request for this eval in this working tree.";
    let at = crate::broker::now();
    let mut owned = Vec::new();
    // Retire all superseded requests in this repository first so closing an owned execution
    // only re-homes surviving followers from other repositories.
    for (data, original, execution) in deferred {
        let Some(superseded) = super::unreadable::evidence::<Request>("request", &data) else {
            continue;
        };
        let is_owner = superseded.id == original;
        unclaim(db, &superseded.id)?;
        super::run_control::retire_request(db, superseded, code, error, at)?;
        if is_owner {
            owned.push((execution, original));
        }
    }
    for (execution, original) in owned {
        let _ = close_human_owner_execution(db, &execution, &original, Some(code), error, at)?;
    }
    Ok(())
}

/// A completed record for the key settles a local Human wait, as a submission settles
/// followers; the never-reviewed waiting execution becomes ERROR (SUPERSEDED).
pub(super) fn settle_waiting(db: &rusqlite::Connection, entry: &Execution) -> Result<(), Error> {
    let waiting: Option<String> = db
        .query_row(
            "SELECT data FROM executions WHERE key=? AND status='WAITING_HUMAN'",
            [&entry.key],
            |row| row.get(0),
        )
        .optional()?;
    let Some(waiting) = waiting else {
        return Ok(());
    };
    let Some(mut execution) = super::unreadable::evidence::<Execution>("execution", &waiting)
    else {
        return Ok(());
    };
    let now = crate::broker::now();
    execution.state = super::ExecutionState::Failed {
        error: format!(
            "Superseded by the completed result {} for this key.",
            entry.id
        ),
        code: Some(crate::types::FailureCode::Superseded),
        at: now,
    };
    execution.provenance.completed_at = Some(now);
    db.execute(
        "UPDATE executions SET status='ERROR',data=? WHERE id=? AND status='WAITING_HUMAN'",
        params![serde_json::to_string(&execution)?, execution.id],
    )?;
    let followers = {
        let mut statement = db
            .prepare("SELECT data FROM requests WHERE execution_id=? AND status IN ('WAITING_HUMAN','DEFERRED')")?;
        statement
            .query_map([&execution.id], |row| row.get::<_, String>(0))?
            .filter_map(|row| match row {
                Ok(data) => super::unreadable::evidence("request", &data).map(Ok),
                Err(error) => Some(Err(Error::Sql(error))),
            })
            .collect::<Result<Vec<Request>, Error>>()?
    };
    for mut follower in followers {
        receive(&mut follower, entry, now);
        update_request(db, &follower)?;
        unclaim(db, &follower.id)?;
    }
    Ok(())
}

fn receive(request: &mut Request, execution: &Execution, now: crate::types::Timestamp) {
    crate::cache::reuse(request, execution, now);
}

/// Whether the owning request of a `WAITING_HUMAN` execution is itself still waiting.
pub(super) fn owner_is_waiting(
    db: &rusqlite::Connection,
    owner_id: &RequestId,
) -> Result<bool, Error> {
    let status: Option<RequestStatus> = db
        .query_row(
            "SELECT status FROM requests WHERE id=?",
            [owner_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(status.is_some_and(RequestStatus::is_human_wait))
}

struct Follower {
    request: Request,
    repo: PathBuf,
    run_dir: Option<PathBuf>,
}

fn load_followers(
    db: &rusqlite::Connection,
    execution_id: &ExecutionId,
    exclude_request: Option<&RequestId>,
) -> Result<Vec<Follower>, Error> {
    let mut statement = db.prepare(
        "SELECT q.data,r.repo,json_extract(r.data,'$.stateDir') FROM requests q JOIN runs r ON r.id=q.run_id WHERE q.execution_id=?1 AND q.status IN ('WAITING_HUMAN','DEFERRED') AND (?2 IS NULL OR q.id<>?2)",
    )?;
    let rows = statement
        .query_map(params![execution_id, exclude_request], |row| {
            Ok((
                row.get::<_, String>(0)?,
                super::path_column(row, 1)?,
                match row.get_ref(2)? {
                    rusqlite::types::ValueRef::Null => None,
                    _ => Some(super::path_column(row, 2)?),
                },
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut followers = Vec::with_capacity(rows.len());
    for (data, repo, state_dir) in rows {
        let Some(request) = super::unreadable::evidence::<Request>("request", &data) else {
            continue;
        };
        let run_dir = state_dir.map(|state| state.join("runs").join(request.run_id.as_str()));
        followers.push(Follower {
            request,
            repo,
            run_dir,
        });
    }
    Ok(followers)
}

enum ActiveSlot {
    /// Free to insert a new `WAITING_HUMAN` execution for `(key, profile_identity)`.
    Free,
    /// A live `WAITING_HUMAN` execution already holds `(key, profile_identity)`.
    LiveWaiting(ExecutionId),
    /// A live `RUNNING` execution currently holds `(key, profile_identity)`.
    LiveRunning,
}

/// Inspect `(key, profile_identity)` before inserting a new `WAITING_HUMAN` execution so
/// `active_key` never hits a `UNIQUE constraint failed` error: repair stale/unreadable
/// `WAITING_HUMAN` rows and retire dead-owner `RUNNING` rows first.
fn prepare_active_slot(
    db: &rusqlite::Connection,
    key: Option<&ReuseKey>,
    profile_identity: Option<&executions::ProfileIdentity>,
    at: crate::types::Timestamp,
) -> Result<ActiveSlot, Error> {
    let Some(key) = key else {
        return Ok(ActiveSlot::Free);
    };
    let row: Option<(ExecutionId, ExecutionStatus, i64, i64, String)> = db
        .query_row(
            "SELECT id,status,owner_pid,owner_start_time,data FROM executions WHERE key=?1 AND (?2 IS NULL OR profile_identity=?2) AND status IN ('RUNNING','WAITING_HUMAN')",
            params![key, profile_identity],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .optional()?;
    let Some((id, status, pid, start_time, data)) = row else {
        return Ok(ActiveSlot::Free);
    };
    match status {
        ExecutionStatus::WaitingHuman => {
            if let Some(execution) = super::unreadable::evidence::<Execution>("execution", &data)
                && owner_is_waiting(db, &execution.provenance.request_id)?
            {
                return Ok(ActiveSlot::LiveWaiting(id));
            }
            // Stale or unreadable `WAITING_HUMAN` row occupying the unique key: close it so
            // `active_key` is free without recursing into `rehome_waiting_followers`.
            db.execute(
                "UPDATE executions SET status='ERROR',backend=NULL,completed_at=NULL,bytes=NULL,last_used=NULL WHERE id=? AND status='WAITING_HUMAN'",
                [&id],
            )?;
            Ok(ActiveSlot::Free)
        }
        ExecutionStatus::Running => {
            let alive = u32::try_from(pid)
                .ok()
                .and_then(std::num::NonZeroU32::new)
                .map(|pid| crate::process::ChildIdentity {
                    pid: pid.into(),
                    start_time: start_time as u64,
                })
                .map(|owner| crate::process::is_alive(Some(owner)))
                .transpose()
                .map_err(|error| Error::Invalid(error.to_string()))?
                .unwrap_or(false);
            if alive {
                Ok(ActiveSlot::LiveRunning)
            } else {
                executions::owner_died(db, &id, at)?;
                Ok(ActiveSlot::Free)
            }
        }
        _ => Ok(ActiveSlot::Free),
    }
}

/// If `request_id` is waiting on a `WAITING_HUMAN` execution whose owner already settled,
/// repair that execution before direct claim/release/submit operations inspect it.
fn repair_request_execution(
    db: &rusqlite::Connection,
    request_id: &RequestId,
    at: crate::types::Timestamp,
) -> Result<bool, Error> {
    let execution_id: Option<ExecutionId> = db
        .query_row(
            "SELECT execution_id FROM requests WHERE id=? AND status IN ('WAITING_HUMAN','DEFERRED') AND execution_id IS NOT NULL",
            [request_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let Some(execution_id) = execution_id else {
        return Ok(false);
    };
    repair_stale_human_execution(db, &execution_id, at)
}

fn recorded_definition(
    db: &rusqlite::Connection,
    owner_id: &RequestId,
) -> Result<Option<super::HumanDefinition>, Error> {
    let data: Option<String> = db
        .query_row("SELECT data FROM requests WHERE id=?", [owner_id], |row| {
            row.get(0)
        })
        .optional()?;
    Ok(data
        .as_deref()
        .and_then(|text| super::unreadable::evidence::<Request>("request", text))
        .and_then(|request| request.human_definition))
}

fn detach_unrecoverable(
    db: &rusqlite::Connection,
    followers: Vec<Follower>,
    reason: &str,
) -> Result<(), Error> {
    for mut follower in followers {
        unclaim(db, &follower.request.id)?;
        follower.request.execution_id = None;
        follower.request.provenance = None;
        follower.request.blocked_reason = Some(reason.into());
        follower.request.state =
            super::RequestState::pending(RequestStatus::Stale, None).expect("stale state");
        update_request(db, &follower.request)?;
    }
    Ok(())
}

/// Move waiting followers of a closed Human execution onto an existing live execution for the
/// same key, or promote the newest surviving follower to own a fresh `WAITING_HUMAN` execution.
/// Followers never inherit their failed owner's error.
fn rehome_waiting_followers(
    db: &rusqlite::Connection,
    closed: Option<&Execution>,
    profile_identity: Option<&executions::ProfileIdentity>,
    owner_id: Option<&RequestId>,
    followers: Vec<Follower>,
    at: crate::types::Timestamp,
) -> Result<(), Error> {
    if followers.is_empty() {
        return Ok(());
    }
    let mut surviving = Vec::with_capacity(followers.len());
    for follower in followers {
        if matches!(
            crate::platform::paths::target_exists(&follower.repo),
            Ok(false)
        ) {
            unclaim(db, &follower.request.id)?;
            super::run_control::retire_request(
                db,
                follower.request,
                FailureCode::RepositoryRemoved,
                "Its Run's repository folder no longer exists.",
                at,
            )?;
        } else {
            surviving.push(follower);
        }
    }
    if surviving.is_empty() {
        return Ok(());
    }
    let key = closed
        .and_then(|execution| execution.key.as_ref())
        .or_else(|| surviving.first().and_then(|f| f.request.key.as_ref()));
    let owned_profile = if profile_identity.is_some() {
        None
    } else {
        let profile = closed
            .map(|execution| &execution.profile)
            .unwrap_or(&surviving[0].request.profile);
        Some(executions::ProfileIdentity::of(profile)?)
    };
    let effective_profile = profile_identity.or(owned_profile.as_ref());
    match prepare_active_slot(db, key, effective_profile, at)? {
        ActiveSlot::LiveWaiting(live_id) => {
            for mut follower in surviving {
                unclaim(db, &follower.request.id)?;
                follower.request.execution_id = Some(live_id.clone());
                follower.request.provenance = None;
                follower.request.blocked_reason =
                    Some("Waiting for the active Human execution of this reuse key.".into());
                update_request(db, &follower.request)?;
            }
            return Ok(());
        }
        ActiveSlot::LiveRunning => {
            return detach_unrecoverable(
                db,
                surviving,
                "Another execution for this reuse key is already running; verify again to re-attach.",
            );
        }
        ActiveSlot::Free => {}
    }
    let Some(closed) = closed else {
        return detach_unrecoverable(
            db,
            surviving,
            "Previous Human sign-off execution is unavailable; verify again to re-ask.",
        );
    };
    let owner_definition = owner_id.and_then(|id| recorded_definition(db, id).ok().flatten());
    // Choose the newest surviving follower that can legally take over a Human definition whose
    // recorded eval ID matches its own (different eval IDs can share one eval_def_hash).
    let candidate = surviving
        .iter()
        .enumerate()
        .filter_map(|(index, follower)| {
            let def = follower.request.human_definition.clone().or_else(|| {
                owner_definition.clone().filter(|definition| {
                    definition.eval.id == Field::Value(follower.request.eval_id.clone())
                })
            })?;
            Some((index, def))
        })
        .max_by(|(a_idx, _), (b_idx, _)| {
            let a = &surviving[*a_idx].request;
            let b = &surviving[*b_idx].request;
            (a.created_at, &a.id).cmp(&(b.created_at, &b.id))
        });
    let Some((heir_index, mut definition)) = candidate else {
        return detach_unrecoverable(
            db,
            surviving,
            "Previous Human sign-off owner ended without a compatible definition; verify again to re-ask.",
        );
    };
    let mut heir = surviving.swap_remove(heir_index);
    unclaim(db, &heir.request.id)?;
    definition.repo = Field::Value(heir.repo.clone());
    let new_id: ExecutionId = format!(
        "execution-{}-{}",
        heir.request.id,
        crate::agent::uuid().map_err(Error::Invalid)?
    )
    .parse()
    .map_err(Error::Invalid)?;
    let owner_identity = closed
        .owner
        .or_else(|| crate::process::child_identity(std::process::id()).ok());
    let provenance = super::Provenance {
        repo_path: heir.repo.clone(),
        run_id: heir.request.run_id.clone(),
        request_id: heir.request.id.clone(),
        eval_id: heir.request.eval_id.clone(),
        eval_def_hash: heir.request.eval_def_hash.clone(),
        completed_at: None,
        execution_paths: Default::default(),
    };
    let fresh = Execution {
        state: super::ExecutionState::WaitingHuman,
        id: new_id.clone(),
        key: closed.key.clone(),
        fingerprint: closed.fingerprint.clone(),
        fingerprints: closed.fingerprints.clone(),
        artifact_kinds: closed.artifact_kinds.clone(),
        eval_def_hash: closed.eval_def_hash.clone(),
        owner: owner_identity,
        profile: closed.profile.clone(),
        options: closed.options.clone(),
        usage: None,
        provenance: provenance.clone(),
        started_at: at,
        producer: closed.producer.clone(),
        reviewer: None,
        origin: None,
        manifest: closed.manifest.clone(),
    };
    let fresh_profile = fresh
        .key
        .as_ref()
        .map(|_| executions::ProfileIdentity::of(&fresh.profile))
        .transpose()?;
    db.execute(
        "INSERT INTO executions(id,key,eval_def_hash,status,owner_pid,owner_start_time,backend,profile_identity,data) VALUES (?,?,?,'WAITING_HUMAN',?,?,NULL,?,?)",
        params![
            fresh.id,
            fresh.key,
            fresh.eval_def_hash,
            fresh.owner_pid(),
            fresh.owner_start_time() as i64,
            fresh_profile,
            serde_json::to_string(&fresh)?
        ],
    )?;
    heir.request.execution_id = Some(new_id.clone());
    heir.request.human_definition = Some(definition);
    heir.request.provenance = Some(provenance);
    heir.request.run_dir = heir.request.run_dir.or(heir.run_dir);
    heir.request.blocked_reason = Some("Waiting for a Human claim and submission.".into());
    update_request(db, &heir.request)?;
    for mut follower in surviving {
        unclaim(db, &follower.request.id)?;
        follower.request.execution_id = Some(new_id.clone());
        follower.request.provenance = None;
        follower.request.blocked_reason =
            Some("Waiting for the active Human execution of this reuse key.".into());
        update_request(db, &follower.request)?;
    }
    Ok(())
}

/// Close a `WAITING_HUMAN` execution whose owning request ended in ERROR (or another non-waiting
/// state) without sharing that error with joined followers: any surviving followers move to a live
/// execution.
pub(super) fn close_human_owner_execution(
    db: &rusqlite::Connection,
    execution_id: &ExecutionId,
    owner_request_id: &RequestId,
    code: Option<FailureCode>,
    error: &str,
    at: crate::types::Timestamp,
) -> Result<bool, Error> {
    let row: Option<(ExecutionStatus, Option<String>, String)> = db
        .query_row(
            "SELECT status,profile_identity,data FROM executions WHERE id=?",
            [execution_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((ExecutionStatus::WaitingHuman, profile_identity, data)) = row else {
        return Ok(false);
    };
    unclaim(db, owner_request_id)?;
    let closed = super::unreadable::evidence::<Execution>("execution", &data);
    let updated_data = match &closed {
        Some(execution) => {
            let mut failed = execution.clone();
            failed.state = super::ExecutionState::Failed {
                error: error.to_owned(),
                code,
                at,
            };
            failed.provenance.completed_at = Some(at);
            Some(serde_json::to_string(&failed)?)
        }
        None => None,
    };
    let changed = match updated_data {
        Some(data) => db.execute(
            "UPDATE executions SET status='ERROR',backend=NULL,completed_at=NULL,bytes=NULL,last_used=NULL,data=?1 WHERE id=?2 AND status='WAITING_HUMAN'",
            params![data, execution_id],
        )?,
        None => db.execute(
            "UPDATE executions SET status='ERROR',backend=NULL,completed_at=NULL,bytes=NULL,last_used=NULL WHERE id=?1 AND status='WAITING_HUMAN'",
            [execution_id],
        )?,
    };
    if changed == 0 {
        return Ok(false);
    }
    let followers = load_followers(db, execution_id, Some(owner_request_id))?;
    let profile_identity = profile_identity.map(executions::ProfileIdentity::from_stored);
    rehome_waiting_followers(
        db,
        closed.as_ref(),
        profile_identity.as_ref(),
        Some(owner_request_id),
        followers,
        at,
    )?;
    Ok(true)
}

/// If a `WAITING_HUMAN` execution's owning request is already settled or missing, repair the
/// inconsistency: settle from a `GREEN`/`RED` owner, or close with an `ERROR`/missing owner and
/// move surviving waiting followers onto a live execution.
pub(super) fn repair_stale_human_execution(
    db: &rusqlite::Connection,
    execution_id: &ExecutionId,
    at: crate::types::Timestamp,
) -> Result<bool, Error> {
    let row: Option<(ExecutionStatus, String)> = db
        .query_row(
            "SELECT status,data FROM executions WHERE id=?",
            [execution_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((ExecutionStatus::WaitingHuman, data)) = row else {
        return Ok(false);
    };
    let Some(mut execution) = super::unreadable::evidence::<Execution>("execution", &data) else {
        db.execute(
            "UPDATE executions SET status='ERROR',backend=NULL WHERE id=? AND status='WAITING_HUMAN'",
            [execution_id],
        )?;
        let followers = load_followers(db, execution_id, None)?;
        detach_unrecoverable(
            db,
            followers,
            "Previous Human sign-off execution was unreadable; verify again to re-ask.",
        )?;
        return Ok(true);
    };
    let owner_id = execution.provenance.request_id.clone();
    let owner: Option<(RequestStatus, String)> = db
        .query_row(
            "SELECT status,data FROM requests WHERE id=?",
            [&owner_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match owner {
        Some((status, _)) if status.is_human_wait() => Ok(false),
        Some((RequestStatus::Green | RequestStatus::Red, owner_data)) => {
            if let Some(owner_request) =
                super::unreadable::evidence::<Request>("request", &owner_data)
                && let Some(result) = owner_request.result().cloned()
            {
                let settled_at = owner_request.completed_at().unwrap_or(at);
                execution.state = super::ExecutionState::Completed {
                    result,
                    at: settled_at,
                };
                execution.reviewer = execution.reviewer.or(owner_request.reviewer);
                execution.provenance.completed_at = Some(settled_at);
                let encoded = serde_json::to_string(&execution)?;
                let record = super::history::columns(&execution, encoded.len())?;
                let last_used = record.as_ref().and(execution.completed_at());
                let (completed_at, bytes) = record.unzip();
                db.execute(
                    "UPDATE executions SET key=?,status=?,completed_at=?,bytes=?,last_used=?,data=? WHERE id=? AND status='WAITING_HUMAN'",
                    params![
                        execution.key,
                        execution.status(),
                        completed_at,
                        bytes,
                        last_used,
                        encoded,
                        execution.id
                    ],
                )?;
                unclaim(db, &owner_id)?;
                let followers = load_followers(db, &execution.id, Some(&owner_id))?;
                for mut follower in followers {
                    receive(&mut follower.request, &execution, settled_at);
                    update_request(db, &follower.request)?;
                    unclaim(db, &follower.request.id)?;
                }
                return Ok(true);
            }
            close_human_owner_execution(
                db,
                &execution.id,
                &owner_id,
                None,
                "Owning Human request settled without a result.",
                at,
            )
        }
        Some((_, owner_data)) => {
            let decoded = super::unreadable::evidence::<Request>("request", &owner_data);
            let error = decoded
                .as_ref()
                .and_then(|request| request.error())
                .unwrap_or("Owning Human request ended before sign-off.")
                .to_owned();
            let code = decoded.as_ref().and_then(|request| request.error_code());
            close_human_owner_execution(db, &execution.id, &owner_id, code, &error, at)
        }
        None => close_human_owner_execution(
            db,
            &execution.id,
            &owner_id,
            None,
            "Owning Human request is missing.",
            at,
        ),
    }
}

/// Repair any stale `WAITING_HUMAN` execution matching `(key, profile)` or `waiting_for` inside an
/// active claim write transaction.
pub(super) fn repair_key_human_executions(
    db: &rusqlite::Connection,
    key: Option<&ReuseKey>,
    profile_identity: Option<&executions::ProfileIdentity>,
    waiting_for: Option<&ExecutionId>,
    at: crate::types::Timestamp,
) -> Result<bool, Error> {
    let mut ids = BTreeSet::new();
    if let Some(key) = key {
        let mut statement = db.prepare_cached(
            "SELECT id FROM executions WHERE key=?1 AND (?2 IS NULL OR profile_identity=?2) AND status='WAITING_HUMAN'",
        )?;
        let rows = statement
            .query_map(params![key, profile_identity], |row| {
                row.get::<_, ExecutionId>(0)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        ids.extend(rows);
    }
    if let Some(id) = waiting_for {
        ids.insert(id.clone());
    }
    let mut repaired = false;
    for id in ids {
        repaired |= repair_stale_human_execution(db, &id, at)?;
    }
    Ok(repaired)
}

/// Repair any existing state where a `WAITING_HUMAN` execution's owning request is already
/// settled or missing, or where a `WAITING_HUMAN`/`DEFERRED` request still points to a settled
/// execution. Performs only a read-only check when the database is consistent.
pub async fn repair_orphaned_human_signoffs(state: &Path) -> Result<bool, String> {
    let state = crate::workspace::canonical_target(state).map_err(|e| e.to_string())?;
    let Some(connection) = super::requests::open_read(&state).await? else {
        return Ok(false);
    };
    let result = connection
        .call(|db| -> Result<bool, Error> {
            super::wait_when_busy(db)?;
            let transaction = db.transaction()?;
            if !schema_initialized(&transaction)? {
                return Ok(false);
            }
            let stale_execution: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM executions e LEFT JOIN requests o ON o.id=CASE WHEN json_valid(e.data) THEN json_extract(e.data,'$.provenance.requestId') END WHERE e.status IN ('RUNNING','WAITING_HUMAN') AND e.status='WAITING_HUMAN' AND (NOT json_valid(e.data) OR o.id IS NULL OR o.status NOT IN ('WAITING_HUMAN','DEFERRED')))",
                [],
                |row| row.get(0),
            )?;
            let dangling_waiter = if stale_execution {
                true
            } else {
                transaction.query_row(
                    "SELECT EXISTS(SELECT 1 FROM requests q LEFT JOIN executions e ON e.id=q.execution_id WHERE q.status IN ('WAITING_HUMAN','DEFERRED') AND q.execution_id IS NOT NULL AND (e.id IS NULL OR e.status<>'WAITING_HUMAN'))",
                    [],
                    |row| row.get(0),
                )?
            };
            transaction.commit()?;
            Ok(stale_execution || dangling_waiter)
        })
        .await
        .map_err(|e| e.to_string());
    let needs_repair = super::connection::finish(connection, result).await?;
    if !needs_repair {
        return Ok(false);
    }
    let receipts = Receipts::open_state(&state).await?;
    let repaired = receipts.repair_orphaned_human_state().await;
    let closed = receipts.close().await;
    repaired.and_then(|changed| closed.map(|()| changed))
}

impl Receipts {
    async fn repair_orphaned_human_state(&self) -> Result<bool, String> {
        self.connection
            .call(|db| -> Result<bool, Error> {
                let transaction =
                    db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let at = crate::broker::now();
                let mut changed = false;
                let stale_executions: Vec<ExecutionId> = {
                    let mut statement = transaction.prepare(
                        "SELECT e.id FROM executions e LEFT JOIN requests o ON o.id=CASE WHEN json_valid(e.data) THEN json_extract(e.data,'$.provenance.requestId') END WHERE e.status IN ('RUNNING','WAITING_HUMAN') AND e.status='WAITING_HUMAN' AND (NOT json_valid(e.data) OR o.id IS NULL OR o.status NOT IN ('WAITING_HUMAN','DEFERRED'))",
                    )?;
                    statement
                        .query_map([], |row| row.get(0))?
                        .collect::<Result<Vec<_>, _>>()?
                };
                for id in stale_executions {
                    changed |= repair_stale_human_execution(&transaction, &id, at)?;
                }
                let dangling_ids: Vec<ExecutionId> = {
                    let mut statement = transaction.prepare(
                        "SELECT DISTINCT q.execution_id FROM requests q LEFT JOIN executions e ON e.id=q.execution_id WHERE q.status IN ('WAITING_HUMAN','DEFERRED') AND q.execution_id IS NOT NULL AND (e.id IS NULL OR e.status<>'WAITING_HUMAN')",
                    )?;
                    statement
                        .query_map([], |row| row.get(0))?
                        .collect::<Result<Vec<_>, _>>()?
                };
                for exec_id in dangling_ids {
                    let row: Option<(ExecutionStatus, Option<String>, String)> = transaction
                        .query_row(
                            "SELECT status,profile_identity,data FROM executions WHERE id=?",
                            [&exec_id],
                            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                        )
                        .optional()?;
                    let followers = load_followers(&transaction, &exec_id, None)?;
                    if followers.is_empty() {
                        continue;
                    }
                    changed = true;
                    match row {
                        Some((ExecutionStatus::Green | ExecutionStatus::Red, _, data)) => {
                            if let Some(execution) =
                                super::unreadable::evidence::<Execution>("execution", &data)
                            {
                                let settled_at = execution.completed_at().unwrap_or(at);
                                for mut follower in followers {
                                    receive(&mut follower.request, &execution, settled_at);
                                    update_request(&transaction, &follower.request)?;
                                    unclaim(&transaction, &follower.request.id)?;
                                }
                            } else {
                                detach_unrecoverable(
                                    &transaction,
                                    followers,
                                    "Previous Human sign-off execution was unreadable; verify again to re-ask.",
                                )?;
                            }
                        }
                        Some((ExecutionStatus::Running, _, _)) => {
                            // A RUNNING execution is still transitioning (or held by another
                            // Run); never insert a conflicting WAITING_HUMAN row over it.
                            detach_unrecoverable(
                                &transaction,
                                followers,
                                "Previous Human sign-off execution is no longer waiting; verify again to re-attach.",
                            )?;
                        }
                        Some((_, profile_identity, data)) => {
                            let closed =
                                super::unreadable::evidence::<Execution>("execution", &data);
                            let owner_id = closed
                                .as_ref()
                                .map(|execution| execution.provenance.request_id.clone());
                            let profile_identity =
                                profile_identity.map(executions::ProfileIdentity::from_stored);
                            rehome_waiting_followers(
                                &transaction,
                                closed.as_ref(),
                                profile_identity.as_ref(),
                                owner_id.as_ref(),
                                followers,
                                at,
                            )?;
                        }
                        None => {
                            detach_unrecoverable(
                                &transaction,
                                followers,
                                "Previous Human sign-off execution is missing; verify again to re-ask.",
                            )?;
                        }
                    }
                }
                transaction.commit()?;
                Ok(changed)
            })
            .await
            .map_err(|e| e.to_string())
    }
}
