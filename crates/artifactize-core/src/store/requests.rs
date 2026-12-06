use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::Serialize;

use rusqlite::OptionalExtension;
use tokio_rusqlite::Connection;

use super::{
    DATABASE, Execution, HumanClaim, Request,
    definitions::Graph,
    receipts::{Error, check_files, schema_initialized},
};
use crate::workspace::{canonical_target, outside_workspace};

/// A request with what it shows. Its decoded records are shared: a copy of the view, and the
/// Run's view of the same read, keep the one request and execution, so a snapshot that is
/// read again copies only the requests that changed.
#[derive(Debug, Clone, Serialize)]
pub struct RequestView {
    #[serde(flatten)]
    pub request: Arc<Request>,
    pub claim: Option<HumanClaim>,
    pub execution: Option<Arc<Execution>>,
    pub definition: Option<RequestDefinition>,
}

/// The saved definitions of a request's eval and Artifact.
#[derive(Clone)]
pub struct RequestDefinition(Place);
#[derive(Clone)]
enum Place {
    /// A place in the Run's one decoded graph, which every view of an opened Run shares.
    Graph {
        graph: Arc<Graph>,
        /// The eval's position in the graph's evals.
        eval: usize,
        artifact: crate::types::ArtifactName,
    },
    /// Copies of its own eval and Artifact, for a view read apart from its Run, such as a
    /// waiting review's, which may be kept long after the rest of the Run is gone.
    Own {
        eval: Arc<super::definitions::Eval>,
        artifact: Arc<super::definitions::Artifact>,
    },
}
impl RequestDefinition {
    pub fn eval(&self) -> &super::definitions::Eval {
        match &self.0 {
            Place::Graph { graph, eval, .. } => &graph.evals()[*eval],
            Place::Own { eval, .. } => eval,
        }
    }
    pub fn artifact(&self) -> &super::definitions::Artifact {
        match &self.0 {
            Place::Graph {
                graph, artifact, ..
            } => graph
                .artifact(artifact)
                .expect("an indexed request's Artifact is in its graph"),
            Place::Own { artifact, .. } => artifact,
        }
    }
}
impl Serialize for RequestDefinition {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut definition = serializer.serialize_struct("RequestDefinition", 2)?;
        definition.serialize_field("eval", self.eval())?;
        definition.serialize_field("artifact", self.artifact())?;
        definition.end()
    }
}
impl std::fmt::Debug for RequestDefinition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestDefinition")
            .field("eval", self.eval())
            .field("artifact", self.artifact())
            .finish()
    }
}

#[derive(Default)]
struct Filter<'a> {
    run: Option<crate::types::RunId>,
    id: Option<crate::types::RequestId>,
    repo: Option<&'a Path>,
    waiting: bool,
    session: Option<crate::types::SessionId>,
    statuses: &'a [crate::types::RequestStatus],
    /// A bounded slice of the ordered requests: where it starts and how many it reads.
    slice: Option<(Start, u32)>,
    shown: Shown,
    newest_waiting: bool,
    list_limit: Option<u32>,
}

/// Where a batch of the ordered requests starts.
#[derive(Debug, Clone)]
pub enum Start {
    /// At a position from the first request.
    Position(u64),
    /// Just after a request the previous batch read, without stepping past the ones before it.
    After(Mark),
}

/// A request's place in the order a batch reads in.
#[derive(Debug, Clone)]
pub struct Mark {
    listed: String,
    /// The Run's rowid, which orders Runs newest first.
    run: i64,
    run_id: String,
    ordinal: i64,
}

/// One batch of the ordered requests.
#[derive(Debug, Default)]
pub struct Batch {
    /// The requests that read, each at its offset in the batch, with its Run's repository.
    pub requests: Vec<(u32, RequestView, PathBuf)>,
    /// How many requests the batch read, including those that did not read.
    pub read: u32,
    /// Where the next batch starts, when the batch read any request.
    pub next: Option<Start>,
}

/// What the views of a read show besides their requests.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    /// The definitions their Runs saved, which hold the Runs' whole graphs: each Run read is
    /// decoded whole.
    #[default]
    Definitions,
    /// No definitions: only the Runs' repositories are read, never their records.
    Requests,
}

pub async fn read_requests(state: &Path, run: Option<&str>) -> Result<Vec<RequestView>, String> {
    read_requests_in(state, run, None).await
}

