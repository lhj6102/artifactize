//! A branch's Current. Opening the graph reads declarations only. Explicit forecasts are
//! cancellable, publish just progress until settlement, and preserve the graph's shape.
use super::{GraphEdge, GraphNode, Shape, Source, node_id};
use crate::{
    App, Failure,
    browse::{BranchKey, NodeKind, Segment, TreeNode},
    detail::{
        CardView, DetailTarget, DetailView, Field, PlanLine, Profile, SectionName, SectionView,
    },
    status::{Tone, Weight},
};
use artifactize_core::{
    monitor::{
        NodeId,
        live::{self, Current, CurrentArtifact, CurrentEval, Place},
    },
    project::selection::Selection,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tauri_specta::Event;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

/// A branch's newest scan step, its number among this app's steps, and the shape of its graph.
#[derive(Clone)]
pub struct Shown {
    pub current: Arc<Current>,
    pub revision: crate::ids::ScanId,
    pub declarations: crate::ids::ScanId,
    /// The first scan of this opening, unchanged by refreshed declarations or status.
    opening: crate::ids::ScanId,
    /// Stays while the scans find the same Artifacts and edges, whatever their plans.
    pub shape: crate::ids::ShapeKey,
    _footprint: artifactize_core::platform::Footprint,
}

/// How far a scan is: started, published at least once, or ended (`Err` holds why it failed).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stage {
    Started,
    Published,
    Ended(Result<(), String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Read {
    Shape,
    Status(Selection),
}

/// The active request for this branch; superseded work cannot publish.
struct Running {
    scan: crate::ids::ScanId,
    token: CancellationToken,
    stage: watch::Receiver<Stage>,
    read: Read,
    left: Option<usize>,
}

struct Fresh {
    scan: crate::ids::ScanId,
    token: CancellationToken,
    stage: watch::Sender<Stage>,
    workspace: PathBuf,
    read: Read,
}

/// What a scan request does: show the branch's scan still running, or run a new one.
enum Request {
    Join(watch::Receiver<Stage>),
    Run(Fresh),
}

/// The shown Current of `branch` changed: a scan published a step, or ended.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct CurrentChanged {
    pub branch: BranchKey,
}

/// The last scan step of each branch, the scans running, and why the last ones failed.
pub struct Currents {
    state: Mutex<Scans>,
    /// Numbers scans and their steps alike: a later one has a higher number.
    scans: std::sync::atomic::AtomicU32,
    changed: mpsc::UnboundedSender<BranchKey>,
    /// The receiving end of `changed`, until the app starts forwarding it.
    changes: Mutex<Option<mpsc::UnboundedReceiver<BranchKey>>>,
}

/// One snapshot for the graph and its scan status: a view cannot take the outline before a
/// scan publishes and then read the status after that same scan has ended.
#[derive(Default)]
struct Scans {
    shown: BTreeMap<Place, Shown>,
    running: BTreeMap<Place, Running>,
    failed: BTreeMap<Place, String>,
    /// The last graph shape handed out.
    shapes: crate::ids::ShapeKey,
}

impl Scans {
    fn shown(&self, place: &Place) -> Result<&Shown, Failure> {
        self.shown.get(place).ok_or_else(|| {
            Failure::Missing("This Current is not scanned yet; choose it again.".into())
        })
    }
}

impl Default for Currents {
    fn default() -> Self {
        let (changed, changes) = mpsc::unbounded_channel();
        Self {
            state: Mutex::default(),
            scans: Default::default(),
            changed,
            changes: Mutex::new(Some(changes)),
        }
    }
}

impl Currents {
    pub fn shown(&self, place: &Place) -> Result<Shown, Failure> {
        self.state
            .lock()
            .expect("currents lock")
            .shown(place)
            .cloned()
    }

    /// The changed branches, for the one forwarder of this app.
    pub(crate) fn take_changes(&self) -> Option<mpsc::UnboundedReceiver<BranchKey>> {
        self.changes.lock().expect("changes lock").take()
    }

    fn request(
        &self,
        place: &Place,
        workspace: PathBuf,
        read: Read,
        opening: Option<crate::ids::ScanId>,
    ) -> Result<Request, Failure> {
        let mut scans = self.state.lock().expect("currents lock");
        // Close takes the same lock; reject a stale status before joining or replacing work.
        if matches!(read, Read::Status(_))
            && scans
                .shown
                .get(place)
                .is_none_or(|current| Some(current.opening) != opening)
        {
            return Err(Failure::Missing("This Current is no longer open.".into()));
        }
        if let Some(active) = scans.running.get(place)
            && active.stage.has_changed().is_ok()
            && !active.token.is_cancelled()
            && (active.read == read
                || active.read == Read::Status(Selection::All)
                    && matches!(read, Read::Status(Selection::Artifact { .. })))
        {
            return Ok(Request::Join(active.stage.clone()));
        }
        for stale in std::mem::take(&mut scans.running).into_values() {
            stale.token.cancel();
        }
        // One visible checkout: do not keep every graph the user has visited.
        scans.shown.retain(|key, _| key == place);
        scans.failed.clear();
        let scan = crate::ids::ScanId::allocate(&self.scans);
        let token = CancellationToken::new();
        let (stage, receiver) = watch::channel(Stage::Started);
        scans.running.insert(
            place.clone(),
            Running {
                scan,
                token: token.clone(),
                stage: receiver,
                read: read.clone(),
                left: None,
            },
        );
        Ok(Request::Run(Fresh {
            scan,
            token,
            stage,
            workspace,
            read,
        }))
    }

    fn progress(&self, place: &Place, scan: crate::ids::ScanId, left: usize) {
        let mut scans = self.state.lock().expect("currents lock");
        let Some(active) = scans
            .running
            .get_mut(place)
            .filter(|active| active.scan == scan)
        else {
            return;
        };
        // Publish individual final fingerprints, grouping large bursts into a progress count.
        const PROGRESS_GROUP: usize = 32;
        let announce = left < PROGRESS_GROUP
            || active
                .left
                .is_none_or(|before| before / PROGRESS_GROUP != left / PROGRESS_GROUP);
        active.left = Some(left);
        if announce {
            self.announce(&BranchKey::new(place));
        }
    }

    fn cancel(&self, place: &Place) {
        if let Some(active) = self.state.lock().expect("currents lock").running.get(place) {
            active.token.cancel();
        }
    }

    fn close(&self, place: &Place) {
        let mut scans = self.state.lock().expect("currents lock");
        if let Some(active) = scans.running.remove(place) {
            active.token.cancel();
        }
        let shown = scans.shown.remove(place);
        scans.failed.remove(place);
        drop(scans);
        drop(shown);
    }

    fn apply_run(&self, place: &Place, run: live::CurrentRun) {
        if let Some(shown) = self
            .state
            .lock()
            .expect("currents lock")
            .shown
            .get_mut(place)
            && Arc::make_mut(&mut shown.current).apply_run(run)
        {
            shown.revision = crate::ids::ScanId::allocate(&self.scans);
        }
    }

    /// Keep a step of scan `scan` of `place`, unless the state was replaced since.
    fn publish(&self, place: &Place, scan: crate::ids::ScanId, current: Current) -> bool {
        let mut scans = self.state.lock().expect("currents lock");
        let Some(active) = scans
            .running
            .get(place)
            .filter(|active| active.scan == scan && !active.token.is_cancelled())
        else {
            return false;
        };
        if matches!(active.read, Read::Status(Selection::Artifact { .. })) {
            let Some(before) = scans.shown.get_mut(place) else {
                return false;
            };
            Arc::make_mut(&mut before.current).merge_scope(current);
            before.revision = crate::ids::ScanId::allocate(&self.scans);
            return true;
        }
        let shape = match scans.shown.get(place) {
            Some(before) if before.current.same_shape(&current) => before.shape,
            _ => scans.shapes.next(),
        };
        let opening = scans.shown.get(place).map_or(scan, |before| before.opening);
        scans.shown.insert(
            place.clone(),
            Shown {
                current: Arc::new(current),
                revision: crate::ids::ScanId::allocate(&self.scans),
                declarations: scan,
                opening,
                shape,
                _footprint: Default::default(),
            },
        );
        true
    }

    fn end(&self, place: &Place, scan: crate::ids::ScanId, failure: Option<String>) -> bool {
        let mut scans = self.state.lock().expect("currents lock");
        let Some(active) = scans
            .running
            .get(place)
            .filter(|active| active.scan == scan)
        else {
            return false;
        };
        if !active.token.is_cancelled()
            && let Some(failure) = failure
        {
            scans.failed.insert(place.clone(), failure);
        }
        scans.running.remove(place);
        drop(scans);
        self.announce(&BranchKey::new(place));
        true
    }

    /// Tell the window that `branch`'s Current changed.
    fn announce(&self, branch: &BranchKey) {
        // Nobody forwards without a window; the next read shows the change anyway.
        let _ = self.changed.send(branch.clone());
    }

    /// Forget the old graphs and cancel every running scan at once. The returned future
    /// ends when their tasks let go of their stages.
    pub(crate) fn stop(&self) -> impl std::future::Future<Output = ()> + use<> {
        let mut scans = self.state.lock().expect("currents lock");
        let shown = std::mem::take(&mut scans.shown);
        scans.failed.clear();
        let stopping: Vec<_> = std::mem::take(&mut scans.running)
            .into_values()
            .map(|running| {
                running.token.cancel();
                running.stage
            })
            .collect();
        drop(scans);
        drop(shown);
        async move {
            for mut stage in stopping {
                while stage.changed().await.is_ok() {}
            }
        }
    }

    /// Forget every scan of a replaced state and cancel those running.
    pub fn reset(&self) {
        drop(self.stop());
    }
}

/// Forward the changed Currents to every window until the app exits, each branch once per
/// batch.
pub fn forward<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    mut changes: mpsc::UnboundedReceiver<BranchKey>,
) {
    tauri::async_runtime::spawn(async move {
        while let Some(first) = changes.recv().await {
            let mut batch = vec![first];
            while let Ok(branch) = changes.try_recv() {
                if !batch.contains(&branch) {
                    batch.push(branch);
                }
            }
            for branch in batch {
                // The app is closing; nobody listens any more.
                if (CurrentChanged { branch }).emit(&app).is_err() {
                    return;
                }
            }
        }
    });
}

