//! The Detail of a tree row: the monitor's sections in their order, and saved runtime logs.
//! Human requests open the shared Human Detail ([`crate::human`]); Agent requests read their
//! session ([`crate::transcript`]).
use crate::graph::Source;
use crate::ids::NodeKey;
use crate::{
    App, Failure,
    status::{Mark, Tone},
};
use artifactize_core::{
    config::ProfileKind,
    monitor::{self, NodeId, Section, Target},
    scope::{self, Instruction},
};
use serde::Serialize;
use specta::Type;
use time::OffsetDateTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Profile {
    Runtime,
    Agent,
    Human,
}

/// What a Detail describes, from the library's [`Target`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum DetailTarget {
    Run,
    Artifact,
    Eval,
}

impl From<&Target> for DetailTarget {
    fn from(target: &Target) -> Self {
        match target {
            Target::Run => Self::Run,
            Target::Artifact(_) => Self::Artifact,
            Target::Eval(_) => Self::Eval,
        }
    }
}

impl From<ProfileKind> for Profile {
    fn from(kind: ProfileKind) -> Self {
        match kind {
            ProfileKind::Runtime => Self::Runtime,
            ProfileKind::Agent => Self::Agent,
            ProfileKind::Human => Self::Human,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum SectionName {
    Outcome,
    Waits,
    What,
    Provenance,
    Technical,
}

impl From<Section> for SectionName {
    fn from(section: Section) -> Self {
        match section {
            Section::Outcome => Self::Outcome,
            Section::Waits => Self::Waits,
            Section::What => Self::What,
            Section::Provenance => Self::Provenance,
            Section::Technical => Self::Technical,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Field {
    pub key: String,
    pub value: String,
}

/// One `Waits for` line: an upstream Artifact, or (`pending`) one of its unfinished evals.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WaitLine {
    pub text: String,
    pub pending: bool,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SectionView {
    pub name: SectionName,
    pub title: String,
    pub fields: Vec<Field>,
    /// The `Waits for` section's lines.
    pub waits: Vec<WaitLine>,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Evidence {
    pub title: String,
    pub text: String,
}

/// One entry of an eval's result: a text, or its issues.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ResultEntry {
    Text { key: String, text: String },
    Items { key: String, items: Vec<ResultItem> },
}

/// An issue: its priority or its exit code as the head (`P1`, `exit 7`), then its reason.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ResultItem {
    pub head: Option<String>,
    pub fields: Vec<Field>,
}

/// A piece of an instruction as the window draws it: its own text, or an Artifact it names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum InstructionPart {
    Text {
        text: String,
    },
    /// An Artifact the instruction names, with its path where it is known.
    Artifact {
        name: String,
        path: Option<String>,
    },
}

/// The library's instruction as the window's parts.
pub fn instruction(shown: &Instruction) -> Vec<InstructionPart> {
    shown
        .parts
        .iter()
        .map(|part| match part {
            scope::InstructionPart::Text(text) => InstructionPart::Text { text: text.clone() },
            scope::InstructionPart::Artifact(name) => InstructionPart::Artifact {
                name: name.to_string(),
                path: shown.paths.get(name).cloned(),
            },
        })
        .collect()
}

/// An eval at a glance, from the library's [`monitor::Card`].
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CardView {
    pub instruction: Vec<InstructionPart>,
    /// `None` until the eval has a result.
    pub result: Option<Vec<ResultEntry>>,
    /// The whole result as saved, for Debug.
    pub raw: Option<String>,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
    pub reused: bool,
    pub took: Option<String>,
    pub tokens: Option<u32>,
    pub model: Option<String>,
}

/// A result's issues as one entry: each led by its priority or exit code, or `none`.
pub fn issue_entries(issues: &[artifactize_core::inspect::Issue]) -> Vec<ResultEntry> {
    let key = "issues".to_owned();
    vec![if issues.is_empty() {
        ResultEntry::Text {
            key,
            text: "none".to_owned(),
        }
    } else {
        ResultEntry::Items {
            key,
            items: issues
                .iter()
                .map(|issue| ResultItem {
                    head: issue
                        .priority
                        .map(|priority| priority.to_string())
                        .or(issue.exit_code.map(|code| format!("exit {code}"))),
                    fields: vec![Field {
                        key: "reason".to_owned(),
                        value: issue.reason.clone(),
                    }],
                })
                .collect(),
        }
    }]
}

impl From<monitor::Card> for CardView {
    fn from(card: monitor::Card) -> Self {
        Self {
            instruction: instruction(&card.instruction),
            result: card.issues.as_deref().map(issue_entries),
            raw: card.raw,
            exit_code: card.exit_code,
            error: card.error,
            reused: card.reused,
            took: card.took,
            tokens: card
                .tokens
                .map(|tokens| u32::try_from(tokens).unwrap_or(u32::MAX)),
            model: card.model,
        }
    }
}

/// On a Current: what verify would do with the Artifact or eval, and why.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PlanLine {
    pub glyph: String,
    /// `would run (2 evals)`, `reused`, `waiting` or `blocked`.
    pub text: String,
    pub tone: Tone,
    pub reason: String,
}

/// How many of a Run's evals ended in one status.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Count {
    pub mark: Mark,
    pub count: u32,
}

/// A Run's outcome as its Detail leads with it: what its header row leaves out.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RunOutcome {
    /// The evals that failed, RED then ERROR, each by its status and ID.
    pub failed: Vec<crate::browse::Attention>,
    /// How many evals are in each status, most urgent first.
    pub tally: Vec<Count>,
    /// How long it took, or has run so far.
    pub took: String,
    pub finished: bool,
    /// What its requester said it is working on (`verify --comment`), in full.
    pub comment: Option<String>,
}

/// The facts a Run's [`RunOutcome`] says, left out of its sections so each is said once: its
/// status, its comment, the verdict at its end and its counts.
const OUTCOME: [&str; 4] = ["Status", "Comment", "Validation", "Counts"];

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DetailView {
    pub source: Source,
    pub node: NodeKey,
    pub target: DetailTarget,
    pub title: String,
    /// One-line outcome: state, elapsed time, profile and dependencies.
    pub summary: String,
    /// The eval's request, when it has one in this Run.
    pub request: Option<crate::ids::RequestKey>,
    pub profile: Option<Profile>,
    pub mark: Option<Mark>,
    /// On a Current, in place of a status: what verify would do.
    pub plan: Option<PlanLine>,
    /// A Run's outcome, which leads its Detail.
    pub outcome: Option<RunOutcome>,
    /// Outcome → Waits for → What → Provenance → Technical; empty sections are left out.
    pub sections: Vec<SectionView>,
    /// Saved runtime stdout/stderr, or why there are none.
    pub evidence: Option<Evidence>,
    /// An eval's status line, instruction and result; `None` for an Artifact or the Run.
    pub card: Option<CardView>,
    /// A running request: its Detail follows live changes.
    pub running: bool,
}

/// The Detail of `node` in Run `run` with its `requests`: the monitor's model, laid out.
pub fn view(
    state: &std::path::Path,
    run: &artifactize_core::runs::RunView,
    requests: &[artifactize_core::inspect::RequestView],
    id: &NodeId,
    now: OffsetDateTime,
) -> DetailView {
    let target = Target::from(id);
    let detail = monitor::detail(run, requests, &target, now);
    let request = match &target {
        Target::Eval(eval) => requests.iter().find(|view| &view.request.eval_id == eval),
        _ => None,
    };
    let progress = (target == Target::Run).then(|| monitor::progress(run, requests, now));
    let outcome = progress.as_ref().map(|progress| {
        let count = |value: u64| u32::try_from(value).unwrap_or(u32::MAX);
        RunOutcome {
            failed: progress
                .needs
                .iter()
                .filter(|(status, _)| {
                    matches!(status, monitor::Status::Red | monitor::Status::Error)
                })
                .map(|(status, eval)| crate::browse::Attention {
                    mark: (*status).into(),
                    text: eval.clone(),
                })
                .collect(),
            tally: progress
                .counts
                .iter()
                .map(|(status, value)| Count {
                    mark: (*status).into(),
                    count: count(*value),
                })
                .collect(),
            took: progress.elapsed.clone(),
            finished: progress.finished(),
            comment: progress.comment.clone(),
        }
    });
    let sections = Section::ALL
        .into_iter()
        .filter_map(|section| {
            let fields: Vec<_> = detail
                .fields
                .iter()
                .filter(|(key, _)| {
                    let group = if outcome.is_some() && *key == "Waiting" {
                        Section::Waits
                    } else {
                        Section::of(key)
                    };
                    group == section
                })
                .filter(|(key, _)| outcome.is_none() || !OUTCOME.contains(key))
                .collect();
            if fields.is_empty() {
                return None;
            }
            let waits = if section == Section::Waits {
                fields
                    .iter()
                    .flat_map(|(_, value)| value.lines())
                    .map(|line| WaitLine {
                        pending: line.starts_with(' '),
                        text: line.trim_start().to_owned(),
                    })
                    .collect()
            } else {
                Vec::new()
            };
            Some(SectionView {
                name: section.into(),
                title: section.name().into(),
                fields: fields
                    .into_iter()
                    .filter(|_| section != Section::Waits)
                    .map(|(key, value)| Field {
                        key: (*key).into(),
                        value: value.clone(),
                    })
                    .collect(),
                waits,
            })
        })
        .collect();
    let evidence = request
        .filter(|view| view.request.profile.kind() == ProfileKind::Runtime)
        .map(|view| monitor::evidence(state, view))
        .filter(|evidence| !evidence.is_empty())
        .map(|evidence| Evidence {
            title: evidence.title,
            text: evidence.text,
        });
    DetailView {
        source: Source::Run {
            run: run.run.id.clone().into(),
        },
        plan: None,
        node: id.clone().into(),
        target: (&target).into(),
        title: detail.title.clone(),
        summary: detail.summary.clone(),
        request: request.map(|view| view.request.id.clone().into()),
        profile: request.map(|view| view.request.profile.kind().into()),
        mark: request
            .map(|view| monitor::Status::from(view.request.status()).into())
            .or_else(|| progress.as_ref().map(|progress| progress.status.into())),
        outcome,
        running: request.is_some_and(|view| {
            view.request.status() == artifactize_core::types::RequestStatus::Running
        }),
        sections,
        evidence,
        card: request.map(|view| monitor::card(run, view, now).into()),
    }
}

/// The Detail of `node` of `source`: in the shown Run, from the shown snapshot, or in a
/// branch's Current, from its last scan. A large Run takes a moment to derive, so it is built
/// off the window's thread.
#[tauri::command]
#[specta::specta]
pub async fn detail(
    app: tauri::State<'_, App>,
    source: Source,
    node: NodeKey,
) -> Result<DetailView, Failure> {
    let id: NodeId = node.into_inner();
    match &source {
        Source::Run { run } => {
            let selected = app.browse.selected(&run.clone().into_inner())?;
            let state = app.launch.state.clone();
            crate::failure::joined(
                tokio::task::spawn_blocking(move || {
                    view(
                        &state,
                        &selected.run,
                        &selected.requests,
                        &id,
                        OffsetDateTime::now_utc(),
                    )
                })
                .await,
            )
        }
        Source::Current { branch } => {
            let shown = app.currents.shown(&branch.to_place())?;
            crate::graph::current::detail(&shown.current, source.clone(), &id)
        }
    }
}

/// The row of `node` in `source`'s tree: in the shown Run an Artifact with its evals, or the
/// Run's own row; in a Current an Artifact with its evals; `None` when it no longer has it.
#[tauri::command]
#[specta::specta]
pub async fn detail_row(
    app: tauri::State<'_, App>,
    source: Source,
    node: NodeKey,
) -> Result<Option<crate::browse::TreeNode>, Failure> {
    let id = node.into_inner();
    match source {
        Source::Run { run } => {
            let selected = app.browse.selected(&run.into_inner())?;
            Ok(crate::browse::row(
                &selected.run,
                &selected.tree,
                &id,
                OffsetDateTime::now_utc(),
            ))
        }
        Source::Current { branch } => {
            let shown = app.currents.shown(&branch.to_place())?;
            Ok(crate::graph::current::row(&shown.current, &id))
        }
    }
}
