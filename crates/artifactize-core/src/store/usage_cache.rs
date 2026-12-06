//! Derived per-Run Agent eval usage cache in `state.sqlite` so `Settings › Usage` never
//! rescans gigabytes of saved `requests` and `executions` after a Run has finished.
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use serde::Deserialize;
use time::Date;

use super::{DATABASE, Provenance, receipts::Error, wait_when_busy};
use crate::{
    config::{ProfileKind, StoredProfile},
    llm::Attempt,
    monitor::live::Label,
    platform,
    query::usage::{RunSpent, spent_tokens},
    repository::Identity,
    types::{ExecutionId, RequestId, RunId, RunStatus, Timestamp},
    workspace::{canonical_target, outside_workspace, outside_workspaces},
};

/// Additive cache table storing summarized Agent eval spending per terminal Run.
const USAGE_CACHE_DDL: &str = "CREATE TABLE IF NOT EXISTS run_eval_usage(
    run_id TEXT PRIMARY KEY REFERENCES runs(id) ON DELETE CASCADE,
    created_at TEXT NOT NULL,
    repo_path TEXT NOT NULL,
    repository TEXT NOT NULL,
    executed_agent INTEGER NOT NULL,
    tokens INTEGER
);";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunUsageHeader {
    #[serde(with = "crate::platform::path_serde")]
    repo_path: PathBuf,
    #[serde(flatten)]
    repository: Identity,
    created_at: Timestamp,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestUsageSlice {
    id: RequestId,
    #[serde(default)]
    execution_id: Option<ExecutionId>,
    profile: StoredProfile,
    #[serde(default)]
    provenance: Option<Provenance>,
    #[serde(default)]
    usage: Option<Vec<Attempt>>,
}

struct CachedRow {
    run_id: RunId,
    created_at: Timestamp,
    repo_path: PathBuf,
    repository: Identity,
    executed_agent: u64,
    tokens: Option<u64>,
}

#[derive(Default)]
struct UsageRead {
    spent: Vec<RunSpent>,
    newly_known: Vec<(RunId, Option<RunSpent>)>,
    to_persist: Vec<CachedRow>,
}

fn local_execution(slice: &RequestUsageSlice) -> bool {
    slice
        .provenance
        .as_ref()
        .is_some_and(|source| source.request_id == slice.id)
}

/// Pure aggregation matching [`crate::query::run_summary`] and [`spent_tokens`] on decoded
/// request slices: counts locally executed Agent evals and sums token counters once per
/// unique locally executed `execution_id`.
fn summarize_request_usage(slices: &[RequestUsageSlice]) -> (u64, Option<u64>) {
    let mut seen = BTreeSet::new();
    let mut totals = BTreeMap::<String, u64>::new();
    let mut executed_agent = 0u64;
    for slice in slices {
        if !local_execution(slice) {
            continue;
        }
        if slice.profile.kind() == ProfileKind::Agent {
            executed_agent = executed_agent.saturating_add(1);
        }
        if slice
            .execution_id
            .as_ref()
            .is_some_and(|id| seen.insert(id))
            && let Some(entries) = slice.usage.as_ref()
        {
            for attempt in entries {
                for (key, value) in attempt.usage.iter() {
                    let total = totals.entry(key.clone()).or_default();
                    *total = total.saturating_add(*value);
                }
            }
        }
    }
    (executed_agent, spent_tokens(&totals))
}

/// Read Agent eval spending for `start..=today` in one SQLite snapshot, reusing cached rows
/// from `run_eval_usage` and backfilling any uncached terminal Runs in a short write step.
pub(crate) async fn read_eval_usage_window(
    state: &Path,
    start: Date,
    today: Date,
    known: &BTreeMap<RunId, Option<RunSpent>>,
) -> Result<(Vec<RunSpent>, Vec<(RunId, Option<RunSpent>)>), String> {
    let known_ids: BTreeSet<RunId> = known.keys().cloned().collect();
    let known_values = known.clone();
    let canonical_state = canonical_target(state).map_err(|error| error.to_string())?;
    let state_for_read = canonical_state.clone();
    let read = super::connection::read_existing(&canonical_state, move |db| {
        read_snapshot(db, &state_for_read, start, today, &known_ids, &known_values)
    })
    .await?;

    if !read.to_persist.is_empty() {
        let state_for_write = canonical_state;
        let to_persist = read.to_persist;
        let _ = crate::task::blocking(move || persist_rows(&state_for_write, &to_persist)).await;
    }
    Ok((read.spent, read.newly_known))
}

