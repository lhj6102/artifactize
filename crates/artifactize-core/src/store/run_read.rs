//! Reading one saved Run: the whole Run for showing it, or only the part a caller needs. A Run
//! with a large catalog has hundreds of megabytes of definitions and requests, so executing,
//! watching or settling it reads just what that step uses, and nothing is decoded twice.
use std::{collections::BTreeMap, path::Path};

use rusqlite::OptionalExtension;

use super::{
    DATABASE, Execution, Request, Run, RunView, Unreadable,
    receipts::{Error, check_files, regular_files, schema_initialized},
    unreadable::{decode, skipped},
};
use crate::{
    types::{RequestId, RequestStatus, RunId},
    workspace::{canonical_target, outside_workspace},
};

#[derive(Clone, Copy)]
enum Schema {
    Upgrade,
    ReadOnly,
}

/// Run `read` on one read-only snapshot of an existing state. A caller may opt into the
/// normal store upgrade before opening that snapshot.
async fn snapshot<T: Send + 'static>(
    state: &Path,
    schema: Schema,
    read: impl FnOnce(&rusqlite::Connection, &Path) -> Result<T, Error> + Send + 'static,
) -> Result<T, String> {
    let state = state.to_owned();
    crate::task::blocking(move || {
        let state = canonical_target(&state).map_err(|error| error.to_string())?;
        match schema {
            Schema::Upgrade => check_files(&state)?,
            Schema::ReadOnly => regular_files(&state)?,
        }
        let query = || -> Result<T, Error> {
            let mut db = rusqlite::Connection::open_with_flags(
                state.join(DATABASE),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            super::wait_when_busy(&db)?;
            let transaction = db.transaction()?;
            if !schema_initialized(&transaction)? {
                return Err(Error::Invalid("Run not found.".into()));
            }
            let value = read(&transaction, &state)?;
            transaction.commit()?;
            Ok(value)
        };
        query().map_err(|error| error.to_string())
    })
    .await?
}

/// Review links for compact observations need only request IDs. Seek the requested Runs
/// in one snapshot, without loading their definitions or any of the request bodies.
pub(crate) async fn read_waiting_ids(
    state: &Path,
    repo: Option<&Path>,
    ids: Vec<RunId>,
) -> Result<BTreeMap<RunId, Vec<RequestId>>, String> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let repo = repo.map(crate::platform::path_text);
    snapshot(state, Schema::ReadOnly, move |db, _| {
        let mut query = db.prepare(
            "SELECT q.run_id,q.id FROM json_each(?1) j
             CROSS JOIN runs r ON r.id=j.value
             CROSS JOIN requests q ON q.run_id=r.id
             WHERE (?2 IS NULL OR r.repo=?2) AND q.status IN ('WAITING_HUMAN','DEFERRED')",
        )?;
        let rows = query.query_map(
            rusqlite::params![serde_json::to_string(&ids)?, repo],
            |row| Ok((row.get::<_, RunId>(0)?, row.get::<_, RequestId>(1)?)),
        )?;
        let mut waiting = BTreeMap::<_, Vec<_>>::new();
        for row in rows {
            let (run, request) = row?;
            waiting.entry(run).or_default().push(request);
        }
        Ok(waiting)
    })
    .await
}

/// The Run with its definitions, but none of its requests.
fn saved_run(db: &rusqlite::Connection, state: &Path, id: &RunId) -> Result<Run, Error> {
    let saved: Option<(std::path::PathBuf, String)> = db
        .query_row("SELECT repo,data FROM runs WHERE id=?", [id], |row| {
            Ok((super::path_column(row, 0)?, row.get(1)?))
        })
        .optional()?;
    let (repo, data) = saved.ok_or_else(|| Error::Invalid("Run not found.".into()))?;
    outside_workspace(&repo, state).map_err(|e| Error::Invalid(e.to_string()))?;
    let mut run: Run =
        decode("run", id.as_str(), &data).map_err(|error| Error::Invalid(error.to_string()))?;
    run.definitions = super::run_record::definitions(db, id)?
        .map_err(|error| Error::Invalid(error.to_string()))?;
    Ok(run)
}

