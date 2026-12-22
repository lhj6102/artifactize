//! The shared Human Detail's backend: the open request as the terminal review shows it, and
//! claim, tool, submit and release through the same [`Job`]s as `artifactize review`.
//!
//! Only these jobs write. Drafts live in the frontend; a submission sends their values and
//! the review's own [`Form`] turns them into the result, so typed fields, coercion and local
//! errors are the terminal's.
pub mod draft;
mod draft_queue;
mod jobs;
pub mod log;
pub mod search;
mod searches;
mod verdict;

pub use jobs::Caller;
pub(crate) use jobs::Lease;
use jobs::{Action, Jobs};
pub use verdict::Verdict;

use crate::surface::ids::{JobId, RequestKey, RunKey};
use crate::surface::{
    App, Failure,
    browse::PathKey,
    detail::{Field, ResultEntry},
    status::Mark,
    viewer,
};
use crate::{
    config::{HumanToolKind, ToolName},
    inspect::{Request, RequestView},
    monitor,
    review::{self, HumanClaim, Job, Outcome},
    tools::human::CommandLine,
    types::{RequestId, RunId},
};
use serde::Serialize;
use specta::Type;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
};
use time::OffsetDateTime;
use tokio_util::sync::CancellationToken;

/// Resolved command lines of a request's tools, by tool name.
type Commands = BTreeMap<ToolName, Result<CommandLine, String>>;
/// What resolving a request's tool commands answered: them, or why it could not.
type Resolved = Result<Commands, String>;

/// Request reads numbered in the order their database reads ran, the waiting stack's
/// included: of two views of a request, the one with the higher number is the newer.
/// Reads answer in any order, so a read that answers late never replaces a newer view.
#[derive(Default)]
pub(crate) struct Reads(tokio::sync::Mutex<u32>);

impl Reads {
    /// Run the database read `read` after the reads numbered before it; its number and what
    /// it read.
    pub(crate) async fn numbered<T>(&self, read: impl Future<Output = T>) -> (u32, T) {
        let mut last = self.0.lock().await;
        let value = read.await;
        *last += 1;
        (*last, value)
    }
}

/// Keep the referenced request for the header and Back link, and its owner for review actions.
#[derive(Clone)]
struct ReadReview {
    generation: u32,
    exact: RequestView,
    owner: RequestView,
    waiting_runs: Vec<RunId>,
}

impl ReadReview {
    fn new(
        generation: u32,
        review::Review {
            exact,
            owner,
            waiting_runs,
        }: review::Review,
    ) -> Self {
        Self {
            generation,
            exact,
            owner,
            waiting_runs,
        }
    }
}

/// Per-app review state: what is cached for drawing, running jobs, claims taken here, and
/// the Tool log every run logs to.
pub struct Reviews {
    /// The newest read view of each opened request and its read's number, for redraws
    /// without a read.
    views: Mutex<BTreeMap<RequestId, (u32, ReadReview)>>,
    /// Numbers every read of requests.
    pub(crate) reads: Reads,
    searches: searches::Searches,
    /// Resolved tool command lines, resolved once per request and again after each run.
    commands: Mutex<BTreeMap<RequestId, Resolved>>,
    jobs: Jobs,
    drafts: draft_queue::DraftQueue,
    /// A shutdown snapshot must not race the database claim or its local ownership record.
    pub claim_gate: tokio::sync::Mutex<()>,
    /// Claims this app took and has neither submitted nor released.
    taken: Mutex<BTreeMap<RequestId, HumanClaim>>,
    log: review::log::Sink,
    /// The Tool log of each review a run logged to, until it is submitted, and of each
    /// Artifact whose tool ran without a review, while the app runs.
    logs: Mutex<Logs>,
    log_settlement: tokio::sync::Notify,
    /// The Tool log's receiving end, until the app starts forwarding it.
    events: Mutex<Option<review::log::Events>>,
}

