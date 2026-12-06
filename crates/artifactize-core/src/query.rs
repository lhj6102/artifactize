//! Read-only state queries and result projections.

mod summary;
pub mod usage;
pub use summary::{
    Kinds, RunOutput, Source, SourceKind, profile_name, request_output, request_summary, reused,
    run_output, run_summary, source,
};

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use serde::Serialize;

use crate::{
    config::{Artifact, Eval, RepoConfig},
    graph::Graph,
    project::selection::Selection,
    scope::Relation,
};

/// The format version of the printed graph: the shape of its Artifacts, evals, relations
/// and components. It changes when a field is removed or changes meaning, so that scripts
/// reading the output can refuse a shape they do not know.
const GRAPH_FORMAT_VERSION: u32 = 3;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphView<'a> {
    pub version: u32,
    #[serde(serialize_with = "crate::platform::path_serde::serialize")]
    pub repo_path: &'a Path,
    pub selection: &'a Selection,
    pub artifacts: BTreeMap<&'a crate::config::ArtifactName, &'a Artifact>,
    pub evals: Vec<&'a Eval>,
    pub relations: Vec<GraphRelation<'a>>,
    pub components: Vec<GraphComponent<'a>>,
    /// The environment variables the project's profiles read, each with its value (`null`
    /// while unset); a Run's saved graph records the branch every Agent eval ran with.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub environment: BTreeMap<&'a str, Option<&'a str>>,
}

#[derive(Debug, Serialize)]
pub struct GraphRelation<'a> {
    #[serde(flatten)]
    pub relation: &'a Relation,
    pub cyclic: bool,
}

#[derive(Debug, Serialize)]
pub struct GraphComponent<'a> {
    pub id: crate::graph::ComponentId,
    pub artifacts: Vec<&'a crate::config::ArtifactName>,
    pub dependencies: Vec<crate::graph::ComponentId>,
    pub gates: Vec<&'a crate::config::EvalId>,
    pub cyclic: bool,
}

/// Full static definitions, restricted to the selected dependency closure.
pub fn graph<'a>(
    config: &'a RepoConfig,
    selection: &'a Selection,
) -> Result<GraphView<'a>, String> {
    let graph = Graph::new(config).map_err(|error| error.to_string())?;
    let selected = selection.resolve(config)?;
    let required = graph
        .dependency_closure(&selected.roots)
        .map_err(|error| error.to_string())?;
    Ok(scoped_graph(config, selection, &graph, required))
}

pub(crate) fn scoped_graph<'a>(
    config: &'a RepoConfig,
    selection: &'a Selection,
    graph: &Graph<'a>,
    required: impl IntoIterator<Item = &'a crate::config::ArtifactName>,
) -> GraphView<'a> {
    let artifacts: BTreeMap<_, _> = required
        .into_iter()
        .map(|id| (id, &config.artifacts[id]))
        .collect();
    let evals = config
        .evals
        .iter()
        .filter(|eval| artifacts.contains_key(&eval.target))
        .collect();
    let relations: Vec<_> = config
        .relations
        .iter()
        .filter(|relation| {
            artifacts.contains_key(&relation.source) && artifacts.contains_key(&relation.target)
        })
        .map(|relation| GraphRelation {
            relation,
            cyclic: graph.artifacts()[relation.source.as_str()].component
                == graph.artifacts()[relation.target.as_str()].component,
        })
        .collect();
    let cyclic: BTreeSet<_> = relations
        .iter()
        .filter(|edge| edge.cyclic)
        .map(|edge| graph.artifacts()[&edge.relation.source].component)
        .collect();
    let components = graph
        .components()
        .iter()
        .enumerate()
        .filter(|(_, component)| artifacts.contains_key(component.artifacts[0]))
        .map(|(id, component)| GraphComponent {
            id: crate::graph::ComponentId::from_position(id),
            artifacts: component.artifacts.clone(),
            dependencies: component.dependencies.clone(),
            gates: component.gates.clone(),
            cyclic: component.artifacts.len() > 1
                || cyclic.contains(&crate::graph::ComponentId::from_position(id)),
        })
        .collect();
    GraphView {
        version: GRAPH_FORMAT_VERSION,
        repo_path: &config.root,
        selection,
        artifacts,
        evals,
        relations,
        components,
        environment: config
            .program
            .iter()
            .flat_map(|program| &program.environment)
            .map(|(name, value)| (name.as_str(), value.as_deref()))
            .collect(),
    }
}

/// Conservative change impact: consumers of the selected roots, including cycle peers.
/// This is structural reachability, not a prediction that every eval's reuse key changed.
pub fn impact(config: &RepoConfig, selection: &Selection) -> Result<Selection, String> {
    let resolved = selection.resolve(config)?;
    let mut affected: std::collections::BTreeSet<_> = resolved.roots.into_iter().cloned().collect();
    loop {
        let consumers: Vec<_> = config
            .relations
            .iter()
            .filter(|edge| affected.contains(&edge.source))
            .map(|edge| edge.target.clone())
            .collect();
        let before = affected.len();
        affected.extend(consumers);
        if affected.len() == before {
            break;
        }
    }
    Ok(Selection::Artifacts {
        artifact_ids: affected.into_iter().collect(),
    })
}
