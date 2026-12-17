//! Typed desktop adapter for the shared detail commands.
use crate::graph::Source;
use crate::ids::NodeKey;
use crate::{App, Failure};
use artifactize_core::surface;
pub(crate) use surface::detail::*;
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
    surface::detail::detail(&app.surface, source, node).await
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
    surface::detail::detail_row(&app.surface, source, node).await
}