#[derive(Default)]
struct Logs {
    open: BTreeMap<review::log::Key, review::log::ToolLog>,
    /// A queued Start can still arrive after the submission's invalidation.
    settled: BTreeSet<RequestId>,
}

impl Default for Reviews {
    fn default() -> Self {
        Self::new(review::log::Sink::with_viewer_launch)
    }
}

impl Reviews {
    pub(super) fn new(launch: fn(review::log::Sink) -> review::log::Sink) -> Self {
        let (log, events) = review::log::channel();
        let log = launch(log);
        Self {
            views: Mutex::default(),
            reads: Reads::default(),
            searches: searches::Searches::default(),
            commands: Mutex::default(),
            jobs: Jobs::default(),
            drafts: draft_queue::DraftQueue::default(),
            claim_gate: tokio::sync::Mutex::default(),
            taken: Mutex::default(),
            log,
            logs: Mutex::default(),
            log_settlement: tokio::sync::Notify::new(),
            events: Mutex::new(Some(events)),
        }
    }
}

impl Reviews {
    /// The Tool log's events, for the one forwarder of this app.
    pub fn take_events(&self) -> Option<review::log::Events> {
        self.events.lock().expect("events lock").take()
    }

    /// The sink every tool run of this app logs to.
    pub(crate) fn log(&self) -> &review::log::Sink {
        &self.log
    }

    /// Take `events` into each Tool log; answer the logs they changed.
    pub(crate) fn logged(&self, events: Vec<review::log::Event>) -> Vec<log::KeyedLog> {
        let mut logs = self.logs.lock().expect("logs lock");
        let mut changed = BTreeSet::new();
        for event in events {
            if matches!(&event.key, review::log::Key::Review(id) if logs.settled.contains(id)) {
                continue;
            }
            let log = logs.open.entry(event.key.clone()).or_default();
            if !log.entries().is_empty() || matches!(event.kind, review::log::Kind::Start { .. }) {
                changed.insert(event.key.clone());
            }
            log.apply(event);
        }
        changed
            .into_iter()
            .map(|key| log::keyed_log(&key, &logs.open[&key]))
            .collect()
    }

    fn clear_log(&self, id: &RequestId) -> Option<log::KeyedLog> {
        let mut logs = self.logs.lock().expect("logs lock");
        logs.settled.insert(id.clone());
        let key = review::log::Key::from(id);
        logs.open
            .remove(&key)
            .map(|_| log::keyed_log(&key, &review::log::ToolLog::default()))
    }

    pub fn review_status_changed(&self) {
        self.log_settlement.notify_one();
    }

    pub(crate) async fn wait_for_review_status(&self) {
        self.log_settlement.notified().await;
    }

    /// Read the authoritative review after a commit in any process, not just this window.
    pub(crate) async fn clear_settled_logs(&self, state: &std::path::Path) -> Vec<log::KeyedLog> {
        let ids: Vec<_> = self
            .logs
            .lock()
            .expect("logs lock")
            .open
            .keys()
            .filter_map(|key| match key {
                review::log::Key::Review(id) => Some(id.clone()),
                review::log::Key::Artifact { .. } => None,
            })
            .collect();
        let mut cleared = Vec::new();
        for id in ids {
            if review::request(state, &id).await.is_ok_and(|view| {
                matches!(
                    view.request.status(),
                    crate::types::RequestStatus::Green | crate::types::RequestStatus::Red
                )
            }) && let Some(log) = self.clear_log(&id)
            {
                cleared.push(log);
            }
        }
        cleared
    }

    /// Forget everything read from a replaced state and cancel its jobs.
    pub fn reset(&self) {
        self.cancel_all();
        *self.logs.lock().expect("logs lock") = Logs::default();
        self.views.lock().expect("views lock").clear();
        self.commands.lock().expect("commands lock").clear();
        self.taken.lock().expect("taken lock").clear();
    }

