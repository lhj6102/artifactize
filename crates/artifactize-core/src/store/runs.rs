use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use rusqlite::params;
use serde::Serialize;
use tokio_rusqlite::Connection;

use super::{
    DATABASE,
    receipts::{Error, check_files, schema_initialized},
};
use crate::workspace::{canonical_target, outside_workspace};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub id: crate::types::RunId,
    #[serde(serialize_with = "crate::platform::path_serde::serialize")]
    pub repo_path: PathBuf,
    pub created_at: crate::types::Timestamp,
    pub completed_at: Option<crate::types::Timestamp>,
    pub status: crate::types::RunStatus,
    /// What the requester said it is working on (`verify --comment`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<crate::types::RunComment>,
    pub counts: BTreeMap<crate::types::RequestStatus, u64>,
    /// The Run's records that do not read, where the reader audited them (the monitor's
    /// catalog); a listing reads columns only and leaves this empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unreadable: Vec<super::Unreadable>,
}

impl RunSummary {
    /// Whether the Run's own record reads; a Run with only unreadable requests still opens.
    pub fn readable(&self) -> bool {
        !self.unreadable.iter().any(|record| record.kind == "run")
    }
}

// Keep these expressions identical in the query and both indexes. SQLite can return the
// whole projection from the index, without fetching the Run's validation and evidence.
// Guard the JSON so a damaged audit record cannot prevent opening the store for writes.
macro_rules! summary_columns {
    () => {
        "CASE WHEN json_valid(data) THEN json_extract(data,'$.createdAt') END,
         id,status,
         CASE WHEN json_valid(data) THEN json_extract(data,'$.completedAt') END,
         CASE WHEN json_valid(data) THEN json_extract(data,'$.comment') END"
    };
}

// The monitor's global catalog also needs the recorded checkout and the state from
// the audit JSON (not the status column). Keep its projection in the global index only.
macro_rules! catalog_metadata {
    () => {
        "CASE WHEN json_valid(data) AND typeof(repo)='text' THEN json_object(
            'repoPath',repo,'status',json_extract(data,'$.status'),'createdAt',json_extract(data,'$.createdAt'),
            'completedAt',json_extract(data,'$.completedAt'),'comment',json_extract(data,'$.comment'),
            'error',CASE coalesce(json_type(data,'$.error'),'null') WHEN 'text' THEN '' WHEN 'null' THEN NULL ELSE 0 END,
            'commonDir',json_extract(data,'$.commonDir'),'worktreePath',json_extract(data,'$.worktreePath'),
            'branch',json_extract(data,'$.branch')) END"
    };
}

pub(super) const CATALOG_METADATA: &str = catalog_metadata!();
pub(super) const PAGE_INDEX: &str = concat!(
    "CREATE INDEX IF NOT EXISTS run_page ON runs(",
    summary_columns!(),
    ",repo,",
    catalog_metadata!(),
    ")"
);
pub(super) const REPO_PAGE_INDEX: &str = concat!(
    "CREATE INDEX IF NOT EXISTS run_page_repo ON runs(repo,",
    summary_columns!(),
    ")"
);

/// A page of Runs with their saved request-state counts, in one read-only snapshot.
/// `status` and `run show` report the records that do not read. No repository discovery.
pub async fn read_runs(
    state: &Path,
    repo: Option<&Path>,
    limit: u32,
    offset: u32,
) -> Result<Vec<RunSummary>, String> {
    let repos = repo.map(|path| vec![path.to_path_buf()]);
    read_scoped_runs(state, repos.as_deref(), limit, offset).await
}

