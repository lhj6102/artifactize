//! Eval view states: what one tree row shows, derived from the saved definitions and the
//! current request states with the readiness rules of [`crate::graph`].
//!
//! Each Eval has its own references and gates, and its target's children count as references;
//! its own Artifact and that Artifact's cycle peers never gate it. In a Run with
//! `--ignore-gates` only a Human eval's own Artifact gates it.
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
};

use super::Saved;
use crate::{
    graph::EvalStatus,
    store::RequestView,
    types::{ArtifactName, EvalId, RequestStatus},
};

/// Where a done eval's GREEN came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Executed,
    Provisional,
    Reused,
    /// A saved result the Run used for an eval it has no request for.
    Saved,
}

/// Why a queued eval has not started although nothing upstream holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Queue {
    /// Ready, waiting for scheduler admission without a Run cap.
    Ready,
    /// Waiting for the Run's explicitly chosen `--jobs` cap.
    Jobs,
    /// Waiting for a backend slot (limits.json); holds the backend name.
    Slot(crate::config::Backend),
    /// Waiting for the running execution of the same reuse key.
    Joined,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Activity {
    Running,
    /// The claimant, when someone has claimed it.
    Human(Option<crate::types::ReviewerId>),
    Queued(Queue),
}

/// The Artifacts an eval waits for, most actionable first, and one level of root cause when
/// every one of them is itself waiting: `(via, root)` reads "via waits for root".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waits {
    pub artifacts: Vec<crate::types::ArtifactName>,
    pub root: Option<(crate::types::ArtifactName, crate::types::ArtifactName)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotRun {
    /// A finished Run ended while the eval still waited for these Artifacts.
    Dependency(Waits),
    Budget,
    Stale,
    Unreviewed,
    /// The eval has no request in this Run.
    Absent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvalView {
    Done(Source),
    /// `verdict` is RED; otherwise an operational ERROR.
    Failed {
        verdict: bool,
    },
    InProgress(Activity),
    /// Only while the Run is running.
    WaitingOn(Waits),
    /// Upstream failed with a RED verdict or is itself blocked.
    BlockedBy(Vec<crate::types::ArtifactName>),
    NotRun(NotRun),
}

/// Roll-up urgency, ordered from failed to done for eval rows and Artifact completions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rank {
    Failed,
    InProgress,
    Blocked,
    Waiting,
    NotRun,
    Done,
}

impl EvalView {
    pub fn rank(&self) -> Rank {
        match self {
            Self::Failed { .. } => Rank::Failed,
            Self::InProgress(_) => Rank::InProgress,
            Self::BlockedBy(_) => Rank::Blocked,
            Self::WaitingOn(_) => Rank::Waiting,
            Self::NotRun(_) => Rank::NotRun,
            Self::Done(_) => Rank::Done,
        }
    }
}

/// The most urgent kind of activity in an in-progress Artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Busy {
    Running,
    Human,
    Queued,
}

/// An Artifact's evaluation as a whole, as shown where another eval waits for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Completion {
    /// Every eval is done; also basis Artifacts and Artifacts without evals.
    Complete,
    InProgress(Busy),
    /// Some eval waits, is blocked or did not run.
    Waiting {
        blocked: bool,
    },
    /// `verdict` when an eval is RED, otherwise only operational ERRORs.
    Failed {
        verdict: bool,
    },
}

impl Completion {
    /// Order of X: failed, in progress, waiting, complete; blocked completions still wait.
    pub(super) fn rank(self) -> Rank {
        match self {
            Self::Failed { .. } => Rank::Failed,
            Self::InProgress(_) => Rank::InProgress,
            Self::Waiting { .. } => Rank::Waiting,
            Self::Complete => Rank::Done,
        }
    }
}

/// One Artifact an eval depends on, with its current completion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upstream {
    pub artifact: crate::types::ArtifactName,
    pub completion: Completion,
}

