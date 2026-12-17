//! Typed desktop adapter for the shared tools commands.
use crate::ids::JobId;
use crate::{App, Caller, Failure};
use crate::{
    browse::BranchKey,
    human::{Notice, ToolView},
};
use artifactize_core::surface;
/// The Human tools Artifact `artifact` declares in `branch`'s worktree as it is now, with
/// what running each does.
#[tauri::command]
#[specta::specta]
pub async fn artifact_tools(
    app: tauri::State<'_, App>,
    branch: BranchKey,
    artifact: String,
) -> Result<Vec<ToolView>, Failure> {
    surface::tools::artifact_tools(&app.surface, branch, artifact).await
}

/// Run tool `tool` of Artifact `artifact` at once in `branch`'s worktree; job number `job`
/// cancels it. What it prints arrives as [`crate::human::log::HumanToolLog`] events keyed by
/// the Artifact; a launch tool answers at once and its program's output keeps arriving until
/// it exits.
#[tauri::command]
#[specta::specta]
pub async fn artifact_tool_run(
    app: tauri::State<'_, App>,
    caller: Caller,
    branch: BranchKey,
    artifact: String,
    tool: String,
    job: JobId,
) -> Result<Notice, Failure> {
    surface::tools::artifact_tool_run(&app.surface, caller.0, branch, artifact, tool, job).await
}