/// A branch's Current as the Main area shows it.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CurrentView {
    pub branch: BranchKey,
    /// When the whole workspace was checked, if it was.
    pub scanned_at: Option<crate::ids::EpochMillis>,
    /// Changes only when the graph or its Details change, not for progress counts.
    pub revision: crate::ids::ScanId,
    /// Changes when the declarations are reloaded, independently of forecast progress.
    pub declarations: crate::ids::ScanId,
    pub scan: ScanStatus,
    /// Outstanding fingerprints once the scope is known.
    pub checking: Option<u32>,
    pub artifacts: u32,
    /// The evals verify would run again as the last check found them, in the graph's order:
    /// none before a check (J-CHAT-CHANGES).
    pub would_run: Vec<WouldRun>,
}

/// An eval of the Current that verify would run again: its result cannot be reused.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WouldRun {
    /// Its node, as the graph's Detail opens it.
    pub node: crate::ids::NodeKey,
    pub artifact: String,
    /// Its id within its Artifact.
    pub name: String,
    pub title: String,
    pub profile: Profile,
    /// Why its result cannot be reused.
    pub reason: String,
}

/// How the branch's scan is doing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum ScanStatus {
    /// It still runs.
    Scanning,
    /// It ended; its last step is shown.
    Scanned,
    /// It failed, and why; what it published before stays shown.
    Failed { reason: String },
}

