//! Host-only IPC for viewer windows. The untrusted page never invokes these commands directly.

use std::{
    collections::BTreeMap,
    future::Future,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
};

use crate::{
    config::plugins,
    monitor::live,
    review::{self, Outcome, log},
    types::RequestId,
    viewer::{self, Address},
};
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::surface::{App, Failure, WindowEvent, generation::Generation, ids::RequestKey};

type ActiveEvent = Box<dyn Fn(ActiveReviewChanged) + Send + Sync>;

#[derive(Default)]
pub struct Sessions(Mutex<SessionsInner>, OnceLock<ActiveEvent>);

#[derive(Default)]
struct SessionsInner {
    last: u32,
    live: BTreeMap<u32, Arc<viewer::Session>>,
    launching: BTreeMap<u32, PendingLaunch>,
    last_seen: BTreeMap<u32, tokio::time::Instant>,
    /// What each live session shows: an Artifact of a worktree in one viewer.
    places: BTreeMap<u32, Place>,
    selected: Option<RequestId>,
    active: Option<ActiveReview>,
    activation: u64,
}

/// A pending Viewer keeps its admission until the native window opens or is cancelled.
pub(crate) struct PendingLaunch {
    job: crate::surface::human::Lease,
    review: Option<RequestId>,
    log: log::Run,
}

/// The review as shown, and the original request whose claim, Artifact and draft it uses.
#[derive(Clone, PartialEq, Eq)]
struct ActiveReview {
    shown: RequestId,
    owner: RequestId,
    addresses: Vec<Address>,
}

impl ActiveReview {
    async fn claimed(&self, app: &App) -> Result<bool, String> {
        let view = review::request(&app.launch.state, &self.owner).await?;
        Ok(review::review_refusal(Some(&view), &app.launch.reviewer).is_none())
    }
}

/// What a viewer session shows. Two sessions of the same place show the same thing, whatever
/// their titles: a window already showing it is brought to the front instead of a second one.
#[derive(Debug, PartialEq, Eq)]
struct Place {
    address: Address,
    viewer: String,
    scope: viewer::Scope,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ViewerLaunch {
    pub session: u32,
    pub title: String,
}

impl Sessions {
    pub fn forward(&self, emit: impl Fn(ActiveReviewChanged) + Send + Sync + 'static) {
        let _ = self.1.set(Box::new(emit));
    }

    fn notify(&self, request: Option<RequestKey>) {
        if let Some(emit) = self.1.get() {
            emit(ActiveReviewChanged { request });
        }
    }