/// The Run's requests in selection order, each decoded once. One that does not read is
/// skipped, explained on stderr, and returned among the unreadable records.
fn saved_requests(
    db: &rusqlite::Connection,
    id: &RunId,
) -> Result<(Vec<Request>, Vec<Unreadable>), Error> {
    let mut statement =
        db.prepare("SELECT id,data FROM requests WHERE run_id=? ORDER BY ordinal")?;
    let rows = statement.query_map([id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let (mut requests, mut unreadable) = (Vec::new(), Vec::new());
    for row in rows {
        let (request, data) = row?;
        match decode::<Request>("request", &request, &data) {
            Ok(request) => requests.push(request),
            Err(record) => {
                skipped(&record);
                unreadable.push(record);
            }
        }
    }
    Ok((requests, unreadable))
}

/// The executions the Run's requests name that do not read. Each is decoded once and let go.
fn unreadable_executions(db: &rusqlite::Connection, id: &RunId) -> Result<Vec<Unreadable>, Error> {
    let mut statement = db.prepare(
        "SELECT e.id,e.data FROM executions e WHERE e.id IN (SELECT execution_id FROM requests WHERE run_id=? AND execution_id IS NOT NULL)",
    )?;
    let rows = statement.query_map([id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut unreadable = Vec::new();
    for row in rows {
        let (execution, data) = row?;
        if let Err(record) = decode::<Execution>("execution", &execution, &data) {
            unreadable.push(record);
        }
    }
    Ok(unreadable)
}

/// The definition files Run `id` read, as it read them, from one read-only snapshot; none for
/// a Run saved before Runs kept their code. Reading a Run leaves them out: only its code's
/// reader asks for them.
pub async fn read_run_sources(
    state: &Path,
    id: &str,
) -> Result<Option<Vec<super::definitions::Source>>, String> {
    let id: RunId = id.parse()?;
    snapshot(state, Schema::ReadOnly, move |db, state| {
        let repo: Option<std::path::PathBuf> = db
            .query_row("SELECT repo FROM runs WHERE id=?", [&id], |row| {
                super::path_column(row, 0)
            })
            .optional()?;
        let repo = repo.ok_or_else(|| Error::Invalid("Run not found.".into()))?;
        outside_workspace(&repo, state).map_err(|e| Error::Invalid(e.to_string()))?;
        super::run_record::sources(db, &id)?.map_err(|error| Error::Invalid(error.to_string()))
    })
    .await
}

/// The whole saved Run, upgrading an existing supported schema if needed. No discovery,
/// schema creation, or execution takes place.
pub async fn read_run(state: &Path, id: &str) -> Result<RunView, String> {
    read_whole_run(state, id, Schema::Upgrade).await
}

/// The Run, definitions, requests and unreadable records in one read-only transaction.
/// An older schema is refused without upgrading it.
pub async fn read_run_snapshot(state: &Path, id: &str) -> Result<RunView, String> {
    read_whole_run(state, id, Schema::ReadOnly).await
}

async fn read_whole_run(state: &Path, id: &str, schema: Schema) -> Result<RunView, String> {
    let id: RunId = id.parse()?;
    snapshot(state, schema, move |db, state| {
        let mut run = saved_run(db, state, &id)?;
        let (requests, mut unreadable) = saved_requests(db, &id)?;
        run.show_signoffs(requests.iter().map(Request::status));
        unreadable.extend(unreadable_executions(db, &id)?);
        unreadable.sort_by(|a, b| (&a.kind, &a.id).cmp(&(&b.kind, &b.id)));
        Ok(RunView {
            run,
            requests: requests.into_iter().map(std::sync::Arc::new).collect(),
            unreadable,
        })
    })
    .await
}

/// The Run with its definitions, for executing it; its requests are read when they are needed.
pub(crate) async fn read_run_record(state: &Path, id: &RunId) -> Result<Run, String> {
    let id = id.clone();
    snapshot(state, Schema::Upgrade, move |db, state| {
        saved_run(db, state, &id)
    })
    .await
}

/// The Run's requests in selection order, without the Run or its definitions.
pub(crate) async fn read_run_requests_only(
    state: &Path,
    id: &RunId,
) -> Result<Vec<Request>, String> {
    let id = id.clone();
    snapshot(state, Schema::Upgrade, move |db, _| {
        Ok(saved_requests(db, &id)?.0)
    })
    .await
}

/// The Run's requests that have a result or an error and whose saved status differs from the
/// one `seen` holds for them, in selection order. Only those are decoded, so following a Run
/// reads each result once rather than the whole Run on every change.
pub(crate) async fn read_new_results(
    state: &Path,
    id: &RunId,
    seen: BTreeMap<RequestId, RequestStatus>,
) -> Result<Vec<Request>, String> {
    let id = id.clone();
    snapshot(state, Schema::Upgrade, move |db, _| {
        let changed: Vec<RequestId> = {
            let mut statement =
                db.prepare("SELECT id,status FROM requests WHERE run_id=? ORDER BY ordinal")?;
            let saved = statement
                .query_map([&id], |row| {
                    Ok((row.get::<_, RequestId>(0)?, row.get::<_, RequestStatus>(1)?))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            saved
                .into_iter()
                .filter(|(request, status)| finished(*status) && seen.get(request) != Some(status))
                .map(|(request, _)| request)
                .collect()
        };
        let mut statement = db.prepare("SELECT data FROM requests WHERE id=?")?;
        let mut requests = Vec::new();
        for request in changed {
            let data: String = statement.query_row([&request], |row| row.get(0))?;
            match decode::<Request>("request", request.as_str(), &data) {
                Ok(request) => requests.push(request),
                Err(record) => skipped(&record),
            }
        }
        Ok(requests)
    })
    .await
}

/// Whether a request in `status` carries a result or an error.
fn finished(status: RequestStatus) -> bool {
    matches!(
        status,
        RequestStatus::Provisional
            | RequestStatus::Green
            | RequestStatus::Red
            | RequestStatus::Error
    )
}

#[cfg(test)]
mod tests;
