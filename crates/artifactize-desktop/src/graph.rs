//! Typed desktop adapter for the shared graph commands.
use crate::ids::ShapeKey;
use crate::{App, Failure};
use artifactize_core::surface;
pub(crate) use surface::graph::*;
pub mod current;
pub mod find;

/// The graph of `source`: the shown Run's, from the shown snapshot, only its lights while it
/// keeps the shape `known` the caller holds; or a branch's Current as its last scan found it.
#[tauri::command]
#[specta::specta]
pub async fn graph(
    app: tauri::State<'_, App>,
    source: Source,
    known: Option<ShapeKey>,
) -> Result<Graph, Failure> {
    surface::graph::graph(&app.surface, source, known).await
}

/// The Artifact `node` of `source` between its neighbours: the Artifacts its evals use,
/// itself, then those whose evals use it, with the edges between it and them.
#[tauri::command]
#[specta::specta]
pub async fn neighbours(
    app: tauri::State<'_, App>,
    source: Source,
    node: crate::ids::NodeKey,
) -> Result<Neighbours, Failure> {
    surface::graph::neighbours(&app.surface, source, node).await
}