fn segment(text: String, tone: Tone) -> Vec<Segment> {
    vec![Segment {
        text,
        tone: Some(tone),
    }]
}

fn eval_row(eval: &CurrentEval) -> TreeNode {
    let tone = Tone::from(eval.plan);
    TreeNode {
        id: NodeId::eval(eval.id.clone()).into(),
        kind: NodeKind::Eval,
        glyph: eval.plan.glyph().into(),
        tone,
        weight: Weight::Normal,
        name: eval.name.clone(),
        marks: String::new(),
        text: segment(eval.plan.word().into(), tone),
        right: eval.title.clone(),
        changed: false,
        done: false,
        attention: false,
        urgent: false,
        upstream: Vec::new(),
        children: Vec::new(),
    }
}

fn artifact_row(artifact: &CurrentArtifact) -> TreeNode {
    let tone = Tone::from(artifact.plan);
    TreeNode {
        id: node_id(&artifact.name),
        kind: NodeKind::Artifact,
        glyph: artifact.plan.glyph().into(),
        tone,
        weight: Weight::Normal,
        name: artifact.name.to_string(),
        marks: String::new(),
        text: segment(artifact.text(), tone),
        right: String::new(),
        changed: false,
        done: false,
        attention: false,
        urgent: false,
        upstream: Vec::new(),
        children: artifact.evals.iter().map(eval_row).collect(),
    }
}