    pub async fn drain_drafts(&self) -> draft_queue::Drained<'_> {
        self.drafts.drain().await
    }

    pub fn invalidate_searches(&self) {
        self.searches.invalidate();
    }

    pub fn review_worktrees_changed(&self) -> bool {
        self.searches.rescan()
    }

    pub fn cancel_all(&self) {
        self.jobs.cancel_all();
    }

    pub(crate) fn start_artifact(&self, caller: Caller, job: JobId) -> Result<Lease, Failure> {
        self.jobs.register(caller, job, Action::Tool)
    }

    /// Freshen the cached views of requests the waiting stack read as read number `read`, so
    /// a review opened from it shows the claims and states the stack shows.
    pub(crate) fn remember(
        &self,
        generation: u32,
        read: u32,
        views: impl IntoIterator<Item = (RequestView, Vec<RunId>)>,
    ) {
        for (view, waiting_runs) in views {
            let id = view.request.id.clone();
            self.keep(
                read,
                id,
                ReadReview {
                    generation,
                    exact: view.clone(),
                    owner: view,
                    waiting_runs,
                },
            );
        }
    }

    fn keep(&self, read: u32, id: RequestId, view: ReadReview) {
        let mut cached = self.views.lock().expect("views lock");
        if cached.get(&id).is_none_or(|(newest, _)| *newest < read) {
            cached.insert(id, (read, view));
        }
    }

    fn took(&self, claim: HumanClaim) {
        self.taken
            .lock()
            .expect("taken lock")
            .insert(claim.request_id.clone(), claim);
    }

    fn forget_claim(&self, id: &RequestId) {
        self.taken.lock().expect("taken lock").remove(id);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Stage {
    /// Waiting and not claimed by this reviewer: read-only until claimed.
    Claim,
    /// Claimed by this reviewer.
    Review,
    Completed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ToolKind {
    /// Starts a program and returns at once.
    Launch,
    /// Waits and captures the output.
    Output,
    /// Opens the Artifact Viewer.
    Viewer,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ToolView {
    pub name: String,
    /// The Artifact that declares it, and its name there: `open` of `notes` is `open_notes`.
    pub artifact: String,
    pub operation: String,
    pub kind: ToolKind,
    pub description: String,
    /// What running it does: the resolved command line, or a builtin's action.
    pub action: String,
    /// Why the command could not be resolved; it is shown as declared.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Claimant {
    pub reviewer: String,
    pub mine: bool,
}

/// One request in the shared Human Detail.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HumanView {
    pub id: RequestKey,
    /// Draft and Tool log events use this original request ID, including for followers.
    pub owner: RequestKey,
    pub target: search::ReviewTarget,
    /// Distinct Runs currently waiting on this Human execution, newest first.
    pub waiting_runs: Vec<RunKey>,
    pub notes: Option<String>,
    pub title: String,
    /// The Artifact the reviewed eval belongs to: its tools come first.
    pub artifact: String,
    /// The worktree its tools run in, as [`BranchView`](super::browse::BranchView) names it.
    pub workspace: Option<PathKey>,
    /// Status, claim and waiting time in one line.
    pub meta: String,
    /// For a follower: which request and repository its actions go to.
    pub shared: Option<String>,
    pub instruction: Vec<crate::surface::detail::InstructionPart>,
    /// Identifiers, the repository, the claim and the raw owner schemas.
    pub technical: Vec<Field>,
    pub mark: Mark,
    pub stage: Stage,
    pub claim: Option<Claimant>,
    pub reviewer: String,
    pub tools: Vec<ToolView>,
    /// A Human definition is recorded; without one, tools and schemas are unknown.
    pub recorded: bool,
    /// A completed request's status and result, or its error.
    pub result: Option<String>,
    /// A completed request's verdict and fields by name, the form's constants left out.
    pub completed: Option<Vec<ResultEntry>>,
    /// The state generation it was read from; a newer one means it no longer applies.
    pub generation: u32,
    /// The number of the read it shows: a view of a lower number was read before it, and
    /// never replaces it.
    pub read: u32,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    pub text: String,
    pub error: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub viewer: Option<crate::surface::viewer::ViewerLaunch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graph: Option<crate::surface::browse::BranchKey>,
}

impl From<(String, bool)> for Notice {
    fn from((text, error): (String, bool)) -> Self {
        Self {
            text,
            error,
            viewer: None,
            graph: None,
        }
    }
}

/// What a Human action left: its notice and the request as it now stands.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Acted {
    pub notice: Notice,
    pub view: Option<HumanView>,
}

pub(crate) fn kind(kind: HumanToolKind) -> ToolKind {
    match kind {
        HumanToolKind::Launch => ToolKind::Launch,
        HumanToolKind::Output => ToolKind::Output,
        HumanToolKind::Viewer => ToolKind::Viewer,
    }
}

/// A settled result as its reviewer entered it: the verdict, then its issues.
fn completed(request: &Request) -> Option<Vec<ResultEntry>> {
    let result = request.result()?;
    let verdict = Verdict::from(result.verdict());
    let mut entries = vec![ResultEntry::Text {
        key: "verdict".to_owned(),
        text: match verdict {
            Verdict::Green => "GREEN",
            Verdict::Red => "RED",
        }
        .to_owned(),
    }];
    entries.extend(crate::surface::detail::issue_entries(&result.issues()));
    Some(entries)
}

fn view(
    read_review: &ReadReview,
    reviewer: &str,
    commands: Option<&Resolved>,
    read: u32,
    now: OffsetDateTime,
) -> HumanView {
    let owner = &read_review.owner;
    let exact = &read_review.exact;
    let waiting_runs = &read_review.waiting_runs;
    let generation = read_review.generation;
    let request = &owner.request;
    let settled = !request.status().is_human_wait();
    let claim = owner.claim.as_ref().map(|claim| Claimant {
        reviewer: claim.reviewer.to_string(),
        mine: claim.reviewer.as_str() == reviewer,
    });
    HumanView {
        id: exact.request.id.clone().into(),
        owner: request.id.clone().into(),
        target: review::Target::from(exact.request.as_ref()).into(),
        waiting_runs: waiting_runs.iter().cloned().map(Into::into).collect(),
        notes: request.review_notes.clone(),
        title: format!("{} · {}", exact.request.eval_id, exact.request.title),
        artifact: request.target.to_string(),
        workspace: request
            .human_definition
            .as_ref()
            .and_then(|definition| definition.repo.value())
            .map(|repo| PathKey::new(repo)),
        meta: review::meta(owner, reviewer, now),
        shared: review::shared(exact),
        instruction: crate::surface::detail::instruction(&review::instruction(request)),
        technical: review::technical_with_waiting(exact, reviewer, waiting_runs)
            .into_iter()
            .map(|(key, value)| Field {
                key: key.into(),
                value,
            })
            .collect(),
        mark: monitor::Status::from(request.status()).into(),
        stage: match review::stage(owner, reviewer) {
            review::Stage::Completed => Stage::Completed,
            review::Stage::Review => Stage::Review,
            review::Stage::Claim => Stage::Claim,
        },
        claim,
        reviewer: reviewer.to_owned(),
        tools: review::tools(request)
            .into_iter()
            .map(|tool| {
                // Every tool carries why its commands could not be resolved at all.
                let (resolved, failed) = match commands {
                    Some(Ok(commands)) => (commands.get(&tool.name), None),
                    Some(Err(error)) => (None, Some(error.clone())),
                    None => (None, None),
                };
                ToolView {
                    action: tool.action(resolved),
                    error: failed
                        .or_else(|| resolved.and_then(|resolved| resolved.as_ref().err().cloned())),
                    operation: tool.operation().to_owned(),
                    artifact: tool.artifact.to_string(),
                    name: tool.name.to_string(),
                    kind: kind(tool.kind),
                    description: tool.description,
                }
            })
            .collect(),
        recorded: request.human_definition.is_some(),
        result: settled.then(|| format!("{}\n{}", request.status(), review::outcome_text(request))),
        completed: settled.then(|| completed(request)).flatten(),
        generation,
        read,
    }
}

/// Reserve the original review's write order before reading form data or taking action.
pub(crate) async fn draft_turns(
    app: &App,
    ids: &[RequestId],
) -> Result<draft_queue::Turns, Failure> {
    app.human
        .drafts
        .enter(async {
            let state = &app.launch.state;
            let mut owners = Vec::with_capacity(ids.len());
            for id in ids {
                let review::Review { owner, .. } =
                    review::read(state, id).await.map_err(Failure::Read)?;
                owners.push(owner.request.id.clone());
            }
            Ok(owners)
        })
        .await
}

/// Read the exact request and its actionable owner under the same read sequence number.
async fn read(app: &App, id: &RequestId) -> Result<(u32, ReadReview), Failure> {
    read_review(app, id, false).await
}

async fn read_review(
    app: &App,
    id: &RequestId,
    refresh: bool,
) -> Result<(u32, ReadReview), Failure> {
    let state = &app.launch.state;
    let generation = app.generation.current();
    let (number, views) = app.human.reads.numbered(review::read(state, id)).await;
    let review = ReadReview::new(generation, views.map_err(Failure::Read)?);
    Ok((number, loaded(app, number, review, refresh).await?))
}

async fn loaded(
    app: &App,
    number: u32,
    read: ReadReview,
    refresh: bool,
) -> Result<ReadReview, Failure> {
    let view = &read.owner;
    // Resolve what each tool runs once per request, so the Tools pane shows what runs.
    let resolve = view.request.status().is_human_wait()
        && view.request.human_definition.is_some()
        && (refresh
            || !app
                .human
                .commands
                .lock()
                .expect("commands lock")
                .contains_key(&view.request.id));
    let commands = if resolve {
        Some(crate::human::preview_tool_commands(view.request.clone()).await)
    } else {
        None
    };
    app.generation
        .if_current(read.generation, || {
            if let Some(commands) = commands {
                app.human
                    .commands
                    .lock()
                    .expect("commands lock")
                    .insert(view.request.id.clone(), commands);
            }
            app.human
                .keep(number, read.exact.request.id.clone(), read.clone());
        })
        .ok_or_else(|| {
            Failure::Read("The state was replaced while reading the review; reopen it.".into())
        })?;
    Ok(read)
}

/// The review of `request`, read as read number `read`.
fn show(app: &App, read: u32, request: &ReadReview) -> HumanView {
    let commands = app
        .generation
        .if_current(request.generation, || {
            app.human
                .commands
                .lock()
                .expect("commands lock")
                .get(&request.owner.request.id)
                .cloned()
        })
        .flatten();
    view(
        request,
        app.launch.reviewer.as_str(),
        commands.as_ref(),
        read,
        OffsetDateTime::now_utc(),
    )
}

/// Open request `id` in the shared Human Detail. `reload: false` redraws the last read view
/// (its waiting time) without reading the state.
pub async fn human_open(app: &App, id: RequestKey, reload: bool) -> Result<HumanView, Failure> {
    let id = id.into_inner();
    let cached = (!reload)
        .then(|| {
            app.human
                .views
                .lock()
                .expect("views lock")
                .get(&id)
                .cloned()
        })
        .flatten();
    let (number, request) = match cached {
        Some(cached) => cached,
        None => read_review(app, &id, reload).await?,
    };
    Ok(show(app, number, &request))
}

async fn run_job(app: &App, work: Job, cancel: CancellationToken) -> Outcome {
    work.run(
        app.launch.state.clone(),
        app.launch.reviewer.clone(),
        cancel,
        app.human.log.clone(),
    )
    .await
}

/// Claim request `id` for this reviewer; nothing else claims. A claim of this window is offered
/// for release on quit, whichever screen took it.
pub async fn human_claim(
    app: &App,
    caller: Caller,
    id: RequestKey,
    job: JobId,
) -> Result<Acted, Failure> {
    let id = id.into_inner();
    let mut work = app.human.jobs.register(caller, job, Action::Ordinary)?;
    // Someone else's claim, or a settled request, is refused in the library's words.
    let (_, views) = work.prepare(read(app, &id)).await?;
    let view = views.owner;
    review::actionable(Some(&view), &app.launch.reviewer).map_err(Failure::Action)?;
    let owner = view.request.id.clone();
    work.admit(vec![owner.clone()])?;
    let outcome = {
        let _settling = tokio::select! {
            biased;
            () = work.cancel.cancelled() => return Err(Failure::Action("Review action cancelled.".into())),
            gate = app.human.claim_gate.lock() => gate,
        };
        if app.closing.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Action("This window is closing.".into()));
        }
        work.ready().await?;
        let outcome = run_job(app, Job::Claim { id: owner }, work.cancel.clone()).await;
        if let Outcome::Claimed {
            result: Ok((claim, true)),
        } = &outcome
        {
            app.human.took(claim.clone());
        }
        outcome
    };
    acted(app, &id, outcome).await
}