pub async fn read_requests_in(
    state: &Path,
    run: Option<&str>,
    repo: Option<&Path>,
) -> Result<Vec<RequestView>, String> {
    read(
        state,
        Filter {
            run: run.map(str::parse).transpose()?,
            repo,
            ..Filter::default()
        },
    )
    .await
}

pub(crate) async fn read_request_list(
    state: &Path,
    run: Option<crate::types::RunId>,
    repo: Option<&Path>,
    limit: u32,
) -> Result<Vec<RequestView>, String> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    read(
        state,
        Filter {
            run,
            repo,
            shown: Shown::Requests,
            list_limit: Some(limit),
            ..Filter::default()
        },
    )
    .await
}

pub async fn read_request(state: &Path, id: &str) -> Result<RequestView, String> {
    read_request_id(state, &id.parse()?).await
}

pub async fn read_request_id(
    state: &Path,
    id: &crate::types::RequestId,
) -> Result<RequestView, String> {
    read_request_by_id(state, id, Shown::Definitions).await
}

/// Request `id` with what `shown` names besides it.
pub async fn read_request_as(state: &Path, id: &str, shown: Shown) -> Result<RequestView, String> {
    read_request_by_id(state, &id.parse()?, shown).await
}

/// Read an already validated request ID, with what `shown` names besides it.
pub async fn read_request_by_id(
    state: &Path,
    id: &crate::types::RequestId,
    shown: Shown,
) -> Result<RequestView, String> {
    read_optional_request(state, id, shown)
        .await?
        .ok_or_else(|| "Review request not found.".into())
}

/// Read an exact request if it still exists, distinguishing absence from a store error.
pub async fn read_optional_request(
    state: &Path,
    id: &crate::types::RequestId,
    shown: Shown,
) -> Result<Option<RequestView>, String> {
    Ok(read(
        state,
        Filter {
            id: Some(id.clone()),
            shown,
            ..Filter::default()
        },
    )
    .await?
    .pop())
}

/// The request whose Agent review ran as session `id`, if this state has it.
pub async fn read_session_request(state: &Path, id: &str) -> Result<Option<RequestView>, String> {
    read_request_by_session(state, id.parse()?).await
}

pub(crate) async fn read_request_by_session(
    state: &Path,
    session: crate::types::SessionId,
) -> Result<Option<RequestView>, String> {
    Ok(read(
        state,
        Filter {
            session: Some(session),
            ..Filter::default()
        },
    )
    .await?
    .pop())
}

/// The request that owns `view`'s shared execution: a follower of another Run joins the
/// original waiting request, which alone records the Human definition (tools and owner
/// schemas), the claim and the result. `view` itself when it is the original.
pub async fn read_original(state: &Path, view: &RequestView) -> Result<RequestView, String> {
    read_original_as(state, view, Shown::Definitions).await
}

/// The request that owns `view`'s shared execution, read with what `shown` names besides it.
pub async fn read_original_as(
    state: &Path,
    view: &RequestView,
    shown: Shown,
) -> Result<RequestView, String> {
    match original_id(view) {
        Some(id) => read_request_by_id(state, id, shown).await,
        None => Ok(view.clone()),
    }
}

/// The recorded owner of a live review, or its exact receipt if that owner is gone or no
/// longer waiting. An operational read failure still propagates.
pub async fn read_review_owner(state: &Path, view: &RequestView) -> Result<RequestView, String> {
    let Some(id) = original_id(view).filter(|_| view.request.status().is_human_wait()) else {
        return Ok(view.clone());
    };
    let found = read(
        state,
        Filter {
            id: Some(id.clone()),
            shown: Shown::Requests,
            ..Filter::default()
        },
    )
    .await?;
    Ok(found
        .into_iter()
        .next()
        .filter(|owner| owner.request.status().is_human_wait())
        .unwrap_or_else(|| view.clone()))
}

fn original_id(view: &RequestView) -> Option<&crate::types::RequestId> {
    view.execution
        .as_ref()
        .map(|execution| &execution.provenance.request_id)
        .or_else(|| {
            view.request
                .provenance
                .as_ref()
                .map(|source| &source.request_id)
        })
        .filter(|id| *id != &view.request.id)
}

