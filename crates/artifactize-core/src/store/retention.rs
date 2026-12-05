//! Bounded retention of old terminal Runs in the state database.
//!
//! Retention never drops:
//! - reusable executions in key history (`completed_at IS NOT NULL`),
//! - open Runs (`RUNNING` / `WAITING_HUMAN`) or Runs with unsettled requests (`QUEUED`,
//!   `RUNNING`, `WAITING_HUMAN`, `DEFERRED`),
//! - the newest terminal Run of every checkout directory that still exists on disk,
//! - any execution still referenced by a retained request,
//! - any `definition_records` row still referenced by a retained Run's definitions.
//!
//! Expired Runs, unreferenced non-reusable executions, and orphaned `definition_records` are
//! removed in small `IMMEDIATE` write batches followed by bounded incremental vacuuming so
//! live verification work is never stalled.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use rusqlite::Connection;
use time::OffsetDateTime;

use crate::{
    limits::StateRetention,
    store::{
        Receipts,
        receipts::{Error, connection::INCREMENTAL_VACUUM_PAGES},
        run_record,
    },
    types::{ExecutionId, RunId, RunStatus, Sha256Digest, Timestamp},
};

/// Seconds in one 24-hour day for `maxAgeDays` cutoff math.
const SECONDS_PER_DAY: i64 = 24 * 60 * 60;
/// Maximum Runs deleted inside one IMMEDIATE write transaction.
const RUN_DELETE_BATCH: usize = 32;
/// Maximum unreferenced non-reusable executions or orphan definition records deleted per pass.
const ORPHAN_DELETE_BATCH: usize = 512;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Report {
    pub runs_removed: usize,
    pub executions_removed: usize,
    pub definition_records_removed: usize,
}

#[derive(Debug)]
struct SavedRun {
    id: RunId,
    repo: PathBuf,
    status: RunStatus,
    completed_at: Option<Timestamp>,
    has_unsettled: bool,
}

impl Receipts {
    /// Expire old terminal Runs beyond `policy` on this writer connection and reclaim free
    /// pages incrementally without holding long write locks.
    pub(crate) async fn collect_retention(&self, policy: StateRetention) -> Result<Report, String> {
        if !policy.enabled() {
            return Ok(Report::default());
        }
        let now = OffsetDateTime::now_utc();
        self.connection
            .call(move |db| collect_within(db, policy, now))
            .await
            .map_err(|e| e.to_string())
    }
}

