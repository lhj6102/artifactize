//! Ordered additive upgrades. The opening write transaction owns version and schema together.
use super::receipts::Error;
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};
use std::path::Path;

/// Schema 6 is the first supported additive-upgrade baseline, not a converter for older layouts.
pub(super) const FIRST_VERSION: u32 = 6;
/// State schema 11 added private review drafts.
pub(super) const WORKSPACES: &str = "CREATE TABLE review_drafts(
    request_id TEXT NOT NULL REFERENCES requests(id) ON DELETE CASCADE,
    reviewer TEXT NOT NULL,
    data TEXT NOT NULL,
    PRIMARY KEY(request_id,reviewer)
);";

/// The implicit rowid of this index is the attempt's sequence. Adding an index on
/// existing columns needs no schema version change; older readers can still use the state.
pub(super) const REQUEST_LIST_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS request_attempt_repo ON request_attempts(repo)";

/// Additive indexes that eliminate full-table scans on repository attempt listing, active
/// executions, reuse history collection, and open-Run lookups without changing the state
/// schema version. Each entry is applied in its own short `IMMEDIATE` transaction with a
/// `PASSIVE` WAL checkpoint so upgrading a large database stays incremental.
pub(super) const ADDITIVE_INDEXES: [(&str, &str); 4] = [
    ("request_attempt_repo", REQUEST_LIST_INDEX),
    (
        "active_execution_owner",
        "CREATE INDEX IF NOT EXISTS active_execution_owner ON executions(owner_pid, owner_start_time) WHERE status IN ('RUNNING','WAITING_HUMAN')",
    ),
    (
        "reuse_history",
        "CREATE INDEX IF NOT EXISTS reuse_history ON executions(completed_at) WHERE completed_at IS NOT NULL AND status IN ('GREEN','RED') AND key IS NOT NULL",
    ),
    (
        "open_runs",
        "CREATE INDEX IF NOT EXISTS open_runs ON runs(id) WHERE status IN ('RUNNING','WAITING_HUMAN')",
    ),
];

/// Names of the additive indexes ensured on every writable open so already-initialized
/// databases can take a read-only fast path without acquiring a write lock.
pub(super) const ADDITIVE_INDEX_NAMES: [&str; 4] = [
    ADDITIVE_INDEXES[0].0,
    ADDITIVE_INDEXES[1].0,
    ADDITIVE_INDEXES[2].0,
    ADDITIVE_INDEXES[3].0,
];

/// Install the index on first repository-scoped listing of state written by an older build.
/// The read connection has not started its snapshot, and is not used for this write.
pub(super) fn ensure_request_list_index(read: &Connection, state: &Path) -> Result<(), Error> {
    let needs_index: bool = read.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='request_attempts')
            AND NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='index' AND name='request_attempt_repo')",
        [],
        |row| row.get(0),
    )?;
    if needs_index {
        let write = Connection::open_with_flags(
            state.join(super::DATABASE),
            OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?;
        super::wait_when_busy(&write)?;
        write.execute_batch(REQUEST_LIST_INDEX)?;
    }
    Ok(())
}