/// One entry per waiting Human sign-off: followers collapse onto the original request that
/// owns their shared execution, at the position of the first entry that names it.
pub async fn read_waiting_originals(
    state: &Path,
    repo: Option<&Path>,
) -> Result<Vec<RequestView>, String> {
    let waiting = read_waiting(state, repo).await?;
    let by_id: std::collections::BTreeMap<_, _> = waiting
        .iter()
        .map(|view| (&view.request.id, view))
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    let mut seen_executions = std::collections::BTreeSet::new();
    let mut originals: Vec<RequestView> = Vec::with_capacity(waiting.len());
    for view in &waiting {
        if let Some(execution_id) = &view.request.execution_id
            && !seen_executions.insert(execution_id.clone())
        {
            continue;
        }
        let source = view
            .execution
            .as_ref()
            .map_or(&view.request.id, |execution| {
                &execution.provenance.request_id
            });
        if seen.contains(source) {
            continue;
        }
        let original = match by_id.get(source) {
            Some(original) => Some((*original).clone()),
            None => read_original(state, view).await.ok(),
        };
        // A follower whose original is gone or no longer waits stays listed once as itself.
        let original = original
            .filter(|original| original.request.status().is_human_wait())
            .unwrap_or_else(|| view.clone());
        if seen.insert(original.request.id.clone()) {
            originals.push(original);
        }
    }
    Ok(originals)
}