async fn acted(app: &App, id: &RequestId, outcome: Outcome) -> Result<Acted, Failure> {
    let notice = outcome.notice().into();
    Ok(Acted {
        notice,
        view: read(app, id)
            .await
            .ok()
            .map(|(number, request)| show(app, number, &request)),
    })
}

/// Run tool `tool` of request `id`; job number `job` cancels it. The run needs this
/// reviewer's claim on a request that still waits and unchanged declarations. What it prints
/// arrives as [`log::HumanToolLog`] events while it runs; a launch tool answers at once and its
/// program's output keeps arriving until it exits.
pub async fn human_run(
    app: &App,
    caller: Caller,
    id: RequestKey,
    tool: String,
    job: JobId,
) -> Result<Notice, Failure> {
    let id = id.into_inner();
    let tool: ToolName = tool.parse().map_err(Failure::Missing)?;
    let mut work = app.human.jobs.register(caller, job, Action::Tool)?;
    let request = work
        .prepare(guard(app, &id, review::review_refusal))
        .await?;
    let owner = request.request.id.clone();
    work.admit(vec![owner.clone()])?;
    work.ready().await?;
    let outcome = run_job(
        app,
        Job::Run {
            id: owner.clone(),
            tool,
            claim: false,
        },
        work.cancel.clone(),
    )
    .await;
    // Declarations may have changed; resolve the commands again for the next run.
    app.human
        .commands
        .lock()
        .expect("commands lock")
        .remove(&owner);
    hand_off(app, outcome, viewer::Source::Review(owner), work)
}

