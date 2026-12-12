//! The key history: every completed GREEN/RED execution of a reuse key whose history columns
//! (`completed_at`, `bytes`, `last_used`) are set. The latest by local completion or cloud publication
//! time is the one reused; the cache GC and `cache rm` clear the columns and keep the execution.

use std::path::Path;

use rusqlite::{OpenFlags, params};
use serde::Serialize;
use tokio_rusqlite::Connection;

use super::{
    DATABASE, Execution,
    receipts::{Error, NotifyingConnection, schema_initialized},
};
use crate::types::ReuseKey;

/// Bound the history no checkout reuses now: records a newer one of the same eval and checkout
/// replaced, and the records of checkouts that are gone. Eviction preserves execution audit.
pub const MAX_ENTRIES: i64 = 10_000;
/// Bound those records' JSON payload bytes independently of the record-count ceiling.
pub const MAX_BYTES: i64 = 1024 * 1024 * 1024;
/// Refuse one oversized reusable record rather than letting it monopolize cache storage.
pub const MAX_ENTRY_BYTES: usize = 16 * 1024 * 1024;
/// Bound each eviction write batch so cache collection never holds the SQLite write lock
/// for long stretches while other operations are active.
const EVICT_BATCH: usize = 256;

/// A record of the key history, of executions `e`.
pub(super) const RECORD: &str =
    "e.completed_at IS NOT NULL AND e.status IN ('GREEN','RED') AND e.key IS NOT NULL";

/// The latest record of a key first: the newest reuse timestamp, then the most recently stored.
pub(super) const LATEST: &str = "e.completed_at DESC, e.rowid DESC";

/// One record of a key's history, or with `cache list` the latest record of each key.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub key: ReuseKey,
    pub eval_def_hash: crate::types::DefinitionHash,
    pub execution_id: crate::types::ExecutionId,
    pub verdict: crate::types::ExecutionStatus,
    #[serde(with = "crate::platform::path_serde")]
    pub repo_path: std::path::PathBuf,
    pub eval_id: crate::types::EvalId,
    /// The target Artifact's fingerprint.
    pub fingerprint: Option<crate::types::Fingerprint>,
    pub completed_at: Option<crate::types::Timestamp>,
    /// `user@host` of the machine that produced the result.
    pub producer: Option<crate::types::ProducerId>,
    /// The named profile a Run chose instead of the eval's own, on results saved before
    /// profiles chose their settings from the environment.
    pub variant: Option<crate::config::ProfileName>,
    /// The remote store URL of a mirrored record.
    pub origin: Option<crate::types::StoreUrl>,
    /// How many records the key holds.
    pub records: i64,
    pub bytes: i64,
    pub last_used: crate::types::Timestamp,
}