/// The row of the Artifact `node` of `current`, with its evals.
pub(crate) fn row(current: &Current, node: &NodeId) -> Option<TreeNode> {
    current
        .artifacts
        .iter()
        .find(|artifact| node_id(&artifact.name).inner() == node)
        .map(artifact_row)
}

/// The newest step of `branch`'s Current, and how its scan is doing.
fn view(currents: &Currents, branch: BranchKey) -> Result<CurrentView, Failure> {
    let place = branch.to_place();
    let scans = currents.state.lock().expect("currents lock");
    let shown = scans.shown(&place)?;
    let current = &shown.current;
    let count = |artifacts: usize| u32::try_from(artifacts).unwrap_or(u32::MAX);
    let scanning = scans
        .running
        .get(&place)
        .filter(|active| matches!(active.read, Read::Status(_)))
        .map(|active| active.left.map(count));
    let scan = if scanning.is_some() {
        ScanStatus::Scanning
    } else {
        match scans.failed.get(&place).cloned() {
            Some(reason) => ScanStatus::Failed { reason },
            None => ScanStatus::Scanned,
        }
    };
    Ok(CurrentView {
        branch,
        scanned_at: current.scanned_at.map(Into::into),
        revision: shown.revision,
        declarations: shown.declarations,
        scan,
        checking: scanning.flatten(),
        artifacts: count(current.artifacts.len()),
        would_run: current
            .artifacts
            .iter()
            .flat_map(|artifact| {
                artifact
                    .evals
                    .iter()
                    .filter(|eval| eval.plan == live::Plan::Run)
                    .map(|eval| WouldRun {
                        node: NodeId::eval(eval.id.clone()).into(),
                        artifact: artifact.name.to_string(),
                        name: eval.name.clone(),
                        title: eval.title.clone(),
                        profile: Profile::from(eval.kind),
                        reason: eval.reason.clone(),
                    })
            })
            .collect(),
    })
}

/// The graph of `current`, every Artifact lit and noted by what verify would do.
pub(crate) fn shape(current: &Current) -> Shape {
    Shape {
        nodes: current.artifacts.iter().map(node).collect(),
        edges: current.edges.iter().map(edge).collect(),
    }
}