/// Per-Run index from saved definitions: display order, evals per Artifact and the
/// Artifacts each eval depends on. Built in one pass over the definitions and requests.
pub(super) struct Index<'a> {
    pub order: Vec<&'a ArtifactName>,
    position: HashMap<&'a ArtifactName, usize>,
    requests: HashMap<&'a EvalId, &'a RequestView>,
    pub evals: BTreeMap<&'a ArtifactName, Vec<&'a EvalId>>,
    /// Eval → direct dependency Artifacts, in display order.
    pub upstream: BTreeMap<&'a EvalId, Vec<&'a ArtifactName>>,
    gates: BTreeMap<&'a EvalId, Vec<&'a EvalId>>,
    execution_order: Vec<&'a EvalId>,
    targets: BTreeMap<&'a EvalId, &'a ArtifactName>,
    /// Artifact → its cycle peers (same component), by name.
    pub peers: BTreeMap<&'a ArtifactName, Vec<&'a ArtifactName>>,
    /// Artifact → the Artifacts it is directly composed of.
    pub parts: BTreeMap<&'a ArtifactName, Vec<&'a ArtifactName>>,
    pub cyclic: BTreeSet<&'a ArtifactName>,
}

type Component = crate::store::definitions::Component;

fn members(component: &Component) -> Vec<&ArtifactName> {
    component.artifacts.value().into_iter().flatten().collect()
}

impl<'a> Index<'a> {
    pub fn new(saved: &Saved<'a>) -> Self {
        let order = saved.artifact_ids();
        let position: HashMap<_, _> = order
            .iter()
            .enumerate()
            .map(|(index, id)| (*id, index))
            .collect();
        let mut requests = HashMap::new();
        for view in saved.requests {
            requests.entry(&view.request.eval_id).or_insert(view);
        }
        let definitions: HashMap<_, _> = saved
            .eval_definitions()
            .iter()
            .map(|eval| (&eval.id, eval))
            .collect();
        // Saved Eval definitions targeting each Artifact, then requests without one.
        let mut targets: HashMap<&ArtifactName, Vec<&EvalId>> = HashMap::new();
        for eval in saved.eval_definitions() {
            targets.entry(&eval.target).or_default().push(&eval.id);
        }
        for view in saved.requests {
            let request = &view.request;
            if !definitions.contains_key(&request.eval_id) {
                let evals = targets.entry(&request.target).or_default();
                if !evals.contains(&&request.eval_id) {
                    evals.push(&request.eval_id);
                }
            }
        }
        let evals: BTreeMap<_, _> = order
            .iter()
            .map(|&artifact| {
                let mut ids = targets.remove(artifact).unwrap_or_default();
                ids.sort_unstable();
                (artifact, ids)
            })
            .collect();
        let components = saved.components();
        let mut peers = BTreeMap::new();
        let mut cyclic = BTreeSet::new();
        for component in components {
            let mut names = members(component);
            names.sort_unstable();
            for &artifact in &names {
                peers.insert(
                    artifact,
                    names.iter().copied().filter(|id| *id != artifact).collect(),
                );
                if component.cyclic.value() == Some(&true) {
                    cyclic.insert(artifact);
                }
            }
        }
        let targets: BTreeMap<_, _> = evals
            .iter()
            .flat_map(|(&target, ids)| ids.iter().map(move |&id| (id, target)))
            .collect();
        // An eval depends on what it references.
        let inputs: BTreeMap<_, Vec<_>> = targets
            .iter()
            .map(|(&eval, _)| {
                let deps: Vec<_> = definitions
                    .get(eval)
                    .and_then(|definition| definition.deps.value())
                    .map(|deps| deps.iter().collect())
                    .unwrap_or_else(|| {
                        requests
                            .get(eval)
                            .map_or(Vec::new(), |view| view.request.deps.iter().collect())
                    });
                (eval, deps)
            })
            .collect();
        let human = |eval: &EvalId| match requests.get(eval) {
            Some(view) => view.request.profile.kind() == crate::config::ProfileKind::Human,
            None => definitions
                .get(eval)
                .and_then(|definition| definition.declaration.value())
                .and_then(|declaration| declaration.profile.value())
                .is_some_and(|profile| {
                    matches!(profile.known, crate::config::StoredProfile::Human { .. })
                }),
        };
        let links = saved
            .definitions()
            .into_iter()
            .flat_map(|graph| graph.relations())
            .filter(|relation| {
                matches!(relation.kind, crate::store::definitions::RelationKind::Link)
            })
            .map(|relation| (&relation.target, &relation.source))
            .collect();
        let schedule =
            crate::graph::schedule::Schedule::new(targets.iter().map(|(&eval, &target)| {
                crate::graph::schedule::Input {
                    id: eval,
                    target,
                    deps: crate::graph::schedule::linked(
                        target,
                        inputs[eval].iter().copied(),
                        &links,
                    ),
                    human: human(eval),
                }
            }));
        let upstream = inputs
            .into_iter()
            .map(|(eval, mut deps)| {
                deps.extend(schedule.gates[eval].iter().map(|gate| targets[gate]));
                let mut deps: Vec<_> = deps
                    .into_iter()
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                deps.sort_by_key(|id| position.get(id).copied().unwrap_or(usize::MAX));
                (eval, deps)
            })
            .collect();
        let execution_order = schedule.order;
        let mut gates = schedule.gates;
        // `--ignore-gates` keeps only a Human eval's own Artifact as a gate, as the graph does.
        if saved.run.run.modes.ignore_gates {
            for (eval, gates) in &mut gates {
                gates.retain(|gate| targets[gate] == targets[eval]);
            }
        }
        Self {
            order,
            position,
            requests,
            evals,
            upstream,
            gates,
            execution_order,
            targets,
            peers,
            parts: saved.parts(),
            cyclic,
        }
    }
}