async fn open(state: &Path, writable: bool) -> Result<Option<NotifyingConnection>, String> {
    let state = crate::workspace::canonical_target(state).map_err(|e| e.to_string())?;
    super::receipts::check_files(&state)?;
    let path = state.join(DATABASE);
    if !path.try_exists().map_err(|e| e.to_string())? {
        return Ok(None);
    }
    let connection = Connection::open_with_flags(
        path,
        if writable {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        } else {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    let connection = NotifyingConnection::new(connection, &state);
    let initialized = connection
        .call(move |db| -> Result<bool, Error> {
            super::wait_when_busy(db)?;
            if writable {
                super::receipts::connection::configure_wal_writer(db)?;
                // Standalone cache removal is infrequent; prefer FULL durability before exit.
                db.pragma_update(None, "synchronous", "FULL")?;
            }
            let transaction = db.transaction()?;
            schema_initialized(&transaction)
        })
        .await
        .map_err(|e| e.to_string());
    match initialized {
        Ok(true) => Ok(Some(connection)),
        result => connection.finish(result.map(|_| None)).await,
    }
}

/// The latest record of every key, or with `history` every record, latest first per key.
pub async fn list(state: &Path, history: bool) -> Result<Vec<Entry>, String> {
    let Some(connection) = open(state, false).await? else {
        return Ok(Vec::new());
    };
    let result = connection
        .call(move |db| -> Result<_, Error> {
            let mut statement = db.prepare(&format!(
                "SELECT * FROM (SELECT e.key,e.eval_def_hash,e.id,e.status,NULL,json_extract(e.data,'$.provenance.evalId'),json_extract(e.data,'$.fingerprint'),json_extract(e.data,'$.completedAt'),json_extract(e.data,'$.origin.store'),count(*) OVER (PARTITION BY e.key),e.bytes,e.last_used,row_number() OVER (PARTITION BY e.key ORDER BY {LATEST}) AS rank,e.data FROM executions e WHERE {RECORD}) WHERE ?1 OR rank=1 ORDER BY 1,rank"
            ))?;
            Ok(statement
                .query_map([history], |row| {
                    let id: crate::types::ExecutionId = row.get(2)?;
                    let data: String = row.get(13)?;
                    let Some(execution) =
                        super::unreadable::evidence::<Execution>("execution", &data)
                    else {
                        return Ok(None);
                    };
                    Ok(Some(Entry {
                        key: row.get(0)?,
                        eval_def_hash: row.get(1)?,
                        execution_id: id,
                        verdict: row.get(3)?,
                        // The decoded record: its saved `/` text may spell a non-Unicode name.
                        repo_path: execution.provenance.repo_path,
                        eval_id: row.get(5)?,
                        fingerprint: row.get(6)?,
                        completed_at: row.get(7)?,
                        producer: execution.producer.map(|producer| producer.name),
                        variant: execution.options.variant,
                        origin: row.get(8)?,
                        records: row.get(9)?,
                        bytes: row.get(10)?,
                        last_used: row.get(11)?,
                    }))
                })?
                .filter_map(|row| row.transpose())
                .collect::<Result<_, _>>()?)
        })
        .await
        .map_err(|e| e.to_string());
    connection.finish(result).await
}

/// A key's records, latest first; without `history` only the latest.
pub async fn show(state: &Path, key: &str, history: bool) -> Result<Vec<Execution>, String> {
    let Some(connection) = open(state, false).await? else {
        return Ok(Vec::new());
    };
    let Ok(key) = key.parse::<ReuseKey>() else {
        return connection.finish(Ok(Vec::new())).await;
    };
    let result = connection
        .call(move |db| -> Result<_, Error> {
            let mut statement = db.prepare(&format!(
                "SELECT e.data FROM executions e WHERE e.key=? AND {RECORD} ORDER BY {LATEST} LIMIT ?"
            ))?;
            statement
                .query_map(params![key, if history { -1 } else { 1 }], |row| {
                    row.get::<_, String>(0)
                })?
                .filter_map(|row| match row {
                    Ok(data) => super::unreadable::evidence("execution", &data).map(Ok),
                    Err(error) => Some(Err(Error::Sql(error))),
                })
                .collect()
        })
        .await
        .map_err(|e| e.to_string());
    connection.finish(result).await
}

/// The latest locally produced record (never a mirror) of each key after `after`, in key order.
pub(crate) async fn local(
    state: &Path,
    after: Option<ReuseKey>,
    limit: usize,
) -> Result<Vec<(ReuseKey, Execution)>, String> {
    // Release each read snapshot before the caller contacts the team store.
    super::connection::read_existing(state, move |db| local_page(db, after.as_ref(), limit)).await
}

fn local_page(
    db: &rusqlite::Connection,
    after: Option<&ReuseKey>,
    limit: usize,
) -> Result<Vec<(ReuseKey, Execution)>, Error> {
    // Stream distinct keys forward through key_history. For each key, walk the same
    // index backward to its newest local record. Ranking the entire suffix and then
    // sorting it by key would repeat that work for every page of a push.
    let mut statement = db.prepare(&format!(
        "SELECT k.key, (
             SELECT e.data FROM executions e
             WHERE e.key=k.key AND {RECORD} AND json_extract(e.data,'$.origin') IS NULL
             ORDER BY {LATEST} LIMIT 1
         )
         FROM executions k
         WHERE k.key>? AND k.completed_at IS NOT NULL
         GROUP BY k.key ORDER BY k.key"
    ))?;
    let mut rows = statement.query([after.map_or("", ReuseKey::as_str)])?;
    let mut page = Vec::new();
    while page.len() < limit
        && let Some(row) = rows.next()?
    {
        // A mirror-only key must not use up a slot or end the push early.
        let Some(data) = row.get::<_, Option<String>>(1)? else {
            continue;
        };
        let key: ReuseKey = row.get(0)?;
        let execution: Execution = super::unreadable::decode("execution", key.as_str(), &data)
            .map_err(Error::Unreadable)?;
        if execution.key.as_ref() != Some(&key) {
            return Err(Error::Invalid(format!(
                "Cached execution {} does not have its indexed reuse key {key}.",
                execution.id
            )));
        }
        page.push((key, execution));
    }
    Ok(page)
}

/// Remove every record of an unused key from its history, preserving executions and Runs.
pub async fn remove(state: &Path, key: &str) -> Result<bool, String> {
    let Some(connection) = open(state, true).await? else {
        return Ok(false);
    };
    let Ok(key) = key.parse::<ReuseKey>() else {
        return connection.finish(Ok(false)).await;
    };
    let result = connection
        .call(move |db| -> Result<bool, Error> {
            let transaction =
                db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let in_use: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM executions WHERE key=?1 AND status IN ('RUNNING','WAITING_HUMAN')) OR EXISTS(SELECT 1 FROM requests q JOIN executions e ON e.id=q.execution_id WHERE e.key=?1 AND e.completed_at IS NOT NULL AND q.status IN ('QUEUED','RUNNING','WAITING_HUMAN'))",
                [&key],
                |row| row.get(0),
            )?;
            if in_use {
                return Err(Error::Invalid(format!(
                    "Key {key} is in use by an active execution or waiter."
                )));
            }
            let removed = transaction.execute(
                "UPDATE executions SET completed_at=NULL,bytes=NULL,last_used=NULL WHERE key=? AND completed_at IS NOT NULL",
                [&key],
            )?;
            transaction.commit()?;
            Ok(removed != 0)
        })
        .await
        .map_err(|e| e.to_string());
    connection.finish(result).await
}