pub(super) fn node(artifact: &CurrentArtifact) -> GraphNode {
    GraphNode {
        id: node_id(&artifact.name),
        name: artifact.name.to_string(),
        light: artifact.plan.into(),
        tally: artifact.tally().map(super::Tally::from),
        note: Some(artifact.text()),
        parts: artifact.parts.iter().map(node_id).collect(),
    }
}

pub(super) fn edge(edge: &live::CurrentEdge) -> GraphEdge {
    GraphEdge {
        source: node_id(&edge.from),
        target: node_id(&edge.to),
        light: edge.plan.into(),
    }
}

fn plan_line(plan: live::Plan, text: String, reason: &str) -> PlanLine {
    PlanLine {
        glyph: plan.glyph().into(),
        text,
        tone: plan.into(),
        reason: reason.to_owned(),
    }
}

fn section(name: SectionName, title: &str, fields: Vec<Field>) -> Option<SectionView> {
    (!fields.is_empty()).then(|| SectionView {
        name,
        title: title.into(),
        fields,
        waits: Vec::new(),
    })
}

fn field(key: &str, value: impl Into<String>) -> Field {
    Field {
        key: key.into(),
        value: value.into(),
    }
}

/// The Detail of `node` of `current`: an Artifact's or an eval's.
pub(crate) fn detail(
    current: &Current,
    source: Source,
    node: &NodeId,
) -> Result<DetailView, Failure> {
    let missing = || Failure::Missing(format!("{node} is not in this Current."));
    let target = artifactize_core::monitor::Target::from(node);
    let (target, title, plan, sections, card, profile) = match &target {
        artifactize_core::monitor::Target::Artifact(name) => {
            let artifact = current
                .artifacts
                .iter()
                .find(|artifact| &artifact.name == name)
                .ok_or_else(missing)?;
            let fields = vec![
                field("Path", artifact.path.to_string()),
                field("Kind", format!("{:?}", artifact.kind).to_lowercase()),
                field("State", artifact.state.to_string()),
                field("Reason", artifact.reason.clone()),
            ];
            (
                DetailTarget::Artifact,
                format!("Artifact {name}"),
                plan_line(artifact.plan, artifact.text(), &artifact.reason),
                section(SectionName::What, "What", fields),
                None,
                None,
            )
        }
        artifactize_core::monitor::Target::Eval(id) => {
            let eval = current
                .artifacts
                .iter()
                .flat_map(|artifact| &artifact.evals)
                .find(|eval| &eval.id == id)
                .ok_or_else(missing)?;
            let fields = eval
                .facts
                .iter()
                .map(|(key, value)| field(key, value.clone()))
                .collect();
            (
                DetailTarget::Eval,
                format!("{} · {}", eval.id, eval.title),
                plan_line(eval.plan, eval.plan.word().into(), &eval.reason),
                section(SectionName::Technical, "Technical", fields),
                Some(CardView::from(eval.card.clone())),
                Some(Profile::from(eval.kind)),
            )
        }
        artifactize_core::monitor::Target::Run => return Err(missing()),
    };
    Ok(DetailView {
        source,
        node: node.clone().into(),
        target,
        summary: format!("{} · {}", plan.text, plan.reason),
        title,
        request: None,
        profile,
        mark: None,
        plan: Some(plan),
        outcome: None,
        sections: sections.into_iter().collect(),
        evidence: None,
        card,
        running: false,
    })
}

/// Open the graph without asking for any status.
#[tauri::command]
#[specta::specta]
pub async fn current_open(
    app: tauri::State<'_, App>,
    branch: BranchKey,
    refresh: bool,
) -> Result<CurrentView, Failure> {
    if !refresh && let Ok(current) = view(&app.currents, branch.clone()) {
        return Ok(current);
    }
    load(&app, branch, Read::Shape).await
}