    fn keep(
        &self,
        viewer: viewer::Session,
        worktree: PathBuf,
        pending: PendingLaunch,
    ) -> Option<ViewerLaunch> {
        let context = viewer.context(None);
        let title = format!("{} — {}", context.artifact, context.title);
        let place = Place {
            address: Address {
                worktree,
                checkout: viewer.checkout().clone(),
                artifact: context.artifact.clone(),
                target: context.target.clone(),
            },
            // One window per viewer tool: `files.view` and `html.view` of one Artifact are two.
            viewer: viewer.tool().to_string(),
            scope: viewer.scope(),
        };
        let mut sessions = self.0.lock().expect("viewer sessions");
        if pending.job.cancel.is_cancelled() {
            return None;
        }
        let session = sessions.remember(place);
        sessions.live.insert(session, Arc::new(viewer));
        sessions
            .last_seen
            .insert(session, tokio::time::Instant::now());
        sessions.launching.insert(session, pending);
        Some(ViewerLaunch { session, title })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn remember_for_test(
        &self,
        worktree: PathBuf,
        target: crate::config::Target,
        viewer: String,
    ) -> u32 {
        self.remember(Place {
            address: Address {
                worktree,
                checkout: Default::default(),
                artifact: "checkout".parse().expect("valid name"),
                target,
            },
            viewer,
            scope: viewer::Scope::default(),
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    fn remember(&self, place: Place) -> u32 {
        self.0.lock().expect("viewer sessions").remember(place)
    }

    /// Sessions `one` and `other` show the same current Artifact scope and viewer.
    pub fn same_place(&self, one: u32, other: u32) -> bool {
        let sessions = self.0.lock().expect("viewer sessions");
        match (sessions.places.get(&one), sessions.places.get(&other)) {
            (Some(one), Some(other)) => one == other,
            _ => false,
        }
    }

    /// The same viewer for this Artifact and checkout, even after it was retargeted.
    pub fn same_artifact(&self, one: u32, other: u32) -> bool {
        let sessions = self.0.lock().expect("viewer sessions");
        match (sessions.places.get(&one), sessions.places.get(&other)) {
            (Some(one), Some(other)) => {
                one.address.same_artifact(&other.address) && one.viewer == other.viewer
            }
            _ => false,
        }
    }

    pub(crate) fn get(&self, session: u32) -> Result<Arc<viewer::Session>, Failure> {
        self.0
            .lock()
            .expect("viewer sessions")
            .live
            .get(&session)
            .cloned()
            .ok_or_else(|| Failure::Missing("Artifact Viewer session closed.".into()))
    }

    pub(crate) fn pending_review(&self, session: u32) -> Option<RequestId> {
        self.0
            .lock()
            .expect("viewer sessions")
            .launching
            .get(&session)
            .and_then(|launch| launch.review.clone())
    }

    pub(crate) fn take_launch(&self, session: u32) -> Option<PendingLaunch> {
        self.0
            .lock()
            .expect("viewer sessions")
            .launching
            .remove(&session)
    }

    pub(crate) fn cancel_job(
        &self,
        caller: &crate::surface::human::Caller,
        id: crate::surface::ids::JobId,
    ) {
        self.cancel_where(|pending| pending.job.belongs_to(caller, id));
    }

    pub(crate) fn cancel_review(&self, review: &RequestId) {
        self.cancel_where(|pending| pending.review.as_ref() == Some(review));
    }

    fn cancel_where(&self, matches: impl Fn(&PendingLaunch) -> bool) {
        let mut sessions = self.0.lock().expect("viewer sessions");
        let cancelled: Vec<_> = sessions
            .launching
            .iter()
            .filter_map(|(id, launch)| matches(launch).then_some(*id))
            .collect();
        for id in cancelled {
            sessions.launching.remove(&id);
            sessions.live.remove(&id);
            sessions.places.remove(&id);
            sessions.last_seen.remove(&id);
        }
    }

    /// End viewer session `session`: its window closed, or another shows the same Artifact.
    pub fn drop_session(&self, session: u32) {
        let mut sessions = self.0.lock().expect("viewer sessions");
        sessions.launching.remove(&session);
        sessions.live.remove(&session);
        sessions.places.remove(&session);
        sessions.last_seen.remove(&session);
    }

    /// A prepared handoff is not readable until the host has rechecked its admission.
    pub(super) fn opened(&self, session: u32) -> bool {
        let sessions = self.0.lock().expect("viewer sessions");
        sessions.live.contains_key(&session) && !sessions.launching.contains_key(&session)
    }

    /// Reclaim abandoned browser launches, including popups that never finished loading.
    pub(super) fn expire(
        &self,
        visible: &std::collections::BTreeSet<u32>,
        grace: std::time::Duration,
    ) {
        let mut sessions = self.0.lock().expect("viewer sessions");
        let now = tokio::time::Instant::now();
        let SessionsInner {
            last_seen,
            live,
            launching,
            places,
            ..
        } = &mut *sessions;
        last_seen.retain(|id, at| {
            if visible.contains(id) {
                *at = now;
            }
            if now.duration_since(*at) < grace {
                return true;
            }
            live.remove(id);
            launching.remove(id);
            places.remove(id);
            false
        });
    }

    /// The page of viewer session `session` when its viewer is a plugin's web page.
    pub fn web_page(&self, session: u32) -> Option<String> {
        let viewer = self
            .0
            .lock()
            .expect("viewer sessions")
            .live
            .get(&session)
            .cloned()?;
        match viewer.entry() {
            plugins::ViewerEntry::Web { html } => Some(html.to_string()),
            plugins::ViewerEntry::Builtin { .. } => None,
        }
    }

    fn active(&self) -> Option<ActiveReview> {
        self.0.lock().expect("viewer sessions").active.clone()
    }

    /// Reserve the selection before its first read. Lookup completion order never changes
    /// which request may publish, even when both requests use the same state generation.
    async fn activate(
        &self,
        state: &Generation,
        shown: Option<&RequestId>,
        read: impl Future<Output = Result<Option<ActiveReview>, Failure>>,
    ) -> Result<(), Failure> {
        let activation = {
            let mut sessions = self.0.lock().expect("viewer sessions");
            let activation = sessions.advance_activation();
            sessions.selected = shown.cloned();
            if sessions
                .active
                .as_ref()
                .is_some_and(|active| Some(&active.shown) != shown)
            {
                sessions.active = None;
                self.notify(None);
            }
            activation
        };
        let generation = state.current();
        let review = read.await;
        state
            .if_current(generation, || {
                let mut sessions = self.0.lock().expect("viewer sessions");
                if sessions.activation != activation {
                    return Ok(());
                }
                let active = review.as_ref().ok().and_then(Option::as_ref);
                if sessions.active.as_ref() != active {
                    self.notify(active.map(|review| review.shown.clone().into()));
                    sessions.active = active.cloned();
                }
                review.map(|_| ())
            })
            .ok_or_else(|| {
                Failure::Read("The state was replaced while reading the review; reopen it.".into())
            })?
    }

    pub fn reset(&self) {
        let mut sessions = self.0.lock().expect("viewer sessions");
        sessions.advance_activation();
        sessions.selected = None;
        sessions.active = None;
        sessions.launching.clear();
        sessions.live.clear();
        sessions.places.clear();
        sessions.last_seen.clear();
    }
}

impl SessionsInner {
    fn remember(&mut self, place: Place) -> u32 {
        self.last = self.last.checked_add(1).expect("unique viewer session");
        self.places.insert(self.last, place);
        self.last
    }

    fn advance_activation(&mut self) -> u64 {
        self.activation = self
            .activation
            .checked_add(1)
            .expect("unique viewer activation");
        self.activation
    }
}

/// Where the Viewer was requested, independently of the checkout found during preparation.
pub(crate) enum Source {
    Artifact(live::Place),
    Review(RequestId),
}

impl Source {
    fn check(
        &self,
        workspace: &std::path::Path,
        checkout: &crate::repository::Identity,
    ) -> Result<(), Failure> {
        if let Self::Artifact(expected) = self
            && live::Place::for_checkout(workspace, checkout) != *expected
        {
            return Err(Failure::Action(
                "This branch is no longer checked out in the worktree.".into(),
            ));
        }
        Ok(())
    }
}

/// Transfer the admitted library viewer and retain the job until the native window responds.
pub(crate) fn launch(
    app: &App,
    outcome: &mut Outcome,
    source: Source,
    job: crate::surface::human::Lease,
) -> Result<Option<ViewerLaunch>, Failure> {
    let Outcome::Ran {
        result: Ok(result), ..
    } = outcome
    else {
        return Ok(None);
    };
    let Some((viewer, log)) = result.take_viewer_launch() else {
        return Ok(None);
    };
    if let Err(error) = source.check(viewer.workspace(), viewer.checkout()) {
        return finish_launch(Some(log), Err(error));
    }
    let review = match source {
        Source::Artifact(_) => None,
        Source::Review(id) => Some(id),
    };
    let worktree = viewer.workspace().to_owned();
    Ok(app
        .viewers
        .keep(*viewer, worktree, PendingLaunch { job, review, log }))
}

impl PendingLaunch {
    pub(crate) fn open(
        self,
        open: impl FnOnce(tokio_util::sync::CancellationToken) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        if self.job.cancel.is_cancelled() {
            return Err(Failure::Action("Viewer launch cancelled.".into()));
        }
        finish_launch(Some(self.log), open(self.job.cancel.clone()))
    }
}

/// Report the platform result, not the success of preparing the handoff.
pub(crate) fn finish_launch<T>(
    pending: Option<log::Run>,
    result: Result<T, Failure>,
) -> Result<T, Failure> {
    if let Some(run) = pending {
        run.end(match &result {
            Ok(_) => log::End::Launched,
            Err(error) => log::End::Failed(error.to_string()),
        });
    }
    result
}

#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ViewerContext {
    pub artifact: String,
    #[serde(rename = "type")]
    pub type_name: String,
    pub title: String,
    pub target: String,
    pub target_kind: crate::surface::definitions::DefinitionKind,
    pub review: Option<RequestKey>,
    /// This session shows the Artifact target recorded by the active review in its original worktree.
    pub pet_match: bool,
}

fn require_viewer(caller: &crate::surface::human::Caller, session: u32) -> Result<(), Failure> {
    if caller.label() == format!("viewer-{session}") {
        Ok(())
    } else {
        Err(Failure::Action(
            "This window does not own that Artifact Viewer session.".into(),
        ))
    }
}

pub async fn viewer_context(
    app: &App,
    caller: crate::surface::human::Caller,
    session: u32,
) -> Result<ViewerContext, Failure> {
    require_viewer(&caller, session)?;
    let viewer = app.viewers.get(session)?;
    let checked = viewer.clone();
    let checkout = crate::surface::failure::joined(
        tokio::task::spawn_blocking(move || checked.check_scope()).await,
    )?
    .is_ok();
    let active = if checkout { active(app).await } else { None };
    let address = app
        .viewers
        .0
        .lock()
        .expect("viewer sessions")
        .places
        .get(&session)
        .map(|place| place.address.clone());
    let (review, pet_match) = if let Some(review) = active {
        let saved = review.addresses.clone();
        let matches = crate::surface::failure::joined(
            tokio::task::spawn_blocking(move || {
                address.is_some_and(|address| {
                    saved.iter().any(|saved| {
                        address.checkout == saved.checkout
                            && address.artifact == saved.artifact
                            && address.target == saved.target
                            && crate::platform::paths_equal(&address.worktree, &saved.worktree)
                    })
                })
            })
            .await,
        )?;
        if app.viewers.active().as_ref() == Some(&review) {
            (Some(review.shown.into()), matches)
        } else {
            (None, false)
        }
    } else {
        (None, false)
    };
    let context = viewer.context(None);
    Ok(ViewerContext {
        artifact: context.artifact.to_string(),
        type_name: context.type_name.to_string(),
        title: context.title.to_owned(),
        target: context.target.to_string(),
        target_kind: context.target_kind.into(),
        review,
        pet_match,
    })
}

#[derive(Serialize, Type)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ViewerEntry {
    Builtin { viewer: BuiltinViewer },
    Web { html: String },
}

#[derive(Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum BuiltinViewer {
    Files,
    Markdown,
    Artifactize,
}

pub fn viewer_entry(
    app: &App,
    caller: crate::surface::human::Caller,
    session: u32,
) -> Result<ViewerEntry, Failure> {
    require_viewer(&caller, session)?;
    use plugins::BuiltinViewer as Core;
    Ok(match app.viewers.get(session)?.entry() {
        plugins::ViewerEntry::Builtin { viewer } => ViewerEntry::Builtin {
            viewer: match viewer {
                Core::Files => BuiltinViewer::Files,
                Core::Markdown => BuiltinViewer::Markdown,
                Core::Artifactize => BuiltinViewer::Artifactize,
            },
        },
        plugins::ViewerEntry::Web { html } => ViewerEntry::Web {
            html: html.to_string(),
        },
    })
}

#[derive(Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum ViewerFileKind {
    File,
    Directory,
}

#[derive(Serialize, Type)]
pub struct ViewerFile {
    pub name: String,
    pub path: String,
    pub kind: ViewerFileKind,
}

pub async fn viewer_files(
    app: &App,
    caller: crate::surface::human::Caller,
    session: u32,
    path: String,
) -> Result<Vec<ViewerFile>, Failure> {
    require_viewer(&caller, session)?;
    let path = path
        .parse()
        .map_err(|error: artifactize_tools::scope::ScopeError| {
            Failure::Invalid(error.to_string())
        })?;
    let viewer = app.viewers.get(session)?;
    let list = tokio::task::spawn_blocking(move || viewer.files(&path));
    Ok(crate::surface::failure::joined(list.await)?
        .map_err(Failure::Read)?
        .into_iter()
        .map(|entry| ViewerFile {
            name: entry.name,
            path: entry.path.to_string(),
            kind: match entry.kind {
                viewer::EntryKind::File => ViewerFileKind::File,
                viewer::EntryKind::Directory => ViewerFileKind::Directory,
            },
        })
        .collect())
}

pub async fn viewer_read_text(
    app: &App,
    caller: crate::surface::human::Caller,
    session: u32,
    path: String,
) -> Result<String, Failure> {
    require_viewer(&caller, session)?;
    let path = path
        .parse()
        .map_err(|error: artifactize_tools::scope::ScopeError| {
            Failure::Invalid(error.to_string())
        })?;
    let viewer = app.viewers.get(session)?;
    let read = tokio::task::spawn_blocking(move || viewer.read_text(&path));
    crate::surface::failure::joined(read.await)?.map_err(Failure::Read)
}

#[derive(Serialize, Type)]
pub struct DeclaredGraph {
    nodes: Vec<DeclaredNode>,
    edges: Vec<DeclaredEdge>,
}

#[derive(Serialize, Type)]
struct DeclaredNode {
    name: String,
    tools: String,
    evals: Vec<DeclaredEval>,
}

#[derive(Serialize, Type)]
struct DeclaredEdge {
    source: String,
    target: String,
}

#[derive(Serialize, Type)]
struct DeclaredEval {
    id: String,
    kind: crate::surface::detail::Profile,
    title: String,
    criteria: Option<Vec<crate::surface::detail::InstructionPart>>,
    reads: Vec<String>,
}

/// The library's declaration-only Viewer graph, in the typed IPC view.
pub async fn viewer_declarations(
    app: &App,
    caller: crate::surface::human::Caller,
    session: u32,
) -> Result<DeclaredGraph, Failure> {
    require_viewer(&caller, session)?;
    let viewer = app.viewers.get(session)?;
    let read = tokio::task::spawn_blocking(move || viewer.declaration_view());
    let graph = crate::surface::failure::joined(read.await)?.map_err(Failure::Read)?;
    Ok(DeclaredGraph {
        nodes: graph
            .nodes
            .into_iter()
            .map(|node| DeclaredNode {
                name: node.name,
                tools: node.tools,
                evals: node
                    .evals
                    .into_iter()
                    .map(|eval| DeclaredEval {
                        id: eval.id,
                        kind: eval.kind.into(),
                        title: eval.title,
                        criteria: eval
                            .criteria
                            .as_ref()
                            .map(crate::surface::detail::instruction),
                        reads: eval.reads,
                    })
                    .collect(),
            })
            .collect(),
        edges: graph
            .edges
            .into_iter()
            .map(|(source, target)| DeclaredEdge { source, target })
            .collect(),
    })
}

pub fn viewer_close(
    app: &App,
    caller: crate::surface::human::Caller,
    session: u32,
) -> Result<(), Failure> {
    require_viewer(&caller, session)?;
    app.viewers.drop_session(session);
    Ok(())
}

/// Append to the review that was active when Point began, never to its replacement.
pub async fn viewer_point(
    app: &App,
    caller: crate::surface::human::Caller,
    session: u32,
    review: RequestKey,
    text: String,
) -> Result<(), Failure> {
    require_viewer(&caller, session)?;
    let expected = review.into_inner();
    let _turn = crate::surface::human::draft_turns(app, std::slice::from_ref(&expected)).await?;
    let _claim = app.human.claim_gate.lock().await;
    let viewer = app.viewers.get(session)?;
    let active = active(app)
        .await
        .filter(|review| review.shown == expected && app.viewers.active().as_ref() == Some(review))
        .ok_or_else(|| Failure::Action("The active review changed. Start Point again.".into()))?;
    let owner = viewer::Review {
        id: active.owner,
        reviewer: app.launch.reviewer.clone(),
    };
    viewer
        .pointing(&app.launch.state, &owner, &text)
        .await
        .map(|_| ())
        .map_err(Failure::Action)
}

/// The last shown claimed review changed; open viewers read their context again.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ActiveReviewChanged {
    pub request: Option<RequestKey>,
}