/// The history columns of a completed record: its sortable reuse timestamp and size, or
/// `None` when it does not join its key's history (no key, no verdict, or over the entry
/// limit).
pub(super) fn columns(
    execution: &Execution,
    bytes: usize,
) -> Result<Option<(crate::types::Timestamp, i64)>, Error> {
    let (Some(_), Some(_), Some(reuse_at)) =
        (&execution.key, execution.verdict(), execution.reuse_at())
    else {
        return Ok(None);
    };
    if bytes > MAX_ENTRY_BYTES {
        return Ok(None);
    }
    Ok(Some((reuse_at, bytes as i64)))
}

/// Mark a reused record as used now.
pub(super) fn touch(
    db: &rusqlite::Connection,
    execution_id: &crate::types::ExecutionId,
    at: crate::types::Timestamp,
) -> Result<(), Error> {
    db.execute(
        "UPDATE executions SET last_used=? WHERE id=? AND completed_at IS NOT NULL",
        params![at, execution_id],
    )?;
    Ok(())
}

/// The caps [`collect`] keeps the history no checkout reuses now within.
#[derive(Debug, Clone, Copy)]
struct Caps {
    entries: i64,
    bytes: u64,
}

const CAPS: Caps = Caps {
    entries: MAX_ENTRIES,
    bytes: MAX_BYTES.unsigned_abs(),
};

