//! Receipt writes and the public receipt interfaces.
pub(super) mod connection;
mod latest;
mod wire;

#[cfg(any(test, feature = "test-support"))]
pub use connection::OwnedReceipts;
pub use connection::{
    DATABASE, EARLIER_STATE, Receipts, read_state_id, schema_error, state_schema,
};
pub(crate) use connection::{NotifyingConnection, check_existing_state, regular_files};
pub(super) use connection::{REVISIONS, SHARED_DEFINITIONS, check_files, schema_initialized};
pub(super) use latest::{ATTEMPTS, BACKFILL_ATTEMPTS};
pub use latest::{LastRequest, read_latest_requests};
pub(crate) use latest::{read_attempts, read_deferred};
use rusqlite::{OptionalExtension, params};
pub use wire::{QueueReason, Request, Run, RunView, StoppedBackend};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Invalid(String),
    /// A saved record that does not decode: the Run it belongs to cannot be opened.
    #[error("{0}")]
    Unreadable(super::Unreadable),
}

impl Receipts {
    pub async fn create_run(&self, run: &Run, requests: &[Request]) -> Result<(), String> {
        for request in requests {
            if request.run_id != run.id {
                return Err("Request belongs to another Run.".into());
            }
        }
        let run = run.clone();
        let requests = requests.to_vec();
        self.connection
            .call(move |db| -> Result<(), Error> {
                let transaction =
                    db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                super::run_record::insert(&transaction, &run)?;
                for (ordinal, request) in requests.iter().enumerate() {
                    transaction.execute(
                        "INSERT INTO requests(id,run_id,eval_id,ordinal,status,data) VALUES (?,?,?,?,?,?)",
                        params![
                            request.id,
                            run.id,
                            request.eval_id,
                            ordinal as i64,
                            request.status(),
                            serde_json::to_string(request)?
                        ],
                    )?;
                }
                transaction.commit()?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn save_request(&self, request: &Request) -> Result<(), String> {
        let request = request.clone();
        self.connection
            .call(move |db| -> Result<(), Error> {
                let transaction =
                    db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let prior_execution = saved_execution_id(&transaction, &request.id)?;
                update_request(&transaction, &request)?;
                close_owned_human_if_settled(
                    &transaction,
                    &request,
                    prior_execution.as_ref().or(request.execution_id.as_ref()),
                )?;
                transaction.commit()?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())
    }

    /// Persist a batch of requests in one IMMEDIATE write transaction instead of per-row commits.
    pub async fn save_requests(&self, requests: &[Request]) -> Result<(), String> {
        if requests.is_empty() {
            return Ok(());
        }
        let requests = requests.to_vec();
        self.connection
            .call(move |db| -> Result<(), Error> {
                let transaction =
                    db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let mut settled = Vec::new();
                // Update every request in the batch first so closing an owned WAITING_HUMAN
                // execution never promotes another request that is also settling in this batch.
                for request in &requests {
                    let prior_execution = saved_execution_id(&transaction, &request.id)?;
                    update_request(&transaction, request)?;
                    if !request.status().is_human_wait() {
                        settled.push((
                            request,
                            prior_execution.or_else(|| request.execution_id.clone()),
                        ));
                    }
                }
                for (request, execution_id) in settled {
                    close_owned_human_if_settled(&transaction, request, execution_id.as_ref())?;
                }
                transaction.commit()?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn save_run(&self, run: &Run) -> Result<(), String> {
        let run = run.clone();
        self.connection
            .call(move |db| -> Result<(), Error> {
                let transaction =
                    db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                super::run_control::save(&transaction, run)?;
                transaction.commit()?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn finish(&self, run: &Run, requests: &[Request]) -> Result<(), String> {
        let run = run.clone();
        let requests = requests.to_vec();
        self.connection
            .call(move |db| -> Result<(), Error> {
                let transaction =
                    db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let mut settled = Vec::new();
                for request in requests {
                    // A concurrent submission may already have settled this saved request.
                    if request.status().is_human_wait() {
                        continue;
                    }
                    let prior_execution = saved_execution_id(&transaction, &request.id)?;
                    let updated = transaction.execute("UPDATE requests SET status=?,data=?,execution_id=? WHERE id=? AND status NOT IN ('GREEN','RED','ERROR')", params![request.status(),serde_json::to_string(&request)?,request.execution_id,request.id])?;
                    if updated > 0 {
                        let execution_id = prior_execution.or_else(|| request.execution_id.clone());
                        settled.push((request, execution_id));
                    }
                }
                for (request, execution_id) in &settled {
                    close_owned_human_if_settled(&transaction, request, execution_id.as_ref())?;
                }
                super::run_control::save(&transaction, run)?;
                transaction.commit()?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())
    }
}

pub(super) fn update_request(db: &rusqlite::Connection, request: &Request) -> Result<(), Error> {
    if db.execute(
        "UPDATE requests SET status=?,data=?,execution_id=? WHERE id=?",
        params![
            request.status(),
            serde_json::to_string(request)?,
            request.execution_id,
            request.id
        ],
    )? != 1
    {
        return Err(Error::Invalid("Review request not found.".into()));
    }
    Ok(())
}

fn saved_execution_id(
    db: &rusqlite::Connection,
    request_id: &crate::types::RequestId,
) -> Result<Option<crate::types::ExecutionId>, Error> {
    Ok(db
        .query_row(
            "SELECT execution_id FROM requests WHERE id=?",
            [request_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten())
}

/// If a request transitioned out of waiting while still owning a `WAITING_HUMAN` execution,
/// close or repair that execution in the same transaction so no future request joins it.
fn close_owned_human_if_settled(
    db: &rusqlite::Connection,
    request: &Request,
    execution_id: Option<&crate::types::ExecutionId>,
) -> Result<(), Error> {
    if request.status().is_human_wait() {
        return Ok(());
    }
    let Some(execution_id) = execution_id else {
        return Ok(());
    };
    let row: Option<(crate::types::ExecutionStatus, Option<crate::types::RequestId>)> = db
        .query_row(
            "SELECT status,CASE WHEN json_valid(data) THEN json_extract(data,'$.provenance.requestId') END FROM executions WHERE id=?",
            [execution_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((crate::types::ExecutionStatus::WaitingHuman, Some(owner_id))) = row else {
        return Ok(());
    };
    if owner_id != request.id {
        return Ok(());
    }
    let at = request.completed_at().unwrap_or_else(crate::broker::now);
    if request.status() == crate::types::RequestStatus::Error {
        let _ = super::human::close_human_owner_execution(
            db,
            execution_id,
            &request.id,
            request.error_code(),
            request
                .error()
                .unwrap_or("Owning Human request ended in ERROR."),
            at,
        )?;
    } else {
        let _ = super::human::repair_stale_human_execution(db, execution_id, at)?;
    }
    Ok(())
}
