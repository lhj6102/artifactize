//! Review workspace reads, independent of the Verify workspace's browse filters.
use artifactize_core::{
    monitor,
    review::{self, search},
    runs,
};
use serde::Serialize;
use specta::Type;

use super::HumanView;
use crate::{
    App, Failure,
    browse::{Completion, PathKey},
    ids::{NodeKey, RequestKey, RunKey},
    status::Mark,
};

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ReviewTarget {
    pub run: RunKey,
    /// The reviewed eval's node in the Run's graph.
    pub node: NodeKey,
    /// The node of the Artifact that declares that eval, which Verify opens with it.
    pub artifact: NodeKey,
}

impl From<artifactize_core::review::Target> for ReviewTarget {
    fn from(target: artifactize_core::review::Target) -> Self {
        let artifact = match monitor::Target::from(&target.node) {
            // An eval id is its Artifact's name, `/`, and the eval's own id.
            monitor::Target::Eval(eval) => {
                let (artifact, _) = eval
                    .as_str()
                    .split_once('/')
                    .expect("an eval id names its Artifact");
                crate::graph::node_id(&artifact.parse().expect("an eval id's Artifact is a name"))
            }
            _ => target.node.clone().into(),
        };
        Self {
            run: target.run.into(),
            node: target.node.into(),
            artifact,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ReviewMatch {
    pub id: RequestKey,
    pub target: ReviewTarget,
    /// Distinct Runs currently waiting on this Human execution, newest first.
    pub waiting_runs: Vec<RunKey>,
    pub title: String,
    pub eval: String,
    pub worktree: PathKey,
    pub project: String,
    pub project_key: PathKey,
    pub branch: String,
    pub age: String,
    pub mark: Mark,
    pub claimant: Option<String>,
    pub mine: bool,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ReviewPage {
    pub reviews: Vec<ReviewMatch>,
    pub next: Option<u32>,
}

/// A page of Review results; `start` is the `next` cursor of the previous page of this query.
#[tauri::command]
#[specta::specta]
pub async fn human_search(
    app: tauri::State<'_, App>,
    query: String,
    start: Option<u32>,
) -> Result<ReviewPage, Failure> {
    let start = start.unwrap_or(0);
    let parsed = query
        .parse::<search::Query>()
        .map_err(Failure::Invalid)?
        .for_places()
        .for_live_repositories();
    let page = app
        .human
        .searches
        .read(query, start, search_page(&app, &parsed, start))
        .await?;
    app.human.searches.watch(&page);
    Ok(page)
}

async fn search_page(app: &App, parsed: &search::Query, start: u32) -> Result<ReviewPage, Failure> {
    // Observe saved workspaces even if the current filter or a missing directory
    // hides every review from them. Restoring a directory need not update SQLite.
    if start == 0
        && let Ok(workspaces) = runs::workspaces(&app.launch.state).await
    {
        app.human.searches.watch_workspaces(workspaces);
    }
    let found = search::search(
        &app.launch.state,
        parsed,
        &app.launch.reviewer,
        u64::from(start),
    )
    .await
    .map_err(Failure::Read)?;
    let now = time::OffsetDateTime::now_utc();
    let reviews = found
        .requests
        .into_iter()
        .map(|(view, entry)| {
            let request = &view.request;
            let label = entry.label.unwrap_or_default();
            ReviewMatch {
                id: request.id.clone().into(),
                target: artifactize_core::review::Target::from(request.as_ref()).into(),
                waiting_runs: entry.waiting_runs.into_iter().map(Into::into).collect(),
                title: request.title.clone(),
                eval: entry.eval,
                worktree: PathKey::new(&entry.repository),
                project: label.project,
                project_key: PathKey::new(
                    label
                        .project_key
                        .as_ref()
                        .map_or(entry.repository.as_path(), |project| project.path()),
                ),
                branch: label.branch,
                age: monitor::duration(
                    now - request.started_at.unwrap_or(request.created_at).time(),
                ),
                mark: monitor::Status::from(entry.status).into(),
                claimant: entry.claim.reviewer().map(str::to_owned),
                mine: matches!(entry.claim, search::Claim::Mine(_)),
            }
        })
        .collect();
    Ok(ReviewPage {
        reviews,
        next: found
            .next
            .map(u32::try_from)
            .transpose()
            .map_err(|error| Failure::Read(error.to_string()))?,
    })
}

/// Number of Human reviews waiting for a person, claimed or not, independent of the Pane
/// filter.
#[tauri::command]
#[specta::specta]
pub async fn human_waiting_count(app: tauri::State<'_, App>) -> Result<u32, Failure> {
    let query = search::DEFAULT
        .parse::<search::Query>()
        .expect("the Review waiting query parses")
        .for_live_repositories();
    let count = search::count(&app.launch.state, &query, &app.launch.reviewer)
        .await
        .map_err(Failure::Read)?;
    u32::try_from(count).map_err(|error| Failure::Read(error.to_string()))
}

/// Complete the current Review query term using the library's grammar and suggestions.
#[tauri::command]
#[specta::specta]
pub async fn human_search_complete(
    app: tauri::State<'_, App>,
    query: String,
) -> Result<Completion, Failure> {
    let reply = search::suggest_places(&app.launch.state, &query, &app.launch.reviewer)
        .await
        .map_err(Failure::Invalid)?;
    Ok(Completion {
        keep: reply.keep,
        candidates: reply.candidates,
    })
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct OpenReview {
    pub view: HumanView,
    pub outside_filter: bool,
    pub outside_reason: Option<String>,
}

/// Open the exact review ID even when the saved filter would not list it.
#[tauri::command]
#[specta::specta]
pub async fn human_open_reference(
    app: tauri::State<'_, App>,
    id: RequestKey,
    query: String,
) -> Result<OpenReview, Failure> {
    let id = id.into_inner();
    let query = query
        .parse::<search::Query>()
        .map(|query| query.for_places().for_live_repositories());
    let generation = app.generation.current();
    let (number, opened) = app
        .human
        .reads
        .numbered(async {
            let exact = || review::request(&app.launch.state, &id);
            let (exact, reason) = match query {
                Ok(query) => {
                    match search::open(&app.launch.state, &id, &query, &app.launch.reviewer).await {
                        Ok(opened) => (opened.view, opened.outside_reason),
                        Err(error) => (
                            exact().await?,
                            Some(format!("The current filter could not be checked: {error}")),
                        ),
                    }
                }
                Err(_) => (
                    exact().await?,
                    Some("The current filter is incomplete or invalid.".into()),
                ),
            };
            let review = review::resolve(&app.launch.state, exact).await?;
            Ok::<_, String>((super::ReadReview::new(generation, review), reason))
        })
        .await;
    let (views, outside_reason) = opened.map_err(Failure::Read)?;
    let view = super::loaded(&app, number, views, true).await?;
    Ok(OpenReview {
        view: super::show(&app, number, &view),
        outside_filter: outside_reason.is_some(),
        outside_reason,
    })
}