/// Filter workspace paths before sorting and paging; an empty scope has no Runs.
pub async fn read_scoped_runs(
    state: &Path,
    repos: Option<&[PathBuf]>,
    limit: u32,
    offset: u32,
) -> Result<Vec<RunSummary>, String> {
    let state = canonical_target(state).map_err(|e| e.to_string())?;
    let repos = repos
        .map(|paths| {
            paths
                .iter()
                .map(|path| {
                    let path = canonical_target(path).map_err(|error| error.to_string())?;
                    outside_workspace(&path, &state).map_err(|error| error.to_string())?;
                    Ok(crate::platform::path_text(&path))
                })
                .collect::<Result<Vec<_>, String>>()
        })
        .transpose()?;
    check_files(&state)?;
    if !state
        .join(DATABASE)
        .try_exists()
        .map_err(|e| e.to_string())?
    {
        return Ok(Vec::new());
    }
    let connection = Connection::open_with_flags(
        state.join(DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .await
    .map_err(|e| e.to_string())?;
    let result = connection
        .call(move |db| -> Result<_, Error> {
            super::wait_when_busy(db)?;
            let transaction = db.transaction()?;
            if !schema_initialized(&transaction)? {
                return Ok(Vec::new());
            }
            let runs = page(&transaction, &state, repos.as_deref(), limit, offset, None)?;
            transaction.commit()?;
            Ok(runs)
        })
        .await
        .map_err(|e| e.to_string());
    super::connection::finish(connection, result).await
}

/// A page of Runs with their counts, read from columns alone: no record of a Run is decoded.
/// `pinned` is listed too when it is outside the page.
pub(super) fn page(
    db: &rusqlite::Connection,
    state: &Path,
    repos: Option<&[String]>,
    limit: u32,
    offset: u32,
    pinned: Option<&crate::types::RunId>,
) -> Result<Vec<RunSummary>, Error> {
    let mut runs = listed(db, state, repos, limit, offset, pinned)?;
    count(db, &mut runs)?;
    Ok(runs)
}

fn listed(
    db: &rusqlite::Connection,
    state: &Path,
    repos: Option<&[String]>,
    limit: u32,
    offset: u32,
    pinned: Option<&crate::types::RunId>,
) -> Result<Vec<RunSummary>, Error> {
    // A nullable OR or a list subquery for a single checkout prevents an ordered seek.
    let (scope, filter) = match repos {
        None => ("1", None),
        Some([]) => return Ok(Vec::new()),
        Some([repo]) => ("repo=?1", Some(repo.clone())),
        Some(paths) => (
            "repo IN (SELECT value FROM json_each(?1))",
            Some(serde_json::to_string(paths)?),
        ),
    };
    let columns = summary_columns!();
    let mut statement = db.prepare_cached(&format!(
        "WITH page AS (
            SELECT {columns},repo,rowid FROM runs WHERE {scope}
            ORDER BY 1 DESC,7 DESC LIMIT ?2 OFFSET ?3
         ) SELECT * FROM page UNION ALL
         SELECT {columns},repo,rowid FROM runs WHERE id=?4 AND {scope}
           AND id NOT IN (SELECT id FROM page) ORDER BY 1 DESC,7 DESC"
    ))?;
    let runs = statement
        .query_map(params![filter, limit, offset, pinned], |row| {
            Ok(RunSummary {
                id: row.get(1)?,
                repo_path: super::path_column(row, 5)?,
                created_at: row.get(0)?,
                completed_at: row.get(3)?,
                status: row.get(2)?,
                // Only a comment that reads is shown; the Run's audit reports a record that
                // does not.
                comment: row
                    .get::<_, Option<String>>(4)?
                    .and_then(|comment| comment.parse().ok()),
                counts: BTreeMap::new(),
                unreadable: Vec::new(),
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    crate::workspace::outside_workspaces(runs.iter().map(|run| run.repo_path.as_path()), state)
        .map_err(|error| Error::Invalid(error.to_string()))?;
    Ok(runs)
}

type Counts = BTreeMap<crate::types::RequestStatus, u64>;

/// Jump to each distinct status in the existing (status,run_id) index, then count only
/// the matching ranges. This also finds unknown status text on the requested Runs, without
/// reading request bodies or maintaining a second index on every request transition.
pub(super) fn request_counts(
    db: &rusqlite::Connection,
    ids: &[&crate::types::RunId],
) -> Result<BTreeMap<crate::types::RunId, Counts>, Error> {
    let mut counts = BTreeMap::<_, Counts>::new();
    if ids.is_empty() {
        return Ok(counts);
    }
    let mut statement = db.prepare_cached(
        "WITH RECURSIVE statuses(s) AS (
            SELECT min(status) FROM requests
            UNION ALL
            SELECT (SELECT min(status) FROM requests WHERE status>s) FROM statuses WHERE s IS NOT NULL
         ), totals AS MATERIALIZED (
            SELECT value AS run_id, s AS status,
                   (SELECT count(*) FROM requests WHERE status=s AND run_id=value) AS total
            FROM json_each(?1) CROSS JOIN statuses WHERE s IS NOT NULL
         )
         SELECT run_id,status,total FROM totals WHERE total>0",
    )?;
    let rows = statement.query_map([serde_json::to_string(ids)?], |row| {
        Ok((
            row.get::<_, crate::types::RunId>(0)?,
            row.get::<_, crate::types::RequestStatus>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    for row in rows {
        let (run, status, count) = row?;
        let count = u64::try_from(count).expect("COUNT(*) is nonnegative");
        counts.entry(run).or_default().insert(status, count);
    }
    Ok(counts)
}

/// Fill in each Run's request counts by saved status, and the status they show it with.
fn count(db: &rusqlite::Connection, runs: &mut [RunSummary]) -> Result<(), Error> {
    let ids = runs.iter().map(|run| &run.id).collect::<Vec<_>>();
    let mut counts = request_counts(db, &ids)?;
    for run in runs {
        run.counts = counts.remove(&run.id).unwrap_or_default();
        run.status = run
            .status
            .with_signoffs(run.counts.keys().any(|status| status.is_human_wait()));
    }
    Ok(())
}