async fn active(app: &App) -> Option<ActiveReview> {
    if app.viewers.active().is_none() {
        refresh_active(app).await;
    }
    let review = app.viewers.active()?;
    review.claimed(app).await.ok()?.then_some(review)
}

pub async fn pet_is_claimed(app: &App, id: &RequestId) -> bool {
    active(app).await.is_some_and(|review| &review.shown == id)
}

pub fn has_active_review(app: &App) -> bool {
    app.viewers.active().is_some()
}

pub fn pet_is_current(app: &App, id: &RequestId) -> bool {
    app.viewers
        .active()
        .is_some_and(|review| &review.shown == id)
}

pub(crate) fn settled(app: &App, id: &RequestId) {
    let mut sessions = app.viewers.0.lock().expect("viewer sessions");
    if sessions
        .active
        .as_ref()
        .is_some_and(|review| &review.shown == id || &review.owner == id)
    {
        sessions.advance_activation();
        sessions.active = None;
        app.viewers.notify(None);
        drop(sessions);
        app.notify(WindowEvent::Inactive);
    }
}

pub async fn active_review_set(app: &App, request: Option<RequestKey>) -> Result<(), Failure> {
    let shown = request.map(RequestKey::into_inner);
    app.viewers
        .activate(
            &app.generation,
            shown.as_ref(),
            read_active(app, shown.clone()),
        )
        .await
}