/// What a finished tool run says, with the graph or the viewer it left for the host to open.
pub(super) fn hand_off(
    app: &App,
    mut outcome: Outcome,
    source: viewer::Source,
    work: Lease,
) -> Result<Notice, Failure> {
    let mut notice: Notice = outcome.notice().into();
    if let Outcome::Ran {
        result: Ok(result), ..
    } = &mut outcome
        && let Some((place, log)) = result.take_graph_launch()
    {
        notice.graph = Some(crate::surface::browse::BranchKey::new(&place));
        log.end(review::log::End::Launched);
    }
    notice.viewer = viewer::launch(app, &mut outcome, source, work)?;
    Ok(notice)
}

/// Cancel running job `job`: a tool, or a submission's fingerprint recheck.
pub fn human_cancel(app: &App, caller: Caller, job: JobId) {
    app.human.jobs.cancel(caller.clone(), job);
    app.viewers.cancel_job(&caller, job);
}

/// Where a submission's settled result stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Settled {
    /// Settled locally and, with a review store configured, published to it.
    Published,
    /// Settled locally, but publishing it failed: the result stands and is never submitted
    /// again; the notice says what failed.
    SavedLocally,
}

/// A settled submission: how it stands, its notice and the completed request.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Submitted {
    pub settled: Settled,
    pub notice: Notice,
    pub view: Option<HumanView>,
}