pub(super) fn collect_within(
    db: &mut Connection,
    policy: StateRetention,
    now: OffsetDateTime,
) -> Result<Report, Error> {
    if !policy.enabled() {
        return Ok(Report::default());
    }
    // Phase 1: short read-only snapshot to gather terminal Run metadata.
    let runs = {
        let transaction = db.transaction()?;
        let mut statement = transaction.prepare(
            "SELECT r.id, r.repo, r.status,
                    CASE WHEN json_valid(r.data) THEN json_extract(r.data,'$.completedAt') END,
                    EXISTS(SELECT 1 FROM requests q WHERE q.run_id=r.id
                           AND q.status IN ('QUEUED','RUNNING','WAITING_HUMAN','DEFERRED'))
             FROM runs r
             ORDER BY r.rowid DESC",
        )?;
        let rows = statement
            .query_map([], |row| {
                let id: RunId = row.get(0)?;
                let repo = super::path_column(row, 1)?;
                let status: RunStatus = row.get(2)?;
                let completed: Option<String> = row.get(3)?;
                let completed_at = completed.and_then(|text| text.parse::<Timestamp>().ok());
                let has_unsettled: bool = row.get(4)?;
                Ok(SavedRun {
                    id,
                    repo,
                    status,
                    completed_at,
                    has_unsettled,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        transaction.commit()?;
        rows
    };

    // Phase 2: pure selection + filesystem check outside any DB transaction.
    let live_repos: BTreeSet<PathBuf> = runs
        .iter()
        .map(|run| &run.repo)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|repo| repo.is_dir())
        .cloned()
        .collect();
    let mut expired = expired_runs(&runs, &live_repos, policy, now);
    // Also protect the newest terminal Run for every `(repo, eval_id)` in live checkouts
    // so `status` never loses an eval's `"last"` attempt history after targeted verifies.
    if !expired.is_empty() && !live_repos.is_empty() {
        let protected = latest_eval_runs(db, &live_repos)?;
        expired.retain(|id| !protected.contains(id));
    }
    let mut report = Report::default();

    // Phase 3: delete expired Runs in small IMMEDIATE batches, re-verifying terminal safety.
    for batch in expired.chunks(RUN_DELETE_BATCH) {
        let transaction = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        {
            let mut still_safe = transaction.prepare_cached(
                "SELECT status IN ('GREEN','RED','ERROR','INCOMPLETE')
                        AND NOT EXISTS(SELECT 1 FROM requests q WHERE q.run_id=?1
                                       AND q.status IN ('QUEUED','RUNNING','WAITING_HUMAN','DEFERRED'))
                 FROM runs WHERE id=?1",
            )?;
            let mut delete_requests =
                transaction.prepare_cached("DELETE FROM requests WHERE run_id=?")?;
            let mut delete_defs =
                transaction.prepare_cached("DELETE FROM run_definitions WHERE run_id=?")?;
            let mut delete_run = transaction.prepare_cached("DELETE FROM runs WHERE id=?")?;
            for id in batch {
                let ok: bool = still_safe
                    .query_row([id], |row| row.get(0))
                    .unwrap_or(false);
                if !ok {
                    continue;
                }
                delete_requests.execute([id])?;
                delete_defs.execute([id])?;
                if delete_run.execute([id])? == 1 {
                    report.runs_removed += 1;
                }
            }
        }
        transaction.commit()?;
    }

    // Phase 4: remove non-reusable, inactive executions that no remaining request references.
    report.executions_removed = collect_orphan_executions(db)?;

    // Phase 5: remove definition_records no longer referenced by any retained run_definitions row
    // (only when Runs were actually removed, to avoid scanning bodies on idle no-op passes).
    if report.runs_removed > 0 {
        report.definition_records_removed = collect_orphan_definitions(db)?;
    }

    if report.runs_removed > 0
        || report.executions_removed > 0
        || report.definition_records_removed > 0
    {
        let _ = db.execute_batch(&format!(
            "PRAGMA incremental_vacuum({INCREMENTAL_VACUUM_PAGES});"
        ));
    }
    Ok(report)
}

/// Pure retention selection over Runs ordered newest-first.
fn expired_runs(
    runs: &[SavedRun],
    live_repos: &BTreeSet<PathBuf>,
    policy: StateRetention,
    now: OffsetDateTime,
) -> Vec<RunId> {
    let cutoff = now - time::Duration::seconds(policy.max_age_days() as i64 * SECONDS_PER_DAY);
    let mut kept_newest_for_repo: BTreeSet<&PathBuf> = BTreeSet::new();
    let mut kept_terminal: u64 = 0;
    let mut expired = Vec::new();
    for run in runs {
        let terminal = matches!(
            run.status,
            RunStatus::Green | RunStatus::Red | RunStatus::Error | RunStatus::Incomplete
        );
        if !terminal || run.has_unsettled {
            continue;
        }
        // Always retain the newest terminal Run for every checkout that still exists on disk.
        if live_repos.contains(&run.repo) && kept_newest_for_repo.insert(&run.repo) {
            kept_terminal += 1;
            continue;
        }
        let too_old = run
            .completed_at
            .is_some_and(|completed| completed.time() < cutoff);
        if kept_terminal >= policy.max_runs() || too_old {
            expired.push(run.id.clone());
        } else {
            kept_terminal += 1;
        }
    }
    expired
}

/// For each live checkout, find the newest terminal Run that recorded each `eval_id` so
/// per-eval `"last"` attempt history in `status` stays intact even when later targeted Runs
/// only verified a subset of evals.
fn latest_eval_runs(
    db: &mut Connection,
    live_repos: &BTreeSet<PathBuf>,
) -> Result<BTreeSet<RunId>, Error> {
    let transaction = db.transaction()?;
    let mut statement = transaction.prepare(
        "SELECT q.eval_id, r.id
         FROM requests q
         JOIN runs r ON r.id = q.run_id
         WHERE r.repo = ?1
           AND r.status IN ('GREEN','RED','ERROR','INCOMPLETE')
         ORDER BY
           CASE WHEN json_valid(r.data) THEN json_extract(r.data,'$.completedAt') END DESC,
           r.rowid DESC",
    )?;
    let mut protected = BTreeSet::new();
    for repo in live_repos {
        let repo_text = crate::platform::path_text(repo);
        let mut seen_evals = BTreeSet::<String>::new();
        let rows = statement.query_map([&repo_text], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, RunId>(1)?))
        })?;
        for row in rows {
            let (eval_id, run_id) = row?;
            if seen_evals.insert(eval_id) {
                protected.insert(run_id);
            }
        }
    }
    drop(statement);
    transaction.commit()?;
    Ok(protected)
}