/// Every distinct Run currently waiting (`WAITING_HUMAN` or `DEFERRED`) on each execution in
/// `execution_ids`, ordered newest Run first. When `live` is true, Runs whose repository folder
/// no longer exists are omitted.
pub async fn read_waiting_runs_by_execution(
    state: &Path,
    execution_ids: &[crate::types::ExecutionId],
    live: bool,
) -> Result<std::collections::BTreeMap<crate::types::ExecutionId, Vec<crate::types::RunId>>, String>
{
    if execution_ids.is_empty() {
        return Ok(Default::default());
    }
    let state = canonical_target(state).map_err(|e| e.to_string())?;
    let Some(connection) = open_read(&state).await? else {
        return Ok(Default::default());
    };
    let ids = execution_ids.to_vec();
    let result = connection
        .call(move |db| -> Result<_, Error> {
            super::wait_when_busy(db)?;
            let transaction = db.transaction()?;
            if !schema_initialized(&transaction)? {
                return Ok(Default::default());
            }
            // Drive from `json_each(?1)` with `CROSS JOIN` so SQLite seeks `request_execution`
            // per execution ID instead of scanning all waiting requests in the database.
            let mut statement = transaction.prepare(
                "SELECT q.execution_id,q.run_id,r.repo FROM json_each(?1) j CROSS JOIN requests q ON q.execution_id=j.value JOIN runs r ON r.id=q.run_id WHERE q.status IN ('WAITING_HUMAN','DEFERRED') ORDER BY r.rowid DESC,q.ordinal",
            )?;
            let rows = statement
                .query_map([serde_json::to_string(&ids)?], |row| {
                    Ok((
                        row.get::<_, crate::types::ExecutionId>(0)?,
                        row.get::<_, crate::types::RunId>(1)?,
                        super::path_column(row, 2)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            drop(statement);
            transaction.commit()?;
            Ok(rows)
        })
        .await
        .map_err(|e| e.to_string());
    let rows = super::connection::finish(connection, result).await?;
    let mut exists = std::collections::BTreeMap::new();
    let mut grouped: std::collections::BTreeMap<
        crate::types::ExecutionId,
        Vec<crate::types::RunId>,
    > = std::collections::BTreeMap::new();
    for (execution_id, run_id, repo) in rows {
        if live
            && !*exists
                .entry(repo.clone())
                .or_insert_with(|| crate::platform::paths::target_is_dir(&repo))
        {
            continue;
        }
        let runs = grouped.entry(execution_id).or_default();
        if !runs.contains(&run_id) {
            runs.push(run_id);
        }
    }
    Ok(grouped)
}

/// Every distinct Run currently waiting on `execution_id`, newest Run first.
pub async fn read_waiting_runs(
    state: &Path,
    execution_id: &crate::types::ExecutionId,
) -> Result<Vec<crate::types::RunId>, String> {
    Ok(
        read_waiting_runs_by_execution(state, std::slice::from_ref(execution_id), false)
            .await?
            .remove(execution_id)
            .unwrap_or_default(),
    )
}

/// One deterministic waiting request representing `execution_id` when its original owner is not
/// waiting (for example during a read-only search or count before repair).
pub(crate) async fn read_canonical_waiting_request(
    state: &Path,
    execution_id: &crate::types::ExecutionId,
    live: bool,
) -> Result<Option<crate::types::RequestId>, String> {
    let state = canonical_target(state).map_err(|e| e.to_string())?;
    let Some(connection) = open_read(&state).await? else {
        return Ok(None);
    };
    let execution_id = execution_id.clone();
    let result = connection
        .call(move |db| -> Result<_, Error> {
            super::wait_when_busy(db)?;
            let transaction = db.transaction()?;
            if !schema_initialized(&transaction)? {
                return Ok(None);
            }
            let mut statement = transaction.prepare(
                "SELECT q.id,r.repo FROM requests q JOIN runs r ON r.id=q.run_id WHERE q.execution_id=?1 AND q.status IN ('WAITING_HUMAN','DEFERRED') ORDER BY r.rowid DESC,q.ordinal",
            )?;
            let rows = statement
                .query_map([&execution_id], |row| {
                    Ok((
                        row.get::<_, crate::types::RequestId>(0)?,
                        super::path_column(row, 1)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            drop(statement);
            transaction.commit()?;
            Ok(Some(rows))
        })
        .await
        .map_err(|e| e.to_string());
    let Some(rows) = super::connection::finish(connection, result).await? else {
        return Ok(None);
    };
    Ok(rows
        .into_iter()
        .find(|(_, repo)| !live || crate::platform::paths::target_is_dir(repo))
        .map(|(id, _)| id))
}

/// Up to `limit` requests with one of `statuses` (any status when empty) from position
/// `offset` of every Run's requests, newest Run first, each with its Run's repository and what
/// `shown` names besides it.
pub async fn read_request_batch(
    state: &Path,
    statuses: &[crate::types::RequestStatus],
    start: Start,
    limit: u32,
    shown: Shown,
) -> Result<Batch, String> {
    read_batch(
        state,
        Filter {
            statuses,
            slice: Some((start, limit)),
            shown,
            ..Filter::default()
        },
    )
    .await
}

/// Desktop review pages start with the requests that began waiting most recently.
pub(crate) async fn read_review_batch(
    state: &Path,
    statuses: &[crate::types::RequestStatus],
    start: Start,
    limit: u32,
    shown: Shown,
) -> Result<Batch, String> {
    read_batch(
        state,
        Filter {
            statuses,
            slice: Some((start, limit)),
            shown,
            newest_waiting: true,
            ..Filter::default()
        },
    )
    .await
}

/// WAITING_HUMAN requests, newest Run first, from the canonical `repo`'s Runs or every Run.
/// Their views have no definitions: what waits, not what it reviews, so the read does not grow
/// with the waiting Runs' workspaces.
pub async fn read_waiting(state: &Path, repo: Option<&Path>) -> Result<Vec<RequestView>, String> {
    read(
        state,
        Filter {
            repo,
            waiting: true,
            shown: Shown::Requests,
            ..Filter::default()
        },
    )
    .await
}

async fn read(state: &Path, filter: Filter<'_>) -> Result<Vec<RequestView>, String> {
    Ok(read_with_repo(state, filter)
        .await?
        .into_iter()
        .map(|(view, _)| view)
        .collect())
}

/// The repository of the Run that request `id` belongs to, where its Human actions are
/// recorded. Only the request's Run row is read, never the Run's record or definitions, so a
/// Human action finds its receipts at once however large the Run's workspace is.
pub async fn read_request_repo(state: &Path, id: &str) -> Result<std::path::PathBuf, String> {
    read_request_repo_by_id(state, id.parse()?).await
}

pub(crate) async fn read_request_repo_by_id(
    state: &Path,
    id: crate::types::RequestId,
) -> Result<std::path::PathBuf, String> {
    let not_found = || "Review request not found.".to_owned();
    let state = canonical_target(state).map_err(|e| e.to_string())?;
    let Some(connection) = open_read(&state).await? else {
        return Err(not_found());
    };
    let result = connection
        .call(move |db| -> Result<_, Error> {
            super::wait_when_busy(db)?;
            let transaction = db.transaction()?;
            if !schema_initialized(&transaction)? {
                return Ok(None);
            }
            let repo = transaction
                .query_row(
                    "SELECT r.repo FROM requests q JOIN runs r ON r.id=q.run_id WHERE q.id=?",
                    [&id],
                    |row| super::path_column(row, 0),
                )
                .optional()?;
            transaction.commit()?;
            if let Some(repo) = &repo {
                crate::workspace::outside_workspaces(std::iter::once(repo.as_path()), &state)
                    .map_err(|error| Error::Invalid(error.to_string()))?;
            }
            Ok(repo)
        })
        .await
        .map_err(|e| e.to_string());
    super::connection::finish(connection, result)
        .await?
        .ok_or_else(not_found)
}

/// A read-only connection to the database of the canonical `state`, or none before it has one.
pub(super) async fn open_read(state: &Path) -> Result<Option<Connection>, String> {
    check_files(state)?;
    if !state
        .join(DATABASE)
        .try_exists()
        .map_err(|e| e.to_string())?
    {
        return Ok(None);
    }
    Connection::open_with_flags(
        state.join(DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .await
    .map(Some)
    .map_err(|e| e.to_string())
}

async fn read_with_repo(
    state: &Path,
    filter: Filter<'_>,
) -> Result<Vec<(RequestView, std::path::PathBuf)>, String> {
    Ok(read_batch(state, filter)
        .await?
        .requests
        .into_iter()
        .map(|(_, view, repo)| (view, repo))
        .collect())
}

async fn read_batch(state: &Path, filter: Filter<'_>) -> Result<Batch, String> {
    let state = canonical_target(state).map_err(|e| e.to_string())?;
    let repo = filter
        .repo
        .map(canonical_target)
        .transpose()
        .map_err(|e| e.to_string())?;
    if let Some(repo) = &repo {
        outside_workspace(repo, &state).map_err(|e| e.to_string())?;
    }
    let Filter {
        run,
        id,
        waiting,
        statuses,
        slice,
        session,
        newest_waiting,
        list_limit,
        ..
    } = filter;
    let statuses = statuses.to_vec();
    let shown = filter.shown;
    let Some(connection) = open_read(&state).await? else {
        return Ok(Batch::default());
    };
    let result = connection
        .call(move |db| -> Result<_, Error> {
            super::wait_when_busy(db)?;
            if list_limit.is_some() && run.is_none() && repo.is_some() {
                super::migrations::ensure_request_list_index(db, &state)?;
            }
            let transaction = db.transaction()?;
            if !schema_initialized(&transaction)? {
                return Ok(Batch::default());
            }
            let filter = Query {
                run,
                id,
                repo,
                waiting,
                session,
                statuses,
                slice,
                ids: None,
                newest_waiting,
                list_limit,
            };
            let rows = rows(&transaction, &filter)?;
            let ids: std::collections::BTreeSet<_> = rows.iter().map(|row| &row.run).collect();
            let mut statement = transaction.prepare(match shown {
                Shown::Definitions => "SELECT r.id,r.repo,r.data,d.data,d.body FROM runs r LEFT JOIN run_definitions d ON d.run_id=r.id WHERE r.id IN (SELECT value FROM json_each(?))",
                Shown::Requests => "SELECT r.id,r.repo,NULL,NULL,NULL FROM runs r WHERE r.id IN (SELECT value FROM json_each(?))",
            })?;
            let runs = statement
                .query_map([serde_json::to_string(&ids)?], |row| {
                    Ok((
                        row.get::<_, crate::types::RunId>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let mut indexes = std::collections::BTreeMap::new();
            let mut repos = Vec::new();
            for (id, repo, state, definitions, body) in runs {
                let index = match state {
                    None => DefinitionIndex::none(),
                    Some(state) => {
                        let read = definitions
                            .map(|data| super::run_record::text(&transaction, &id, data, body))
                            .transpose()?
                            .transpose()
                            .and_then(|definitions| {
                                super::run_record::whole(&id, &state, definitions.as_deref())
                            });
                        match read {
                            Ok(run) => DefinitionIndex::apart(&run),
                            Err(unreadable) => {
                                super::unreadable::skipped(&unreadable);
                                continue;
                            }
                        }
                    }
                };
                let repo = artifactize_tools::files::path_from_text(&repo)
                    .map_err(|error| Error::Invalid(error.to_string()))?;
                repos.push(repo.clone());
                indexes.insert(id, (index, repo));
            }
            crate::workspace::outside_workspaces(repos.iter().map(|repo| repo.as_path()), &state)
                .map_err(|error| Error::Invalid(error.to_string()))?;
            let batch = Batch {
                read: u32::try_from(rows.len()).expect("a batch reads at most its u32 limit"),
                next: rows.last().map(|row| Start::After(row.mark.clone())),
                requests: rows
                    .into_iter()
                    .enumerate()
                    .filter_map(|(offset, row)| {
                        let (index, repo) = indexes.get_mut(&row.run)?;
                        let view = row.view(index)?;
                        Some((offset as u32, view, repo.clone()))
                    })
                    .collect(),
            };
            drop(statement);
            transaction.commit()?;
            Ok(batch)
        })
        .await
        .map_err(|e| e.to_string());
    super::connection::finish(connection, result).await
}

/// Only present predicates are emitted, so Run and request lookups use their existing indexes.
#[derive(Default)]
pub(super) struct Query {
    pub run: Option<crate::types::RunId>,
    pub id: Option<crate::types::RequestId>,
    pub repo: Option<std::path::PathBuf>,
    pub waiting: bool,
    pub session: Option<crate::types::SessionId>,
    pub statuses: Vec<crate::types::RequestStatus>,
    pub slice: Option<(Start, u32)>,
    pub newest_waiting: bool,
    /// The CLI's bounded list in newest Run order, never a Review page.
    pub list_limit: Option<u32>,
    /// Only these requests.
    pub ids: Option<Vec<crate::types::RequestId>>,
}

#[derive(Debug, Clone)]
pub(super) struct Row {
    pub id: crate::types::RequestId,
    pub run: crate::types::RunId,
    pub eval: crate::types::EvalId,
    pub data: String,
    pub execution: Option<String>,
    pub execution_id: Option<crate::types::ExecutionId>,
    pub claim: Option<(
        crate::types::RequestId,
        crate::types::ReviewerId,
        crate::types::Timestamp,
    )>,
    /// Its place in the order it was read in.
    pub mark: Mark,
}

pub(super) fn rows(db: &rusqlite::Connection, filter: &Query) -> Result<Vec<Row>, Error> {
    // The repository is saved as its path text; it becomes text only for the parameter.
    let (mut predicates, mut values): (Vec<String>, Vec<rusqlite::types::Value>) = [
        ("q.run_id", filter.run.as_ref().map(ToString::to_string)),
        ("q.id", filter.id.as_ref().map(ToString::to_string)),
        (
            "r.repo",
            filter.repo.as_deref().map(crate::platform::path_text),
        ),
        (
            "json_extract(q.data,'$.sessionId')",
            filter.session.as_ref().map(ToString::to_string),
        ),
    ]
    .into_iter()
    .filter_map(|(column, value)| Some((format!("{column}=?"), value?.into())))
    .unzip();
    if filter.waiting {
        predicates.push("q.status IN ('WAITING_HUMAN','DEFERRED')".into());
    }
    if let Some(ids) = &filter.ids {
        predicates.push("q.id IN (SELECT value FROM json_each(?))".into());
        values.push(serde_json::to_string(ids)?.into());
    }
    if !filter.statuses.is_empty() {
        let marks = vec!["?"; filter.statuses.len()].join(",");
        predicates.push(format!("q.status IN ({marks})"));
        values.extend(
            filter
                .statuses
                .iter()
                .map(|status| rusqlite::types::Value::from(status.as_str().to_owned())),
        );
    }
    // Each order is an index's, so a batch steps through only the requests it reads: Review
    // order is `request_listed`, newest Run first is the Runs' rowid and a Run's requests by
    // ordinal (`request_marks`). Requests of Runs listed at the same moment, which only
    // fixtures make, list by Run ID so the order stays one index. `after` selects what
    // follows a [`Mark`] in that order, with the values it binds.
    type After = fn(&Mark) -> (&'static str, Vec<rusqlite::types::Value>);
    let (order, after): (_, After) = if filter.run.is_some() {
        ("q.ordinal", |mark| {
            ("q.ordinal>?", vec![mark.ordinal.into()])
        })
    } else if filter.newest_waiting {
        ("q.listed DESC,q.run_id DESC,q.ordinal", |mark| {
            (
                "q.listed<=? AND (q.listed<? OR q.run_id<? OR (q.run_id=? AND q.ordinal>?))",
                vec![
                    mark.listed.clone().into(),
                    mark.listed.clone().into(),
                    mark.run_id.clone().into(),
                    mark.run_id.clone().into(),
                    mark.ordinal.into(),
                ],
            )
        })
    } else {
        ("r.rowid DESC,q.ordinal", |mark| {
            (
                "r.rowid<=? AND (r.rowid<? OR q.ordinal>?)",
                vec![mark.run.into(), mark.run.into(), mark.ordinal.into()],
            )
        })
    };
    let mut limit = "";
    if let Some(count) = filter.list_limit.filter(|_| filter.run.is_none()) {
        // Pick just the Runs that could have requests in this page. Every nonempty Run's
        // requests are admitted together. The last Run in the page may be partial; the
        // outer query preserves ordinal order and takes only as many as the limit permits.
        // This also skips arbitrarily many Runs with no requests.
        let scope = if let Some(repo) = &filter.repo {
            values.push(crate::platform::path_text(repo).into());
            "WHERE repo=?"
        } else {
            ""
        };
        predicates.push(format!(
            "r.rowid IN (
                SELECT rr.rowid FROM (
                    SELECT request_id FROM request_attempts {scope} ORDER BY sequence DESC LIMIT ?
                ) recent
                CROSS JOIN requests qq ON qq.id=recent.request_id
                CROSS JOIN runs rr ON rr.id=qq.run_id
            )"
        ));
        values.push(i64::from(count).into());
    }
    // Drive the bounded list by Run, then by request ordinal. Starting with requests
    // can make SQLite sort the entire newest Run for a short page.
    let from = if filter.list_limit.is_some() {
        "runs r CROSS JOIN requests q ON q.run_id=r.id"
    } else {
        "requests q JOIN runs r ON r.id=q.run_id"
    };
    if let Some(count) = filter.list_limit {
        values.push(i64::from(count).into());
        limit = " LIMIT ?";
    } else if let Some((start, count)) = &filter.slice {
        let offset = match start {
            Start::Position(offset) => *offset,
            Start::After(mark) => {
                let (predicate, bound) = after(mark);
                predicates.push(predicate.into());
                values.extend(bound);
                0
            }
        };
        values.push(i64::from(*count).into());
        values.push(i64::try_from(offset).unwrap_or(i64::MAX).into());
        limit = " LIMIT ? OFFSET ?";
    }
    let predicate = if predicates.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", predicates.join(" AND "))
    };
    let mut statement = db.prepare_cached(&format!(
        "SELECT q.id,q.run_id,q.data,e.data,h.id,h.claimed_by,h.claimed_at,q.eval_id,e.id,q.listed,r.rowid,q.ordinal
        FROM {from}
        LEFT JOIN executions e ON e.id=q.execution_id
        LEFT JOIN requests h ON h.id=json_extract(e.data,'$.provenance.requestId') AND h.claimed_by IS NOT NULL
        {predicate} ORDER BY {order}{limit}"
    ))?;
    #[cfg(test)]
    statement.reset_status(rusqlite::StatementStatus::VmStep);
    let rows = statement
        .query_map(rusqlite::params_from_iter(values), |row| {
            let id = row.get::<_, Option<crate::types::RequestId>>(4)?;
            let reviewer = row.get::<_, Option<crate::types::ReviewerId>>(5)?;
            let at = row.get::<_, Option<crate::types::Timestamp>>(6)?;
            Ok(Row {
                id: row.get(0)?,
                run: row.get(1)?,
                eval: row.get(7)?,
                data: row.get(2)?,
                execution: row.get(3)?,
                execution_id: row.get(8)?,
                claim: id
                    .zip(reviewer)
                    .zip(at)
                    .map(|((id, reviewer), at)| (id, reviewer, at)),
                mark: Mark {
                    listed: row.get(9)?,
                    run: row.get(10)?,
                    run_id: row.get(1)?,
                    ordinal: row.get(11)?,
                },
            })
        })?
        .collect::<Result<_, _>>()?;
    #[cfg(test)]
    crate::performance::sql_steps(statement.reset_status(rusqlite::StatementStatus::VmStep));
    Ok(rows)
}

/// Saved definitions are decoded once per Run and indexed by position, never copied whole.
/// First duplicate Eval wins, matching SQLite's former json_each lookup; missing/null
/// definitions remain absent.
pub(super) struct DefinitionIndex {
    graph: Option<Arc<Graph>>,
    evals: HashMap<crate::types::EvalId, usize>,
    /// The copies handed out so far, when each view keeps its own ([`Place::Own`]).
    copies: Option<Copies>,
}
#[derive(Default)]
struct Copies {
    evals: HashMap<usize, Arc<super::definitions::Eval>>,
    artifacts: HashMap<crate::types::ArtifactName, Arc<super::definitions::Artifact>>,
}
impl DefinitionIndex {
    /// The views share the Run's graph: an opened Run's, read as one.
    pub fn new(run: &super::Run) -> Self {
        let graph = run.definitions.share();
        let mut evals = HashMap::new();
        for (position, eval) in graph.iter().flat_map(|graph| graph.evals()).enumerate() {
            evals.entry(eval.id.clone()).or_insert(position);
        }
        Self {
            graph,
            evals,
            copies: None,
        }
    }
    /// Each view keeps copies of its own eval and Artifact, shared only by the views of this
    /// read: requests read apart from their Runs.
    fn apart(run: &super::Run) -> Self {
        Self {
            copies: Some(Copies::default()),
            ..Self::new(run)
        }
    }
    /// No definitions: the views show their requests alone.
    fn none() -> Self {
        Self {
            graph: None,
            evals: HashMap::new(),
            copies: None,
        }
    }
    fn definition(
        &mut self,
        eval: &crate::types::EvalId,
        artifact: &crate::types::ArtifactName,
    ) -> Option<RequestDefinition> {
        let graph = self.graph.as_ref()?;
        let saved = graph.artifact(artifact)?;
        let position = *self.evals.get(eval)?;
        Some(RequestDefinition(match &mut self.copies {
            None => Place::Graph {
                graph: graph.clone(),
                eval: position,
                artifact: artifact.clone(),
            },
            Some(copies) => Place::Own {
                eval: copies
                    .evals
                    .entry(position)
                    .or_insert_with(|| Arc::new(graph.evals()[position].clone()))
                    .clone(),
                artifact: copies
                    .artifacts
                    .entry(artifact.clone())
                    .or_insert_with(|| Arc::new(saved.clone()))
                    .clone(),
            },
        }))
    }
}
impl Row {
    pub fn view(&self, index: &mut DefinitionIndex) -> Option<RequestView> {
        let request = super::unreadable::evidence::<Request>("request", &self.data)?;
        let execution = self
            .execution
            .as_deref()
            .and_then(|data| super::unreadable::evidence("execution", data));
        Some(self.with_evidence(index, request, execution))
    }
    /// The request's view and why any of its records do not read. A request that does not read
    /// has no view; an execution that does not read leaves the view without it.
    pub fn read(
        &self,
        index: &mut DefinitionIndex,
    ) -> (Option<RequestView>, Vec<super::Unreadable>) {
        let mut unreadable = Vec::new();
        let execution = self
            .execution
            .as_deref()
            .zip(self.execution_id.as_ref())
            .and_then(|(data, id)| {
                super::unreadable::decode("execution", id, data)
                    .map_err(|record| unreadable.push(record))
                    .ok()
            });
        let view = super::unreadable::decode::<Request>("request", &self.id, &self.data)
            .map_err(|record| unreadable.push(record))
            .ok()
            .map(|request| self.with_evidence(index, request, execution));
        (view, unreadable)
    }
    fn with_evidence(
        &self,
        index: &mut DefinitionIndex,
        request: Request,
        execution: Option<Execution>,
    ) -> RequestView {
        let definition = index.definition(&self.eval, &request.target);
        RequestView {
            request: Arc::new(request),
            definition,
            execution: execution.map(Arc::new),
            claim: self.claim.as_ref().map(|(id, reviewer, at)| HumanClaim {
                request_id: id.clone(),
                reviewer: reviewer.clone(),
                claimed_at: *at,
            }),
        }
    }
}

/// Both selected-Run view shapes from the same short read transaction and decoded rows.
pub async fn read_run_requests(
    state: &Path,
    id: &str,
) -> Result<(super::RunView, Vec<RequestView>), String> {
    read_run_requests_by_id(state, &id.parse()?).await
}

/// Both selected-Run view shapes for an already validated Run ID.
pub async fn read_run_requests_by_id(
    state: &Path,
    id: &crate::types::RunId,
) -> Result<(super::RunView, Vec<RequestView>), String> {
    let state = state.to_path_buf();
    let id = id.clone();
    crate::task::joined(
        tokio::task::spawn_blocking(move || {
            let mut reader = super::reader::Reader::default();
            reader
                .snapshot(&state, |db, cache, state| {
                    cache.selected(db, state, &id, true)
                })?
                .ok_or_else(|| "Run not found.".into())
        })
        .await,
    )
    .map_err(|error| error.to_string())?
}