/// The request recorded for request `id` when it was opened.
/// A rule of the library's (`review::review_refusal`, `release_refusal`) applied to the request
/// as it stands now: its refusal is the failure, so every interface refuses in the same words.
async fn guard(
    app: &App,
    id: &RequestId,
    rule: fn(Option<&RequestView>, &crate::types::ReviewerId) -> Option<String>,
) -> Result<RequestView, Failure> {
    let (_, views) = read(app, id).await?;
    let view = views.owner;
    match rule(Some(&view), &app.launch.reviewer) {
        Some(refusal) => Err(Failure::Action(refusal)),
        None => Ok(view),
    }
}

/// Submit `verdict` with `issues` for request `id` and publish it like `request submit`: GREEN
/// with none, RED with at least one, or it fails as `invalid` and the request keeps waiting.
pub async fn human_submit(
    app: &App,
    caller: Caller,
    id: RequestKey,
    verdict: Verdict,
    issues: Vec<String>,
    job: JobId,
) -> Result<Submitted, Failure> {
    let id = id.into_inner();
    let work = app.human.jobs.register(caller, job, Action::Finish)?;
    let turn = work
        .prepare(draft_turns(app, std::slice::from_ref(&id)))
        .await?;
    let owner = &turn.owners[0];
    let request = guard(app, owner, review::review_refusal).await?;
    let result = crate::human::Submission::new(verdict.into(), issues).map_err(Failure::Invalid)?;
    submit(
        app,
        work,
        id,
        request.request.id.clone(),
        review::Answer::ExplicitWithoutDraft(result),
        turn,
    )
    .await
}

