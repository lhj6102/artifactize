pub mod current;
pub mod find;

// A graph of Artifacts for the Main area: the shown Run's, lit by the library's
// [`monitor::graph`] over the shown tree, or a branch's Current, lit by what verify would do.
use crate::monitor;
use crate::surface::{App, Failure, browse::BranchKey, ids::ShapeKey};
use serde::{Deserialize, Serialize};
use specta::Type;

/// What a graph or Detail shows: a saved Run, or a branch's worktree as it is now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Source {
    Run { run: crate::surface::ids::RunKey },
    Current { branch: BranchKey },
}

/// How a node or edge is lit; each source's library type determines precedence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Light {
    /// An eval's verdict is RED.
    Red,
    /// An eval failed operationally: ERROR.
    Error,
    /// Running, or waiting for its Human.
    Active,
    /// Cannot proceed: an upstream Artifact is RED, ERROR or itself blocked.
    Blocked,
    /// Runnable but still waiting: queued, or for upstream Artifacts not done yet.
    Waiting,
    /// Every eval is GREEN.
    Green,
    /// On a Current: at least one eval would run.
    Run,
    /// On a Current: every eval's result would be reused.
    Reused,
    /// On a Current: what would happen is still being checked.
    Checking,
    Unchecked,
}

/// The lights in the order an Artifact takes them from its evals, the first first: on a Run's
/// graph by the library's verdict precedence, on a Current by its plan precedence. A view that
/// draws several edges as one lights it with the first of theirs.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Precedence {
    pub run: Vec<Light>,
    pub current: Vec<Light>,
}

/// Every light of each graph in the library's precedence order.
pub fn precedence() -> Precedence {
    use monitor::{Light as Verdict, live::Plan};
    let mut run = [
        Verdict::Green,
        Verdict::Waiting,
        Verdict::Blocked,
        Verdict::Active,
        Verdict::Error,
        Verdict::Red,
    ];
    run.sort();
    let mut current = [
        Plan::Reuse,
        Plan::Wait,
        Plan::Blocked,
        Plan::Check,
        Plan::Unchecked,
        Plan::Run,
    ];
    current.sort();
    Precedence {
        run: run.into_iter().map(Light::from).collect(),
        current: current.into_iter().map(Light::from).collect(),
    }
}

impl From<monitor::Light> for Light {
    fn from(light: monitor::Light) -> Self {
        match light {
            monitor::Light::Red => Self::Red,
            monitor::Light::Error => Self::Error,
            monitor::Light::Active => Self::Active,
            monitor::Light::Blocked => Self::Blocked,
            monitor::Light::Waiting => Self::Waiting,
            monitor::Light::Green => Self::Green,
        }
    }
}

impl From<monitor::live::Plan> for Light {
    fn from(plan: monitor::live::Plan) -> Self {
        use monitor::live::Plan;
        match plan {
            Plan::Run => Self::Run,
            Plan::Blocked => Self::Blocked,
            Plan::Wait => Self::Waiting,
            Plan::Reuse => Self::Reused,
            Plan::Check => Self::Checking,
            Plan::Unchecked => Self::Unchecked,
        }
    }
}

/// How many of an Artifact's evals are GREEN of how many it has, on a Current how many would
/// be reused: the library's [`monitor::Tally`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Tally {
    pub passed: u32,
    pub of: u32,
}