fn read_snapshot(
    db: &rusqlite::Transaction<'_>,
    state: &Path,
    start: Date,
    today: Date,
    known_ids: &BTreeSet<RunId>,
    known_values: &BTreeMap<RunId, Option<RunSpent>>,
) -> Result<UsageRead, Error> {
    let has_cache: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='run_eval_usage')",
        [],
        |row| row.get(0),
    )?;

    let mut out = UsageRead::default();
    if has_cache {
        read_cached_rows(db, state, start, today, known_ids, &mut out)?;
    }

    let uncached_sql = if has_cache {
        "SELECT r.id, r.status, json_extract(r.data, '$.createdAt')
         FROM runs r
         WHERE NOT EXISTS (SELECT 1 FROM run_eval_usage u WHERE u.run_id = r.id)"
    } else {
        "SELECT id, status, json_extract(data, '$.createdAt') FROM runs"
    };
    let mut uncached_stmt = db.prepare(uncached_sql)?;
    let candidates: Vec<(RunId, RunStatus, Option<Timestamp>)> = uncached_stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<Result<Vec<_>, _>>()?;

    let mut run_stmt = db.prepare_cached("SELECT data FROM runs WHERE id=?")?;
    let mut req_stmt = db.prepare_cached("SELECT data FROM requests WHERE run_id=?")?;

    for (run_id, status, created_hint) in candidates {
        if let Some(created_at) = created_hint
            && platform::local_day(created_at.time()) < start
        {
            continue;
        }
        if known_ids.contains(&run_id) {
            if let Some(Some(spent)) = known_values.get(&run_id)
                && (start..=today).contains(&spent.day)
            {
                out.spent.push(spent.clone());
            }
            continue;
        }
        let Some(run_data): Option<String> = run_stmt
            .query_row([&run_id], |row| row.get(0))
            .map(Some)
            .or_else(|err| match err {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(other),
            })?
        else {
            continue;
        };
        let Ok(header) = serde_json::from_str::<RunUsageHeader>(&run_data) else {
            continue;
        };
        outside_workspace(&header.repo_path, state)
            .map_err(|error| Error::Invalid(error.to_string()))?;
        let day = platform::local_day(header.created_at.time());
        if day < start {
            continue;
        }

        let req_rows = req_stmt.query_map([&run_id], |row| row.get::<_, String>(0))?;
        let mut slices = Vec::new();
        for row in req_rows {
            let data = row?;
            if let Ok(slice) = serde_json::from_str::<RequestUsageSlice>(&data) {
                slices.push(slice);
            }
        }
        let (executed_agent, tokens) = summarize_request_usage(&slices);
        let spent = (executed_agent > 0).then(|| RunSpent {
            day,
            project: Label::for_identity(&header.repo_path, &header.repository),
            tokens,
        });
        if (start..=today).contains(&day)
            && let Some(item) = &spent
        {
            out.spent.push(item.clone());
        }
        if !status.is_open() {
            out.newly_known.push((run_id.clone(), spent));
            out.to_persist.push(CachedRow {
                run_id,
                created_at: header.created_at,
                repo_path: header.repo_path,
                repository: header.repository,
                executed_agent,
                tokens,
            });
        }
    }

    Ok(out)
}

fn read_cached_rows(
    db: &rusqlite::Transaction<'_>,
    state: &Path,
    start: Date,
    today: Date,
    known_ids: &BTreeSet<RunId>,
    out: &mut UsageRead,
) -> Result<(), Error> {
    let mut stmt = db.prepare(
        "SELECT run_id, created_at, repo_path, repository, executed_agent, tokens
         FROM run_eval_usage",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, RunId>(0)?,
            row.get::<_, Timestamp>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, Option<i64>>(5)?,
        ))
    })?;
    let mut repos_to_check = Vec::new();
    for row in rows {
        let (run_id, created_at, repo_text, repo_json, executed_agent, tokens) = row?;
        let day = platform::local_day(created_at.time());
        if !(start..=today).contains(&day) {
            continue;
        }
        let executed_agent = u64::try_from(executed_agent).unwrap_or(0);
        let spent = if executed_agent > 0 {
            let repo_path = artifactize_tools::files::path_from_text(&repo_text)
                .map_err(|error| Error::Invalid(error.to_string()))?;
            let repository: Identity = serde_json::from_str(&repo_json)?;
            repos_to_check.push(repo_path.clone());
            let tokens = tokens.and_then(|value| u64::try_from(value).ok());
            Some(RunSpent {
                day,
                project: Label::for_identity(&repo_path, &repository),
                tokens,
            })
        } else {
            None
        };
        if let Some(item) = &spent {
            out.spent.push(item.clone());
        }
        if !known_ids.contains(&run_id) {
            out.newly_known.push((run_id, spent));
        }
    }
    outside_workspaces(repos_to_check.iter().map(PathBuf::as_path), state)
        .map_err(|error| Error::Invalid(error.to_string()))?;
    Ok(())
}

fn persist_rows(state: &Path, rows: &[CachedRow]) -> Result<(), Error> {
    let mut db =
        Connection::open_with_flags(state.join(DATABASE), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    wait_when_busy(&db)?;
    super::receipts::connection::configure_wal_writer(&db)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(USAGE_CACHE_DDL)?;
    {
        let mut insert = tx.prepare_cached(
            "INSERT OR REPLACE INTO run_eval_usage
             (run_id, created_at, repo_path, repository, executed_agent, tokens)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6
             WHERE EXISTS (SELECT 1 FROM runs WHERE id=?1)",
        )?;
        for row in rows {
            let repo_text = platform::path_text(&row.repo_path);
            let repo_json = serde_json::to_string(&row.repository)?;
            let executed = i64::try_from(row.executed_agent).unwrap_or(i64::MAX);
            let tokens = row
                .tokens
                .map(|value| i64::try_from(value).unwrap_or(i64::MAX));
            insert.execute(params![
                row.run_id,
                row.created_at,
                repo_text,
                repo_json,
                executed,
                tokens,
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}
