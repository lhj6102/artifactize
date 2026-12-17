//! Typed desktop adapter for the shared graph find commands.
use crate::{App, Failure};
use crate::{browse::BranchKey, graph::Source};
use artifactize_core::surface;
pub(crate) use surface::graph::find::*;
/// The Artifacts and evals of `source` whose names contain `text`: the shown Run's, or the
/// branch's Current as its last scan found it.
#[tauri::command]
#[specta::specta]
pub async fn find(
    app: tauri::State<'_, App>,
    source: Source,
    text: String,
) -> Result<Finding, Failure> {
    surface::graph::find::find(&app.surface, source, text).await
}

/// The starred Artifacts of `branch`'s project that `source` has, in the graph's order.
#[tauri::command]
#[specta::specta]
pub async fn favorites(
    app: tauri::State<'_, App>,
    source: Source,
    branch: BranchKey,
) -> Result<Finding, Failure> {
    surface::graph::find::favorites(&app.surface, source, branch).await
}

/// The starred Artifacts of `branch`'s project, by name.
#[tauri::command]
#[specta::specta]
pub async fn starred_artifacts(
    app: tauri::State<'_, App>,
    branch: BranchKey,
) -> Result<Vec<String>, Failure> {
    surface::graph::find::starred_artifacts(&app.surface, branch).await
}

/// Star the Artifact `artifact` for every branch of `branch`'s project, or take its star away;
/// answers the project's starred Artifacts as kept.
#[tauri::command]
#[specta::specta]
pub async fn star_artifact(
    app: tauri::State<'_, App>,
    branch: BranchKey,
    artifact: String,
    on: bool,
) -> Result<Vec<String>, Failure> {
    surface::graph::find::star_artifact(&app.surface, branch, artifact, on).await
}
