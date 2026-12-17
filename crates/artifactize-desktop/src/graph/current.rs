//! Typed desktop adapter for the shared graph current commands.
use crate::browse::BranchKey;
use crate::{App, Failure};
use artifactize_core::surface;
pub(crate) use surface::graph::current::*;
/// Open the graph without asking for any status.
#[tauri::command]
#[specta::specta]
pub async fn current_open(
    app: tauri::State<'_, App>,
    branch: BranchKey,
    refresh: bool,
) -> Result<CurrentView, Failure> {
    surface::graph::current::current_open(&app.surface, branch, refresh).await
}

/// Request status for the chosen Artifact or, with no selection, the workspace.
#[tauri::command]
#[specta::specta]
pub async fn current_scan(
    app: tauri::State<'_, App>,
    branch: BranchKey,
    node: Option<crate::ids::NodeKey>,
) -> Result<CurrentView, Failure> {
    surface::graph::current::current_scan(&app.surface, branch, node).await
}

#[tauri::command]
#[specta::specta]
pub fn current_cancel(app: tauri::State<'_, App>, branch: BranchKey) {
    surface::graph::current::current_cancel(&app.surface, branch)
}

/// Stop and release the graph no window is showing.
#[tauri::command]
#[specta::specta]
pub fn current_close(app: tauri::State<'_, App>, branch: BranchKey) {
    surface::graph::current::current_close(&app.surface, branch)
}

/// Relight only the requests a finished Run recorded, without reading or hashing the worktree.
#[tauri::command]
#[specta::specta]
pub async fn current_run(
    app: tauri::State<'_, App>,
    branch: BranchKey,
    run: crate::ids::RunKey,
) -> Result<CurrentView, Failure> {
    surface::graph::current::current_run(&app.surface, branch, run).await
}

/// The newest step of `branch`'s Current, without scanning.
#[tauri::command]
#[specta::specta]
pub async fn current_view(
    app: tauri::State<'_, App>,
    branch: BranchKey,
) -> Result<CurrentView, Failure> {
    surface::graph::current::current_view(&app.surface, branch).await
}