/// Request status for the chosen Artifact or, with no selection, the workspace.
#[tauri::command]
#[specta::specta]
pub async fn current_scan(
    app: tauri::State<'_, App>,
    branch: BranchKey,
    node: Option<crate::ids::NodeKey>,
) -> Result<CurrentView, Failure> {
    let selection = match node
        .as_ref()
        .map(|node| artifactize_core::monitor::Target::from(node.inner()))
    {
        Some(artifactize_core::monitor::Target::Artifact(artifact_id)) => {
            Selection::Artifact { artifact_id }
        }
        Some(_) => {
            return Err(Failure::Invalid(
                "Select an Artifact to check its status.".into(),
            ));
        }
        None => Selection::All,
    };
    load(&app, branch, Read::Status(selection)).await
}

#[tauri::command]
#[specta::specta]
pub fn current_cancel(app: tauri::State<'_, App>, branch: BranchKey) {
    app.currents.cancel(&branch.to_place());
}

/// Stop and release the graph no window is showing.
#[tauri::command]
#[specta::specta]
pub fn current_close(app: tauri::State<'_, App>, branch: BranchKey) {
    app.currents.close(&branch.to_place());
}

/// Relight only the requests a finished Run recorded, without reading or hashing the worktree.
#[tauri::command]
#[specta::specta]
pub async fn current_run(
    app: tauri::State<'_, App>,
    branch: BranchKey,
    run: crate::ids::RunKey,
) -> Result<CurrentView, Failure> {
    let state = &app.launch.state;
    let run = run.into_inner();
    let place = branch.to_place();
    let evidence = live::current_run(state, &place, &run)
        .await
        .map_err(Failure::Read)?;
    app.currents.apply_run(&place, evidence);
    view(&app.currents, branch)
}

async fn load(app: &App, branch: BranchKey, read: Read) -> Result<CurrentView, Failure> {
    let place = branch.to_place();
    let is_shape = read == Read::Shape;
    let opening = if is_shape {
        None
    } else {
        Some(app.currents.shown(&place)?.opening)
    };
    let workspace = app.current_workspace(&branch).await?;
    let sites = app
        .currents
        .shown(&place)
        .ok()
        .map(|shown| shown.current.sites.clone());
    let mut stage = match app.currents.request(&place, workspace, read, opening)? {
        Request::Join(stage) => stage,
        Request::Run(Fresh {
            scan,
            token,
            stage,
            workspace,
            read,
        }) => {
            let receiver = stage.subscribe();
            let currents = app.currents.clone();
            let state = app.launch.state.clone();
            tauri::async_runtime::spawn(async move {
                let found = match read {
                    Read::Shape => tokio::task::spawn_blocking(move || live::outline(&workspace))
                        .await
                        .map_err(|error| error.to_string())
                        .and_then(|result| result),
                    Read::Status(selection) => {
                        stage.send_replace(Stage::Published);
                        live::scan_scope(
                            &workspace,
                            &state,
                            &selection,
                            sites,
                            token.clone(),
                            |left| currents.progress(&place, scan, left),
                        )
                        .await
                    }
                };
                let outcome = found.map(|current| {
                    currents.publish(&place, scan, current);
                });
                currents.end(&place, scan, outcome.clone().err());
                stage.send_replace(Stage::Ended(outcome));
            });
            receiver
        }
    };
    if is_shape || app.currents.shown(&branch.to_place()).is_err() {
        let settled = stage
            .wait_for(|stage| matches!(stage, Stage::Ended(_)))
            .await
            .map_err(|_| Failure::Read("The graph read stopped before publishing.".into()))?;
        if let Stage::Ended(Err(error)) = &*settled {
            return Err(Failure::Read(error.clone()));
        }
    }
    view(&app.currents, branch)
}

/// The newest step of `branch`'s Current, without scanning.
#[tauri::command]
#[specta::specta]
pub async fn current_view(
    app: tauri::State<'_, App>,
    branch: BranchKey,
) -> Result<CurrentView, Failure> {
    view(&app.currents, branch)
}

#[cfg(test)]
mod tests;