/// Collect the key history once a Run has finished. The newest record of each eval in each
/// checkout that still exists is what that checkout's next verify reuses, so it stays whatever
/// the caps: one large project evicts neither another project's results nor its own. The
/// other records stay within [`MAX_ENTRIES`] and [`MAX_BYTES`], the least recently used
/// leaving first and Human sign-offs last. Records of a key with an active execution, and
/// records an in-flight request waits for, stay as well.
impl super::Receipts {
    /// Collect key history on this writer connection without opening a second connection or
    /// blocking the SQLite worker thread across filesystem checks or large write batches.
    /// Returns the execution IDs evicted from key history in this pass.
    pub(crate) async fn collect_history(&self) -> Result<Vec<crate::types::ExecutionId>, String> {
        let records = self
            .connection
            .call(read_history_records)
            .await
            .map_err(|e| e.to_string())?;
        let evicted = crate::task::blocking(move || {
            let present = live_checkouts(&records);
            eviction_candidates(&records, &present, CAPS)
                .into_iter()
                .map(|record| (record.id.clone(), record.last_used_raw.clone()))
                .collect::<Vec<_>>()
        })
        .await?;
        let mut removed = Vec::new();
        for batch in evicted.chunks(EVICT_BATCH) {
            let batch = batch.to_vec();
            let batch_removed = self
                .connection
                .call(move |db| evict_batch(db, &batch))
                .await
                .map_err(|e| e.to_string())?;
            removed.extend(batch_removed);
        }
        Ok(removed)
    }
}

/// A record as collection weighs it.
struct Record {
    id: crate::types::ExecutionId,
    checkout: Option<std::path::PathBuf>,
    /// The eval it reviewed; a saved id that no longer reads is no eval's latest record.
    eval: Option<crate::types::EvalId>,
    human: bool,
    /// The saved payload size; a count that is no size, such as a negative one, is none.
    bytes: Option<u64>,
    last_used: crate::types::Timestamp,
    /// Exact SQLite TEXT spelling of `last_used` for TOCTOU-safe compare-and-evict.
    last_used_raw: String,
    held: bool,
}