async fn submit(
    app: &App,
    mut work: Lease,
    id: RequestId,
    owner: RequestId,
    answer: review::Answer,
    turn: draft_queue::Turns,
) -> Result<Submitted, Failure> {
    work.admit(vec![owner.clone()])?;
    app.viewers.cancel_review(&owner);
    work.ready().await?;
    let answer = match answer {
        review::Answer::SavedDraft => {
            let draft = review::read_draft(&app.launch.state, &owner, &app.launch.reviewer)
                .await
                .map_err(Failure::Read)?
                .unwrap_or_default();
            review::Answer::PreparedDraft(draft)
        }
        answer => answer,
    };
    // Keep the queue only until Submit takes its answer. Edits during the fingerprint check
    // may still change it; the library compares the submitted snapshot at settlement.
    drop(turn);
    let outcome = run_job(
        app,
        Job::Submit {
            id: owner.clone(),
            answer,
            claim: false,
        },
        work.cancel.clone(),
    )
    .await;
    let settled = match &outcome {
        Outcome::Submitted {
            result: Err(error), ..
        } => return Err(Failure::Invalid(error.clone())),
        Outcome::SavedLocally { .. } => Settled::SavedLocally,
        Outcome::Submitted { result: Ok(_), .. } => Settled::Published,
        other => unreachable!("a submit job ends in Submitted or SavedLocally, not {other:?}"),
    };
    app.human.forget_claim(&owner);
    crate::surface::viewer::settled(app, &owner);
    if id != owner {
        crate::surface::viewer::settled(app, &id);
    }
    // A submitted review's log ends here; what a launched program still prints is dropped.
    app.human.review_status_changed();
    let Acted { notice, view } = acted(app, &id, outcome).await?;
    Ok(Submitted {
        settled,
        notice,
        view,
    })
}

