//! Typed desktop adapter for the shared definitions commands.
use crate::browse::BranchKey;
use crate::{App, Failure};
use artifactize_core::surface;
pub(crate) use surface::definitions::*;
/// Answer from the declarations the graph already read, not from a second workspace read.
#[tauri::command]
#[specta::specta]
pub fn definition(
    app: tauri::State<'_, App>,
    branch: BranchKey,
    artifact: String,
) -> Result<DefinitionNode, Failure> {
    surface::definitions::definition(&app.surface, branch, artifact)
}

/// The code that binds `artifact` in `branch`'s worktree now.
#[tauri::command]
#[specta::specta]
pub async fn definition_source(
    app: tauri::State<'_, App>,
    branch: BranchKey,
    artifact: String,
) -> Result<DefinitionSource, Failure> {
    surface::definitions::definition_source(&app.surface, branch, artifact).await
}