fn read_history_records(db: &mut rusqlite::Connection) -> Result<Vec<Record>, Error> {
    let transaction = db.transaction()?;
    // Gather active keys and held execution IDs upfront rather than running per-row EXISTS
    // subqueries across tens of thousands of cached history rows.
    let active_keys: std::collections::HashSet<String> = {
        let mut statement = transaction.prepare(
            "SELECT DISTINCT key FROM executions WHERE status IN ('RUNNING','WAITING_HUMAN') AND key IS NOT NULL",
        )?;
        statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<std::collections::HashSet<_>, _>>()?
    };
    let held_executions: std::collections::HashSet<String> = {
        let mut statement = transaction.prepare(
            "SELECT DISTINCT execution_id FROM requests WHERE status IN ('QUEUED','RUNNING','WAITING_HUMAN') AND execution_id IS NOT NULL",
        )?;
        statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<std::collections::HashSet<_>, _>>()?
    };
    // Latest first: the first record seen of an eval in a checkout is the one it reuses.
    let records = transaction
        .prepare(&format!(
            "SELECT e.id,e.key,json_extract(e.data,'$.provenance.repoPath'),json_extract(e.data,'$.provenance.evalId'),
             coalesce(json_extract(e.data,'$.profile.kind')='human',0),e.bytes,e.last_used
             FROM executions e WHERE {RECORD} ORDER BY {LATEST}"
        ))?
        .query_map([], |row| {
            let id: crate::types::ExecutionId = row.get(0)?;
            let key: Option<String> = row.get(1)?;
            let last_used_raw: String = row.get(6)?;
            let last_used: crate::types::Timestamp = row.get(6)?;
            let held = key.as_deref().is_some_and(|key| active_keys.contains(key))
                || held_executions.contains(id.as_str());
            Ok(Record {
                id,
                // Saved paths are `/` text with a reversible spelling of non-Unicode names; one
                // that does not decode names no checkout.
                checkout: row
                    .get::<_, Option<String>>(2)?
                    .and_then(|text| artifactize_tools::files::path_from_text(&text).ok()),
                eval: row
                    .get::<_, Option<String>>(3)?
                    .and_then(|eval| eval.parse().ok()),
                human: row.get(4)?,
                bytes: u64::try_from(row.get::<_, i64>(5)?).ok(),
                last_used,
                last_used_raw,
                held,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    transaction.commit()?;
    Ok(records)
}

fn live_checkouts(records: &[Record]) -> std::collections::BTreeSet<&Path> {
    records
        .iter()
        .filter_map(|record| record.checkout.as_deref())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .filter(|checkout| checkout.is_dir())
        .collect()
}

fn evict_batch(
    db: &mut rusqlite::Connection,
    batch: &[(crate::types::ExecutionId, String)],
) -> Result<Vec<crate::types::ExecutionId>, Error> {
    let mut removed = Vec::new();
    let transaction = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    {
        // Execution and receipt rows stay; only their place in the history goes. Checking
        // `last_used = ?2` prevents evicting an entry that another Run just reused between
        // Phase 1 and this commit.
        let mut evict = transaction.prepare_cached(
            "UPDATE executions SET completed_at=NULL,bytes=NULL,last_used=NULL
             WHERE id=?1 AND completed_at IS NOT NULL AND last_used=?2
               AND NOT EXISTS(SELECT 1 FROM executions a WHERE a.key=executions.key AND a.status IN ('RUNNING','WAITING_HUMAN'))
               AND NOT EXISTS(SELECT 1 FROM requests q WHERE q.execution_id=executions.id AND q.status IN ('QUEUED','RUNNING','WAITING_HUMAN'))",
        )?;
        for (id, last_used_raw) in batch {
            if evict.execute(params![id, last_used_raw])? == 1 {
                removed.push(id.clone());
            }
        }
    }
    transaction.commit()?;
    Ok(removed)
}

#[cfg(test)]
fn collect_within(db: &mut rusqlite::Connection, caps: Caps) -> Result<(), Error> {
    let records = read_history_records(db)?;
    let present = live_checkouts(&records);
    let evicted: Vec<_> = eviction_candidates(&records, &present, caps)
        .into_iter()
        .map(|record| (record.id.clone(), record.last_used_raw.clone()))
        .collect();
    for batch in evicted.chunks(EVICT_BATCH) {
        evict_batch(db, batch)?;
    }
    Ok(())
}

fn eviction_candidates<'a>(
    records: &'a [Record],
    present: &std::collections::BTreeSet<&Path>,
    caps: Caps,
) -> Vec<&'a Record> {
    let mut reused = std::collections::BTreeSet::new();
    let mut history = Vec::new();
    let mut evicted = Vec::new();
    for record in records {
        let newest = match (&record.checkout, &record.eval) {
            (Some(checkout), Some(eval)) => {
                reused.insert((checkout, eval)) && present.contains(checkout.as_path())
            }
            _ => false,
        };
        if record.held {
            continue;
        }
        // An oversized record leaves, and so does one whose saved size does not read.
        match record.bytes {
            Some(bytes) if bytes <= MAX_ENTRY_BYTES as u64 => {
                if !newest {
                    history.push((record, bytes));
                }
            }
            _ => evicted.push(record),
        }
    }
    // Human sign-offs leave last; among the rest the least recently used leave first.
    history.sort_by(|(a, _), (b, _)| {
        b.human
            .cmp(&a.human)
            .then_with(|| b.last_used.cmp(&a.last_used))
    });
    let (mut entries, mut bytes) = (0, 0_u64);
    for (record, size) in history {
        match bytes.checked_add(size) {
            Some(total) if entries < caps.entries && total <= caps.bytes => {
                entries += 1;
                bytes = total;
            }
            _ => evicted.push(record),
        }
    }
    evicted
}

#[cfg(test)]
mod tests;