/// Release this reviewer's claims on `ids` without a verdict.
pub async fn human_release(
    app: &App,
    caller: Caller,
    ids: Vec<RequestKey>,
    job: JobId,
) -> Result<Acted, Failure> {
    let ids: Vec<RequestId> = ids.into_iter().map(RequestKey::into_inner).collect();
    let mut work = app.human.jobs.register(caller, job, Action::Ordinary)?;
    let _turn = work.prepare(draft_turns(app, &ids)).await?;
    let _claim = work
        .prepare(async { Ok(app.human.claim_gate.lock().await) })
        .await?;
    let mut owners = BTreeSet::new();
    for id in &ids {
        let view = if ids.len() == 1 {
            guard(app, id, review::release_refusal).await?
        } else {
            read(app, id).await?.1.owner
        };
        owners.insert(view.request.id.clone());
    }
    let owners: Vec<_> = owners.into_iter().collect();
    work.admit(owners.clone())?;
    for owner in &owners {
        app.viewers.cancel_review(owner);
    }
    let outcome = run_job(
        app,
        Job::Release {
            ids: owners.clone(),
            quit: false,
        },
        work.cancel.clone(),
    )
    .await;
    let Outcome::Released { failed, .. } = &outcome else {
        unreachable!("a release job ends in Released");
    };
    // A release that failed keeps its claim on the list.
    for id in owners
        .iter()
        .filter(|id| !failed.iter().any(|(failed, _)| failed == *id))
    {
        app.human.forget_claim(id);
        crate::surface::viewer::settled(app, id);
    }
    let notice = outcome.notice().into();
    let view = match ids.as_slice() {
        [id] => read(app, id)
            .await
            .ok()
            .map(|(number, request)| show(app, number, &request)),
        _ => None,
    };
    Ok(Acted { notice, view })
}

/// Claims this window took and has neither submitted nor released, for the quit prompt.
pub async fn human_taken(app: &App) -> Result<Vec<RequestKey>, Failure> {
    let _settling = app.human.claim_gate.lock().await;
    live_claims(app).await
}

/// The caller holds `claim_gate`, so a pending acquisition cannot change this snapshot.
pub async fn live_claims(app: &App) -> Result<Vec<RequestKey>, Failure> {
    let claims = app.human.taken.lock().expect("taken lock").clone();
    let mut live = Vec::new();
    for claim in claims.into_values() {
        if review::claim_is_current(&app.launch.state, &claim)
            .await
            .map_err(Failure::Read)?
        {
            live.push(claim.request_id.into());
        }
    }
    Ok(live)
}

/// Release and quit only releases claims this app took and still owns.
pub async fn human_release_taken(
    app: &App,
    caller: Caller,
    ids: Vec<RequestKey>,
    job: JobId,
) -> Result<Acted, Failure> {
    let claims: Vec<_> = {
        let taken = app.human.taken.lock().expect("taken lock");
        ids.into_iter()
            .filter_map(|id| taken.get(&id.into_inner()).cloned())
            .collect()
    };
    let ids: Vec<_> = claims
        .iter()
        .map(|claim| claim.request_id.clone())
        .collect();
    let work = app
        .human
        .jobs
        .begin(caller, job, ids.clone(), Action::Quit)?;
    for id in &ids {
        app.viewers.cancel_review(id);
    }
    work.ready().await?;
    let _turn = work
        .prepare(app.human.drafts.enter(async { Ok(ids.clone()) }))
        .await?;
    let _claim = work
        .prepare(async { Ok(app.human.claim_gate.lock().await) })
        .await?;
    let mut failed = Vec::new();
    for claim in claims {
        let id = claim.request_id.clone();
        match crate::human::release_exact_claim(&app.launch.state, &claim).await {
            Ok(released) => {
                {
                    let mut taken = app.human.taken.lock().expect("taken lock");
                    if taken.get(&id) == Some(&claim) {
                        taken.remove(&id);
                    }
                }
                if released {
                    crate::surface::viewer::settled(app, &id);
                }
            }
            Err(error) => failed.push((id, error)),
        }
    }
    drop(work);
    let outcome = Outcome::Released {
        ids,
        quit: true,
        failed,
    };
    Ok(Acted {
        notice: outcome.notice().into(),
        view: None,
    })
}