/// Lazily derived views over one Run, using the same Eval gates as live scheduling.
pub(super) struct States<'a> {
    run: &'a crate::store::Run,
    #[cfg(any(test, feature = "test-support"))]
    pub derivations: std::cell::Cell<usize>,
    pub index: Index<'a>,
    pub running: bool,
    classifications: HashMap<&'a EvalId, EvalView>,
    views: RefCell<HashMap<&'a EvalId, EvalView>>,
    effective: RefCell<HashMap<&'a EvalId, Option<EvalStatus>>>,
    completions: HashMap<&'a ArtifactName, Completion>,
    waits: RefCell<HashMap<&'a ArtifactName, Vec<ArtifactName>>>,
    held: HashMap<&'a EvalId, bool>,
}

impl<'a> States<'a> {
    /// Derive every Artifact once, upstream before downstream, so each lookup afterwards
    /// is memoized and no derivation recurses along a long dependency chain.
    pub fn new(saved: &Saved<'a>) -> Self {
        let run = &saved.run.run;
        let mut states = Self {
            run,
            #[cfg(any(test, feature = "test-support"))]
            derivations: std::cell::Cell::new(0),
            index: Index::new(saved),
            running: run.status().is_open(),
            classifications: HashMap::new(),
            views: RefCell::new(HashMap::new()),
            effective: RefCell::new(HashMap::new()),
            completions: HashMap::new(),
            waits: RefCell::new(HashMap::new()),
            held: HashMap::new(),
        };
        for &eval in &states.index.execution_order {
            states.effective(eval);
            let held = states.index.gates[eval].iter().any(|&gate| {
                matches!(
                    states.effective(gate),
                    EvalStatus::Red | EvalStatus::Blocked | EvalStatus::Error
                ) || states.held[gate]
            });
            states.held.insert(eval, held);
        }
        states.classifications = states
            .index
            .execution_order
            .iter()
            .map(|&eval| (eval, states.derive(eval)))
            .collect();
        states.completions = states.part_completions();
        for artifact in &states.index.order {
            states.waits_of(artifact);
        }
        states
    }