fn collect_orphan_executions(db: &mut Connection) -> Result<usize, Error> {
    // Only consider executions already out of reuse history (`completed_at IS NULL`), not active,
    // and unreferenced by any remaining request row.
    let candidates = {
        let transaction = db.transaction()?;
        let mut statement = transaction.prepare(
            "SELECT e.id FROM executions e
             WHERE e.completed_at IS NULL
               AND e.status NOT IN ('RUNNING','WAITING_HUMAN')
               AND NOT EXISTS(SELECT 1 FROM requests q WHERE q.execution_id=e.id)
             LIMIT ?",
        )?;
        let rows = statement
            .query_map([ORPHAN_DELETE_BATCH as i64], |row| {
                row.get::<_, ExecutionId>(0)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        transaction.commit()?;
        rows
    };
    if candidates.is_empty() {
        return Ok(0);
    }
    let transaction = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut removed = 0;
    {
        let mut delete = transaction.prepare_cached(
            "DELETE FROM executions
             WHERE id=?1
               AND completed_at IS NULL
               AND status NOT IN ('RUNNING','WAITING_HUMAN')
               AND NOT EXISTS(SELECT 1 FROM requests q WHERE q.execution_id=executions.id)",
        )?;
        for id in &candidates {
            removed += delete.execute([id])?;
        }
    }
    transaction.commit()?;
    Ok(removed)
}

fn collect_orphan_definitions(db: &mut Connection) -> Result<usize, Error> {
    // Phase A (short read snapshot): collect all live hashes reachable from `run_definitions.body`.
    let (live, orphans) = {
        let transaction = db.transaction()?;
        let bodies: Vec<String> = {
            let mut statement = transaction
                .prepare("SELECT DISTINCT body FROM run_definitions WHERE body IS NOT NULL")?;
            statement
                .query_map([], |row| row.get(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        let mut live = BTreeSet::<String>::new();
        {
            let mut read_body =
                transaction.prepare("SELECT data FROM definition_records WHERE hash=?")?;
            for body_hash in &bodies {
                live.insert(body_hash.clone());
                let body_text: Option<String> =
                    read_body.query_row([body_hash], |row| row.get(0)).ok();
                if let Some(body_text) = body_text
                    && let Ok(referenced) = run_record::records::all_referenced(&body_text)
                {
                    for hash in referenced {
                        live.insert(Sha256Digest::as_str(&hash).to_owned());
                    }
                }
            }
        }
        let mut orphans = Vec::new();
        {
            let mut all_hashes = transaction.prepare("SELECT hash FROM definition_records")?;
            let rows = all_hashes.query_map([], |row| row.get::<_, String>(0))?;
            for row in rows {
                let hash = row?;
                if !live.contains(&hash) {
                    orphans.push(hash);
                    if orphans.len() >= ORPHAN_DELETE_BATCH {
                        break;
                    }
                }
            }
        }
        transaction.commit()?;
        (live, orphans)
    };
    if orphans.is_empty() {
        return Ok(0);
    }
    // Phase B (short IMMEDIATE write): re-check that no newly admitted Run referenced any
    // candidate between Phase A and this commit before deleting.
    let transaction = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let newly_referenced: BTreeMap<String, ()> = {
        let mut statement = transaction
            .prepare("SELECT DISTINCT body FROM run_definitions WHERE body IS NOT NULL")?;
        let mut extra = BTreeMap::new();
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut read_body =
            transaction.prepare("SELECT data FROM definition_records WHERE hash=?")?;
        for row in rows {
            let body_hash = row?;
            if live.contains(&body_hash) {
                continue;
            }
            extra.insert(body_hash.clone(), ());
            if let Ok(body_text) = read_body.query_row([&body_hash], |row| row.get::<_, String>(0))
                && let Ok(referenced) = run_record::records::all_referenced(&body_text)
            {
                for hash in referenced {
                    extra.insert(hash.as_str().to_owned(), ());
                }
            }
        }
        extra
    };
    let mut removed = 0;
    {
        let mut delete =
            transaction.prepare_cached("DELETE FROM definition_records WHERE hash=?")?;
        for hash in &orphans {
            if !newly_referenced.contains_key(hash) {
                removed += delete.execute([hash])?;
            }
        }
    }
    transaction.commit()?;
    Ok(removed)
}

#[cfg(test)]
#[path = "tests/retention.rs"]
mod tests;