impl From<monitor::Tally> for Tally {
    fn from(tally: monitor::Tally) -> Self {
        let count = |value: usize| u32::try_from(value).unwrap_or(u32::MAX);
        Self {
            passed: count(tally.passed),
            of: count(tally.of),
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GraphNode {
    /// The Artifact row's tree id, `a:<artifact>`.
    pub id: crate::surface::ids::NodeKey,
    pub name: String,
    pub light: Light,
    /// Its evals' count; `None` without evals of its own, or on a Current while it is checked.
    pub tally: Option<Tally>,
    /// Under the name: on a Current what verify would do, `would run (2 evals)`.
    pub note: Option<String>,
    /// The Artifacts of the graph it is made of directly, by tree id: drawn inside it.
    pub parts: Vec<crate::surface::ids::NodeKey>,
    /// Those of `parts` that a graph's call hides, neither its inputs nor its outputs: drawn
    /// once the call is expanded.
    pub hidden: Vec<crate::surface::ids::NodeKey>,
}

/// `target`'s evals depend on `source`, or it takes its content from it; both are tree ids.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GraphEdge {
    pub source: crate::surface::ids::NodeKey,
    pub target: crate::surface::ids::NodeKey,
    pub light: Light,
}

/// The Artifacts, each with its parts, and the edges between them, each with its light.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Shape {
    /// Upstream first, in the tree's order.
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

/// What changed in a graph since the shape the caller holds.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Update {
    /// A shape the caller does not hold, all lit.
    Shape(Shape),
    /// The caller's shape, relit: one light and one tally per node and one light per edge,
    /// in its order.
    Lights {
        nodes: Vec<Light>,
        tallies: Vec<Option<Tally>>,
        notes: Option<Vec<String>>,
        edges: Vec<Light>,
    },
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Graph {
    pub source: Source,
    /// Names the graph's Artifacts and edges, whatever their lights.
    pub shape: ShapeKey,
    pub update: Update,
}

pub(crate) fn node_id(name: &crate::types::ArtifactName) -> crate::surface::ids::NodeKey {
    monitor::NodeId::artifact(name.clone()).into()
}

/// The shown Run's graph with the API's ids and lights.
fn shape(graph: &monitor::Graph) -> Shape {
    Shape {
        nodes: graph
            .nodes
            .iter()
            .map(|node| GraphNode {
                id: node.id.clone().into(),
                name: node.name.to_string(),
                light: node.light.into(),
                tally: node.tally.map(Tally::from),
                note: None,
                parts: node.parts.iter().map(node_id).collect(),
                hidden: node.hidden.iter().map(node_id).collect(),
            })
            .collect(),
        edges: graph
            .edges
            .iter()
            .map(|edge| GraphEdge {
                source: node_id(&edge.from),
                target: node_id(&edge.to),
                light: edge.light.into(),
            })
            .collect(),
    }
}

/// The graph of `source`: the shown Run's, from the shown snapshot, only its lights while it
/// keeps the shape `known` the caller holds; or a branch's Current as its last scan found it.
pub async fn graph(app: &App, source: Source, known: Option<ShapeKey>) -> Result<Graph, Failure> {
    match &source {
        Source::Run { run } => {
            let selected = app.browse.selected(&run.clone().into_inner())?;
            let graph = &selected.graph;
            let update = if known == Some(selected.shape) {
                Update::Lights {
                    nodes: graph.nodes.iter().map(|node| node.light.into()).collect(),
                    tallies: graph
                        .nodes
                        .iter()
                        .map(|node| node.tally.map(Tally::from))
                        .collect(),
                    notes: None,
                    edges: graph.edges.iter().map(|edge| edge.light.into()).collect(),
                }
            } else {
                Update::Shape(shape(graph))
            };
            Ok(Graph {
                source,
                shape: selected.shape,
                update,
            })
        }
        Source::Current { branch } => {
            let shown = app.currents.shown(&branch.to_place())?;
            let current = &shown.current;
            let update = if known == Some(shown.shape) {
                Update::Lights {
                    nodes: current
                        .artifacts
                        .iter()
                        .map(|node| node.plan.into())
                        .collect(),
                    tallies: current
                        .artifacts
                        .iter()
                        .map(|node| node.tally().map(Tally::from))
                        .collect(),
                    notes: Some(current.artifacts.iter().map(|node| node.text()).collect()),
                    edges: current.edges.iter().map(|edge| edge.plan.into()).collect(),
                }
            } else {
                Update::Shape(current::shape(current))
            };
            Ok(Graph {
                source,
                shape: shown.shape,
                update,
            })
        }
    }
}

/// An Artifact between its neighbours, at most [`NEAR`] on each side: those shown first are the
/// ones lit first in the library's Run or Current precedence, then in the tree's order.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Neighbours {
    /// The Artifact, the neighbours shown, and the edges between it and them.
    pub shape: Shape,
    /// Artifacts its evals use beyond those shown.
    pub more_uses: u32,
    /// Artifacts whose evals use it beyond those shown.
    pub more_used_by: u32,
    /// The Artifacts it is a part of directly, by name in the graph's order.
    pub wholes: Vec<String>,
    /// How many times the graph draws it: once inside each drawing of each of its wholes.
    pub copies: u32,
}

/// Neighbours shown on each side: a shared input that thousands of Artifacts use would
/// otherwise draw thousands of rows in the Detail, too small to read.
pub const NEAR: usize = 16;

/// The Artifact `node` of `source` between its neighbours: the Artifacts its evals use,
/// itself, then those whose evals use it, with the edges between it and them.
pub async fn neighbours(
    app: &App,
    source: Source,
    node: crate::surface::ids::NodeKey,
) -> Result<Neighbours, Failure> {
    let node = node.into_inner();
    Ok(match source {
        Source::Run { run } => {
            run_neighbours(&app.browse.selected(&run.into_inner())?.graph, &node)
        }
        Source::Current { branch } => {
            current_neighbours(&app.currents.shown(&branch.to_place())?.current, &node)
        }
    })
}

fn run_neighbours(graph: &monitor::Graph, node: &monitor::NodeId) -> Neighbours {
    let priorities = graph
        .nodes
        .iter()
        .map(|item| (item.id.clone(), item.light))
        .collect();
    neighbours_in(&shape(graph), node, &priorities)
}

fn current_neighbours(current: &monitor::live::Current, node: &monitor::NodeId) -> Neighbours {
    use crate::config::ArtifactName;
    let monitor::Target::Artifact(name) = monitor::Target::from(node) else {
        return no_neighbours();
    };
    let Some(own) = current.artifact(&name) else {
        return no_neighbours();
    };
    let near = |edges: &mut Vec<&monitor::live::CurrentEdge>,
                priority: fn(&monitor::live::CurrentEdge) -> &ArtifactName| {
        edges.sort_by_key(|edge| current.artifact(priority(edge)).map(|node| node.plan));
        let more = u32::try_from(edges.len().saturating_sub(NEAR)).unwrap_or(u32::MAX);
        edges.truncate(NEAR);
        more
    };
    let (mut uses, mut used_by) = current.adjacent(&name);
    let more_uses = near(&mut uses, |edge| &edge.from);
    let more_used_by = near(&mut used_by, |edge| &edge.to);
    let edges: Vec<_> = uses.into_iter().chain(used_by).collect();
    let names = std::iter::once(&own.name)
        .chain(edges.iter().flat_map(|edge| [&edge.from, &edge.to]))
        .collect::<std::collections::BTreeSet<_>>();
    Neighbours {
        shape: Shape {
            nodes: names
                .into_iter()
                .filter_map(|name| current.artifact(name))
                .map(current::node)
                .collect(),
            edges: edges.into_iter().map(current::edge).collect(),
        },
        more_uses,
        more_used_by,
        wholes: current
            .parents
            .get(&name)
            .into_iter()
            .flatten()
            .map(ToString::to_string)
            .collect(),
        copies: current.copies(&name),
    }
}

fn no_neighbours() -> Neighbours {
    Neighbours {
        shape: Shape {
            nodes: Vec::new(),
            edges: Vec::new(),
        },
        more_uses: 0,
        more_used_by: 0,
        wholes: Vec::new(),
        copies: 0,
    }
}

fn neighbours_in<P: Ord>(
    graph: &Shape,
    node: &monitor::NodeId,
    priorities: &std::collections::BTreeMap<monitor::NodeId, P>,
) -> Neighbours {
    let Some(own) = graph.nodes.iter().find(|item| item.id.inner() == node) else {
        return Neighbours {
            shape: Shape {
                nodes: Vec::new(),
                edges: Vec::new(),
            },
            more_uses: 0,
            more_used_by: 0,
            wholes: Vec::new(),
            copies: 0,
        };
    };
    // One side's edges, those shown first, cut to `NEAR`; and how many were cut.
    let side = |far: fn(&GraphEdge) -> &crate::surface::ids::NodeKey,
                near: fn(&GraphEdge) -> &crate::surface::ids::NodeKey| {
        let mut edges: Vec<_> = graph
            .edges
            .iter()
            .filter(|edge| near(edge) == &own.id)
            .collect();
        edges.sort_by_key(|edge| priorities.get(far(edge).inner()));
        let more = edges.len().saturating_sub(NEAR);
        edges.truncate(NEAR);
        (edges, u32::try_from(more).unwrap_or(u32::MAX))
    };
    let (uses, more_uses) = side(|edge| &edge.source, |edge| &edge.target);
    let (used_by, more_used_by) = side(|edge| &edge.target, |edge| &edge.source);
    let edges: Vec<_> = uses.into_iter().chain(used_by).collect();
    let near: std::collections::BTreeSet<_> = edges
        .iter()
        .flat_map(|edge| [edge.source.inner(), edge.target.inner()])
        .collect();
    Neighbours {
        shape: Shape {
            nodes: graph
                .nodes
                .iter()
                .filter(|item| near.contains(item.id.inner()) || item.id == own.id)
                .cloned()
                .collect(),
            edges: edges.into_iter().cloned().collect(),
        },
        more_uses,
        more_used_by,
        wholes: graph
            .nodes
            .iter()
            .filter(|item| item.parts.contains(&own.id))
            .map(|item| item.name.clone())
            .collect(),
        copies: copies(graph, &own.id),
    }
}

/// How many times `graph` draws `node`: once at the top, unless it is a part, else once inside
/// each drawing of each Artifact it is a part of.
fn copies(graph: &Shape, node: &crate::surface::ids::NodeKey) -> u32 {
    type Wholes<'a> = std::collections::BTreeMap<&'a monitor::NodeId, Vec<&'a monitor::NodeId>>;
    let mut wholes: Wholes<'_> = Default::default();
    for item in &graph.nodes {
        for part in &item.parts {
            wholes
                .entry(part.inner())
                .or_default()
                .push(item.id.inner());
        }
    }
    // Parts close no cycle; one in a saved Run would count its way round once.
    fn count<'a>(
        wholes: &Wholes<'a>,
        node: &'a monitor::NodeId,
        path: &mut Vec<&'a monitor::NodeId>,
    ) -> u32 {
        let above = wholes.get(node).map_or(&[][..], Vec::as_slice);
        if above.is_empty() || path.contains(&node) {
            return 1;
        }
        path.push(node);
        let sum = above.iter().fold(0u32, |sum, whole| {
            sum.saturating_add(count(wholes, whole, path))
        });
        path.pop();
        sum
    }
    count(&wholes, node.inner(), &mut Vec::new())
}

#[cfg(test)]
mod tests;