    /// Roll up after each Artifact's parts, without recursing on even very deep saved graphs.
    fn part_completions(&self) -> HashMap<&'a ArtifactName, Completion> {
        let mut seen = HashSet::new();
        let mut completions = HashMap::with_capacity(self.index.order.len());
        // A partial older snapshot may name a part directly without an Artifact row of its own.
        let roots = self
            .index
            .order
            .iter()
            .copied()
            .chain(self.index.parts.keys().copied());
        for start in roots {
            if !seen.insert(start) {
                continue;
            }
            let mut stack = vec![(start, self.parts_of(start).iter())];
            while let Some((artifact, parts)) = stack.last_mut() {
                if let Some(&part) = parts.next() {
                    if seen.insert(part) {
                        stack.push((part, self.parts_of(part).iter()));
                    }
                } else {
                    let own = self.own_completion(artifact);
                    let completion = self
                        .parts_of(artifact)
                        .iter()
                        .map(|part| completions[part])
                        .chain([own])
                        .min_by_key(|completion| match completion {
                            Completion::Failed { verdict } => (completion.rank(), *verdict),
                            _ => (completion.rank(), true),
                        })
                        .expect("each rollup includes its own completion");
                    completions.insert(*artifact, completion);
                    stack.pop();
                }
            }
        }
        completions
    }

    fn parts_of(&self, artifact: &ArtifactName) -> &[&'a ArtifactName] {
        self.index.parts.get(artifact).map_or(&[], Vec::as_slice)
    }

    /// The Artifact id as borrowed from the index, for memo keys.
    fn key(&self, artifact: &ArtifactName) -> Option<&'a ArtifactName> {
        self.index
            .position
            .get_key_value(artifact)
            .map(|(&id, _)| id)
    }

    pub fn request(&self, eval: &EvalId) -> Option<&'a RequestView> {
        self.index.requests.get(eval).copied()
    }

    /// Evidence the graph used for an eval without a request in this Run: the Run's
    /// record of saved results, or for older Runs the validation saved at their end.
    fn outside(&self, eval: &EvalId) -> Option<RequestStatus> {
        if let Some(status) = self.run.evidence.get(eval) {
            return Some(*status);
        }
        let saved = self.run.validation.snapshot()?.evals.value()?;
        let status = *saved
            .iter()
            .find(|saved| &saved.id == eval)?
            .status
            .value()?;
        matches!(
            status,
            RequestStatus::Green | RequestStatus::Red | RequestStatus::Error | RequestStatus::Stale
        )
        .then_some(status)
    }

    pub fn evals(&self, artifact: &ArtifactName) -> &[&'a EvalId] {
        self.index.evals.get(artifact).map_or(&[], Vec::as_slice)
    }

    pub fn upstream(&self, eval: &EvalId) -> &[&'a ArtifactName] {
        self.index.upstream.get(eval).map_or(&[], Vec::as_slice)
    }

    fn position(&self, artifact: &ArtifactName) -> usize {
        self.index
            .position
            .get(artifact)
            .copied()
            .unwrap_or(usize::MAX)
    }

    pub fn view(&self, eval: &'a EvalId) -> EvalView {
        if let Some(view) = self.views.borrow().get(eval) {
            return view.clone();
        }
        #[cfg(any(test, feature = "test-support"))]
        self.derivations.set(self.derivations.get() + 1);
        let mut view = self
            .classifications
            .get(eval)
            .cloned()
            .unwrap_or_else(|| self.derive(eval));
        match &mut view {
            EvalView::BlockedBy(artifacts) => self.rank_artifacts(artifacts),
            EvalView::WaitingOn(waits) | EvalView::NotRun(NotRun::Dependency(waits)) => {
                self.rank_artifacts(&mut waits.artifacts);
                waits.root = self.root(&waits.artifacts);
            }
            _ => {}
        }
        self.views.borrow_mut().insert(eval, view.clone());
        view
    }

    /// The eval's status as `graph.rs` evaluates it for gates: a GREEN result whose own
    /// gates are unmet still waits or is blocked, and never fulfils a downstream gate.
    pub fn effective(&self, eval: &'a EvalId) -> EvalStatus {
        if let Some(status) = self.effective.borrow().get(eval) {
            // Eval gates are acyclic; a revisit cannot supply a verdict.
            return status.unwrap_or(EvalStatus::Wait);
        }
        self.effective.borrow_mut().insert(eval, None);
        #[cfg(any(test, feature = "test-support"))]
        self.derivations.set(self.derivations.get() + 1);
        let status = self.evaluate(eval);
        self.effective.borrow_mut().insert(eval, Some(status));
        status
    }

    /// `Graph::evaluate` over the saved snapshot: gate readiness first, then
    /// the eval's own evidence.
    fn evaluate(&self, eval: &'a EvalId) -> EvalStatus {
        let request = self.request(eval).map(|view| &view.request);
        let status = request
            .map(|request| request.status())
            .or_else(|| self.outside(eval));
        let unmet: Vec<_> = self
            .index
            .gates
            .get(eval)
            .into_iter()
            .flatten()
            .map(|&gate| (gate, self.effective(gate)))
            .filter(|(_, status)| !status.passes_gate())
            .collect();
        if unmet
            .iter()
            .any(|&(gate, status)| self.status_blocks(eval, gate, status))
        {
            return EvalStatus::Blocked;
        }
        if !unmet.is_empty() {
            return EvalStatus::Wait;
        }
        match status {
            Some(RequestStatus::Deferred) => EvalStatus::Deferred,
            // A provisional result stands once nothing it relies on is pending any more.
            Some(RequestStatus::Provisional) if self.pending_gates(eval).next().is_none() => {
                EvalStatus::Green
            }
            Some(RequestStatus::Provisional) => EvalStatus::Provisional,
            Some(RequestStatus::Green) => EvalStatus::Green,
            Some(RequestStatus::Red) => EvalStatus::Red,
            Some(RequestStatus::Error) => EvalStatus::Error,
            Some(RequestStatus::Stale) => EvalStatus::Stale,
            _ => EvalStatus::Unreviewed,
        }
    }

    fn met(&self, artifact: &ArtifactName) -> bool {
        self.evals(artifact)
            .iter()
            .all(|eval| self.effective(eval) == EvalStatus::Green)
    }

    /// Classify a row without looking up other Artifacts' completions or describing root waits.
    /// A rollup needs this classification; only a shown row needs the ranked reasons.
    fn derive(&self, eval: &'a EvalId) -> EvalView {
        let Some(view) = self.request(eval) else {
            // A saved result the Run used without a request of its own.
            return match self.outside(eval) {
                Some(RequestStatus::Green) => EvalView::Done(Source::Saved),
                Some(RequestStatus::Red) => EvalView::Failed { verdict: true },
                Some(RequestStatus::Error) => EvalView::Failed { verdict: false },
                Some(RequestStatus::Stale) => EvalView::NotRun(NotRun::Stale),
                _ => EvalView::NotRun(NotRun::Absent),
            };
        };
        let request = &view.request;
        match request.status() {
            RequestStatus::Provisional if self.effective(eval) == EvalStatus::Provisional => {
                EvalView::Done(Source::Provisional)
            }
            RequestStatus::Provisional | RequestStatus::Green => {
                EvalView::Done(if crate::query::reused(request) {
                    Source::Reused
                } else {
                    Source::Executed
                })
            }
            RequestStatus::Red => EvalView::Failed { verdict: true },
            RequestStatus::Error => EvalView::Failed { verdict: false },
            RequestStatus::Running => EvalView::InProgress(Activity::Running),
            RequestStatus::WaitingHuman | RequestStatus::Deferred => EvalView::InProgress(
                Activity::Human(view.claim.as_ref().map(|claim| claim.reviewer.clone())),
            ),
            RequestStatus::BudgetExhausted => EvalView::NotRun(NotRun::Budget),
            RequestStatus::Stale => EvalView::NotRun(NotRun::Stale),
            RequestStatus::Queued
            | RequestStatus::WaitDependency
            | RequestStatus::Unreviewed
            | RequestStatus::Blocked => {
                let unmet = self.unmet_artifacts(eval);
                let blocking: Vec<_> = unmet
                    .iter()
                    .filter(|artifact| self.gate_blocks(eval, artifact))
                    .cloned()
                    .collect();
                if !blocking.is_empty() {
                    return EvalView::BlockedBy(blocking);
                }
                if self.run.modes.speculate {
                    return self.ready(view);
                }
                if !unmet.is_empty() {
                    let waits = Waits {
                        root: None,
                        artifacts: unmet,
                    };
                    return if self.running {
                        EvalView::WaitingOn(waits)
                    } else {
                        EvalView::NotRun(NotRun::Dependency(waits))
                    };
                }
                self.ready(view)
            }
        }
    }

    /// Nothing upstream holds the eval.
    fn ready(&self, view: &RequestView) -> EvalView {
        let request = &view.request;
        if !self.running || request.status() != RequestStatus::Queued {
            return EvalView::NotRun(NotRun::Unreviewed);
        }
        EvalView::InProgress(Activity::Queued(
            if let Some(crate::store::QueueReason::Slot { backend }) = request.state.queue_reason()
            {
                Queue::Slot(backend.clone())
            } else if request.execution_id.is_some() {
                Queue::Joined
            } else if self.run.jobs.is_some() {
                Queue::Jobs
            } else {
                Queue::Ready
            },
        ))
    }

    fn rank_artifacts(&self, artifacts: &mut [ArtifactName]) {
        artifacts
            .sort_by_key(|artifact| (self.completion(artifact).rank(), self.position(artifact)));
    }

    fn pending_gates(&self, eval: &EvalId) -> impl Iterator<Item = &'a EvalId> + '_ {
        self.index
            .gates
            .get(eval)
            .into_iter()
            .flatten()
            .copied()
            .filter(|gate| {
                matches!(
                    self.effective(gate),
                    EvalStatus::Deferred | EvalStatus::Provisional
                )
            })
    }

    /// Gates that pass only provisionally: a sign-off not yet submitted or an eval relying on one.
    fn pending(&self, eval: &EvalId) -> Vec<ArtifactName> {
        let mut artifacts: Vec<_> = self
            .pending_gates(eval)
            .map(|gate| self.index.targets[gate])
            .collect::<BTreeSet<_>>()
            .into_iter()
            .cloned()
            .collect();
        self.rank_artifacts(&mut artifacts);
        artifacts
    }

    /// Only this Eval's gates contribute waits; its Artifact and cycle peers never do.
    fn unmet_artifacts(&self, eval: &EvalId) -> Vec<ArtifactName> {
        self.index
            .gates
            .get(eval)
            .into_iter()
            .flatten()
            .filter(|&&gate| !self.effective(gate).passes_gate())
            .map(|gate| self.index.targets[gate])
            .collect::<BTreeSet<_>>()
            .into_iter()
            .cloned()
            .collect()
    }

    /// The Artifact's completion includes any parts, from the saved graph's rollup.
    pub fn completion(&self, artifact: &ArtifactName) -> Completion {
        self.completions
            .get(artifact)
            .copied()
            .unwrap_or(Completion::Complete)
    }

    fn own_completion(&self, artifact: &ArtifactName) -> Completion {
        let views = || {
            self.evals(artifact)
                .iter()
                .map(|eval| &self.classifications[eval])
        };
        let busy = views()
            .filter_map(|view| match view {
                EvalView::InProgress(Activity::Running) => Some(Busy::Running),
                EvalView::InProgress(Activity::Human(_)) => Some(Busy::Human),
                EvalView::InProgress(Activity::Queued(_)) => Some(Busy::Queued),
                _ => None,
            })
            .min();
        if views().any(|view| matches!(view, EvalView::Failed { .. })) {
            // ERROR before RED, like the Artifact's own row; blocking follows `blocks`.
            Completion::Failed {
                verdict: !views().any(|view| *view == EvalView::Failed { verdict: false }),
            }
        } else if let Some(busy) = busy {
            Completion::InProgress(busy)
        } else if views().any(|view| !matches!(view, EvalView::Done(_))) || !self.met(artifact) {
            Completion::Waiting {
                blocked: self.blocks(artifact)
                    || views().any(|view| matches!(view, EvalView::BlockedBy(_))),
            }
        } else {
            Completion::Complete
        }
    }

    /// Group only this Eval's actual gates, never unrelated Evals on the same material.
    fn gate_blocks(&self, eval: &EvalId, artifact: &ArtifactName) -> bool {
        self.index
            .gates
            .get(eval)
            .into_iter()
            .flatten()
            .filter(|gate| self.index.targets[*gate] == artifact)
            .any(|&gate| self.status_blocks(eval, gate, self.effective(gate)))
    }

    /// A RED or blocked gate blocks; an ERROR blocks under `--speculate`, and always when the
    /// gate is a machine eval of a Human eval's own Artifact.
    fn status_blocks(&self, eval: &EvalId, gate: &EvalId, status: EvalStatus) -> bool {
        match status {
            EvalStatus::Red | EvalStatus::Blocked => true,
            EvalStatus::Error => {
                self.run.modes.speculate
                    || self.index.targets.get(gate) == self.index.targets.get(eval)
            }
            _ => false,
        }
    }

    /// Graph lights treat an external ERROR as held too, without treating cycle peers
    /// or unrelated sibling Evals as gates.
    pub fn held_for_run(&self, eval: &EvalId) -> bool {
        self.held.get(eval).copied().unwrap_or(false)
    }

    /// The graph's Blocked readiness downstream: an effective RED or blocked eval.
    fn blocks(&self, artifact: &ArtifactName) -> bool {
        self.evals(artifact).iter().any(|eval| {
            matches!(self.effective(eval), EvalStatus::Red | EvalStatus::Blocked)
                || (self.run.modes.speculate && self.effective(eval) == EvalStatus::Error)
        })
    }

    /// Done evals whose own gates are unmet: the Artifacts holding them back.
    fn held(&self, artifact: &ArtifactName, blocked: bool) -> Vec<crate::types::ArtifactName> {
        let mut x: Vec<crate::types::ArtifactName> = Vec::new();
        for &eval in self.evals(artifact) {
            let wanted = if blocked {
                EvalStatus::Blocked
            } else {
                EvalStatus::Wait
            };
            if matches!(self.classifications[eval], EvalView::Done(_))
                && self.effective(eval) == wanted
            {
                let mut unmet = self.unmet_artifacts(eval);
                self.rank_artifacts(&mut unmet);
                for id in unmet {
                    if (!blocked || self.gate_blocks(eval, &id)) && !x.contains(&id) {
                        x.push(id);
                    }
                }
            }
            // A provisional result waits for the sign-offs it relies on.
            if !blocked && self.effective(eval) == EvalStatus::Provisional {
                for id in self.pending(eval) {
                    if !x.contains(&id) {
                        x.push(id);
                    }
                }
            }
        }
        x
    }

    /// The Artifacts this Artifact's evals wait for, as one X list.
    pub fn waits_of(&self, artifact: &ArtifactName) -> Vec<crate::types::ArtifactName> {
        if let Some(x) = self.waits.borrow().get(artifact) {
            return x.clone();
        }
        let mut x = self.held(artifact, false);
        for view in self
            .evals(artifact)
            .iter()
            .map(|eval| &self.classifications[eval])
        {
            if let EvalView::WaitingOn(waits) | EvalView::NotRun(NotRun::Dependency(waits)) = view {
                for id in &waits.artifacts {
                    if !x.contains(id) {
                        x.push(id.clone());
                    }
                }
            }
        }
        self.rank_artifacts(&mut x);
        if let Some(id) = self.key(artifact) {
            self.waits.borrow_mut().insert(id, x.clone());
        }
        x
    }

    /// The Artifacts this Artifact's blocked evals are blocked by.
    pub fn blockers_of(&self, artifact: &ArtifactName) -> Vec<crate::types::ArtifactName> {
        let mut x = self.held(artifact, true);
        for view in self.evals(artifact).iter().map(|eval| self.view(eval)) {
            if let EvalView::BlockedBy(blockers) = view {
                for id in blockers {
                    if !x.contains(&id) {
                        x.push(id);
                    }
                }
            }
        }
        x
    }

    /// When every X is itself waiting, exactly one level of cause: what the first X waits for.
    fn root(
        &self,
        x: &[crate::types::ArtifactName],
    ) -> Option<(crate::types::ArtifactName, crate::types::ArtifactName)> {
        if x.iter()
            .any(|id| !matches!(self.completion(id), Completion::Waiting { blocked: false }))
        {
            return None;
        }
        let via = x.first()?.clone();
        let cause = self.waits_of(&via).into_iter().next()?;
        Some((via, cause))
    }

    /// Every dependency Artifact of the eval, unmet ones first in X order.
    pub fn upstream_states(&self, eval: &EvalId) -> Vec<Upstream> {
        let mut upstream: Vec<_> = self
            .upstream(eval)
            .iter()
            .map(|artifact| Upstream {
                artifact: (*artifact).clone(),
                completion: self.completion(artifact),
            })
            .collect();
        upstream.sort_by_key(|upstream| {
            (
                upstream.completion.rank(),
                self.position(&upstream.artifact),
            )
        });
        upstream
    }
}