async fn read_active(app: &App, shown: Option<RequestId>) -> Result<Option<ActiveReview>, Failure> {
    let Some(shown) = shown else { return Ok(None) };
    let scope = viewer::review_scope(&app.launch.state, &shown, &app.launch.reviewer)
        .await
        .map_err(Failure::Read)?;
    Ok(scope.map(|scope| ActiveReview {
        shown,
        owner: scope.owner,
        addresses: scope.addresses,
    }))
}

/// Claims from any surface can activate or deactivate the most recently shown Review.
pub async fn refresh_active(app: &App) {
    let (shown, revision) = {
        let mut sessions = app.viewers.0.lock().expect("viewer sessions");
        (sessions.selected.clone(), sessions.advance_activation())
    };
    let Some(shown) = shown else { return };
    if let Ok(active) = read_active(app, Some(shown)).await {
        let mut sessions = app.viewers.0.lock().expect("viewer sessions");
        if sessions.activation == revision && sessions.active != active {
            app.viewers
                .notify(active.as_ref().map(|review| review.shown.clone().into()));
            let hidden = active.is_none();
            sessions.active = active;
            drop(sessions);
            if hidden {
                app.notify(WindowEvent::Inactive);
            }
        }
    }
}

#[cfg(test)]
mod tests;

/// Recheck admission and checkout at handoff, then settle the job and its launch log once.
pub async fn open_window(
    app: &App,
    session: u32,
    open: impl FnOnce(tokio_util::sync::CancellationToken) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let ready = async {
        let prepared = app.viewers.get(session)?;
        let checkout = if let Some(review) = app.viewers.pending_review(session) {
            let state = &app.launch.state;
            let view = crate::review::request(state, &review)
                .await
                .map_err(Failure::Read)?;
            if let Some(reason) = crate::review::review_refusal(Some(&view), &app.launch.reviewer) {
                return Err(Failure::Action(reason));
            }
            Some(
                crate::viewer::review_checkout(state, &view.request.run_id)
                    .await
                    .map_err(Failure::Read)?,
            )
        } else {
            None
        };
        crate::surface::failure::joined(
            tokio::task::spawn_blocking(move || {
                if let Some((worktree, saved)) = checkout
                    && (prepared.checkout() != &saved
                        || !crate::platform::paths_equal(prepared.workspace(), &worktree))
                {
                    return Err(Failure::Action(
                        "Check out the review's branch to open its Artifact Viewer.".into(),
                    ));
                }
                prepared.check_scope().map_err(Failure::Read)
            })
            .await,
        )?
    }
    .await;
    // Take the handoff once, including on a failed read, to end its log and release the job.
    let pending = app
        .viewers
        .take_launch(session)
        .ok_or_else(|| Failure::Missing("Viewer launch is no longer available.".into()))?;
    let result = pending.open(|cancel| ready.and_then(|()| open(cancel)));
    if result.is_err() {
        app.viewers.drop_session(session);
    }
    result
}
