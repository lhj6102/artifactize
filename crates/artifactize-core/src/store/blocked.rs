//! Withdraw blocked work and remove only its own execution from reuse history.
use rusqlite::{OptionalExtension, params};

use super::{
    Execution, Receipts, Request,
    receipts::{Error, update_request},
};

impl Receipts {
    /// Called after an owned machine task has acknowledged cancellation. Joined work
    /// belongs to its producer: withdrawing this request cannot stop another Run's task.
    pub(crate) async fn block_request(&self, request: &Request) -> Result<(), String> {
        let mut request = request.clone();
        self.connection.call(move |db| -> Result<(), Error> {
            let transaction = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let saved_execution: Option<crate::types::ExecutionId> = transaction
                .query_row("SELECT execution_id FROM requests WHERE id=?", [&request.id], |row| row.get(0))
                .optional()?
                .flatten();
            let execution_id = saved_execution.or_else(|| request.execution_id.clone());
            request.execution_id = execution_id.clone();
            update_request(&transaction, &request)?;
            transaction.execute("UPDATE requests SET claimed_by=NULL,claimed_at=NULL WHERE id=?", [&request.id])?;
            if let Some(id) = execution_id {
                let row: Option<(crate::types::ExecutionStatus, String)> = transaction
                    .query_row("SELECT status,data FROM executions WHERE id=?", [&id], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })
                    .optional()?;
                if let Some((status, data)) = row
                    && let Some(mut execution) = super::unreadable::evidence::<Execution>("execution", &data)
                    && execution.provenance.request_id == request.id
                {
                    let at = crate::broker::now();
                    let reason = "Execution withdrawn: dependency is RED or ERROR.";
                    if status == crate::types::ExecutionStatus::WaitingHuman {
                        let _ = super::human::close_human_owner_execution(
                            &transaction,
                            &id,
                            &request.id,
                            Some(crate::types::FailureCode::Cancelled),
                            reason,
                            at,
                        )?;
                    } else {
                        // Audit remains, but cancelled work cannot be reused or hold capacity.
                        execution.state = super::ExecutionState::Failed {
                            error: reason.into(),
                            code: Some(crate::types::FailureCode::Cancelled),
                            at,
                        };
                        execution.provenance.completed_at = execution.completed_at();
                        transaction.execute("UPDATE executions SET status='ERROR',backend=NULL,completed_at=NULL,bytes=NULL,last_used=NULL,data=? WHERE id=?", params![serde_json::to_string(&execution)?, id])?;
                    }
                }
            }
            transaction.commit()?;
            Ok(())
        }).await.map_err(|error| error.to_string())
    }
}