pub(super) fn apply(transaction: &Transaction<'_>) -> Result<(), Error> {
    let mut version: u32 =
        transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version == 0 || version == super::STATE_SCHEMA_VERSION {
        return Ok(());
    }
    if !(FIRST_VERSION..=super::STATE_SCHEMA_VERSION).contains(&version) {
        return Err(Error::Invalid(super::schema_error(version)));
    }
    while version < super::STATE_SCHEMA_VERSION {
        match version {
            FIRST_VERSION => {
                transaction.execute_batch("ALTER TABLE runs ADD COLUMN request_key TEXT;
                    CREATE UNIQUE INDEX run_request_key ON runs(repo,request_key) WHERE request_key IS NOT NULL;")?;
                version += 1;
            }
            7 => {
                transaction.execute_batch("ALTER TABLE executions ADD COLUMN profile_identity TEXT;
                    UPDATE executions SET profile_identity=json_extract(data,'$.profile') WHERE key IS NOT NULL AND json_valid(data);
                    DROP INDEX active_key;
                    CREATE UNIQUE INDEX active_key ON executions(key,profile_identity) WHERE key IS NOT NULL AND status IN ('RUNNING','WAITING_HUMAN');")?;
                version += 1;
            }
            8 => {
                // Definitions move to their own row; a record that does not read keeps its text.
                transaction.execute_batch("CREATE TABLE run_definitions(run_id TEXT PRIMARY KEY REFERENCES runs(id), data TEXT NOT NULL);
                    INSERT INTO run_definitions(run_id,data) SELECT id,json_extract(data,'$.definitions') FROM runs WHERE json_valid(data) AND json_type(data,'$.definitions')='object';
                    UPDATE runs SET data=json_remove(data,'$.definitions') WHERE id IN (SELECT run_id FROM run_definitions);
                    ALTER TABLE runs ADD COLUMN revision INTEGER NOT NULL DEFAULT 0;
                    ALTER TABLE requests ADD COLUMN revision INTEGER NOT NULL DEFAULT 0;
                    ALTER TABLE executions ADD COLUMN revision INTEGER NOT NULL DEFAULT 0;")?;
                transaction.execute_batch(super::receipts::REVISIONS)?;
                version += 1;
            }
            9 => {
                // A Run that ended with only sign-offs left is YELLOW, no longer SIGNOFFS_PENDING.
                transaction.execute_batch("UPDATE runs SET data=json_set(data,'$.status','YELLOW') WHERE status='SIGNOFFS_PENDING' AND json_valid(data);
                    UPDATE runs SET status='YELLOW' WHERE status='SIGNOFFS_PENDING';")?;
                version += 1;
            }
            10 => {
                transaction.execute_batch(WORKSPACES)?;
                version += 1;
            }
            11 => {
                version += 1;
            }
            12 => {
                // Results are saved as `{ verdict, kind, issues }` from now on; earlier rows keep
                // their untagged form, which readers decode for history only.
                version += 1;
            }
            13 => {
                transaction.execute_batch(super::receipts::ATTEMPTS)?;
                transaction.execute_batch(super::receipts::BACKFILL_ATTEMPTS)?;
                super::executions::index_eval_history(transaction)?;
                version += 1;
            }
            14 => {
                transaction.execute_batch(super::receipts::SHARED_DEFINITIONS)?;
                share_definitions(transaction)?;
                version += 1;
            }
            version => return Err(Error::Invalid(super::schema_error(version))),
        }
        transaction.pragma_update(None, "user_version", version)?;
    }
    Ok(())
}

/// Save each Run's definitions once: its row keeps its own head and names a shared body. A
/// row whose text does not split keeps it whole, as an unreadable record stays readable as
/// text. One row is held at a time, however many Runs the state has.
fn share_definitions(transaction: &Transaction<'_>) -> Result<(), Error> {
    let runs = transaction
        .prepare("SELECT run_id FROM run_definitions WHERE body IS NULL")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut read = transaction.prepare("SELECT data FROM run_definitions WHERE run_id=?")?;
    let mut write =
        transaction.prepare("UPDATE run_definitions SET data=?,body=? WHERE run_id=?")?;
    for run in runs {
        let data: String = read.query_row([&run], |row| row.get(0))?;
        if let (head, Some(body)) = super::run_record::share(transaction, &data)? {
            write.execute(rusqlite::params![head.as_ref(), body.as_str(), run])?;
        }
    }
    Ok(())
}

/// Existing-state readers upgrade through the same write preflight without creating a database.
pub(super) fn open_existing(state: &Path) -> Result<(), String> {
    let upgrade = || -> Result<(), Error> {
        let mut db = Connection::open_with_flags(
            state.join(super::DATABASE),
            OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?;
        super::wait_when_busy(&db)?;
        let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        apply(&transaction)?;
        transaction.commit()?;
        Ok(())
    };
    upgrade().map_err(|error| format!("State upgrade requires write access: {error}"))
}
