//! Typed desktop adapter for the shared human draft commands.
use crate::ids::RequestKey;
use crate::{App, Caller, Failure};
use artifactize_core::surface;
pub(crate) use surface::human::draft::*;

/// Read the saved draft. A released review retains its draft.
#[tauri::command]
#[specta::specta]
pub async fn human_draft(
    app: tauri::State<'_, App>,
    id: RequestKey,
) -> Result<ReviewDraft, Failure> {
    surface::human::draft::human_draft(&app.surface, id).await
}

/// Change an issue or the verdict of the current reviewer's saved draft. Empty issue text is
/// `invalid`; an issue another surface changed first is refused.
#[tauri::command]
#[specta::specta]
pub async fn human_draft_edit(
    app: tauri::State<'_, App>,
    id: RequestKey,
    change: DraftChange,
) -> Result<ReviewDraft, Failure> {
    surface::human::draft::human_draft_edit(&app.surface, id, change).await
}

/// Remove a Point from the current reviewer's draft without submitting it.
#[tauri::command]
#[specta::specta]
pub async fn human_draft_remove_point(
    app: tauri::State<'_, App>,
    id: RequestKey,
    point: ReviewPoint,
) -> Result<ReviewDraft, Failure> {
    surface::human::draft::human_draft_remove_point(&app.surface, id, point).await
}

/// Submit the current reviewer's saved verdict and issues.
#[tauri::command]
#[specta::specta]
pub async fn human_draft_submit(
    app: tauri::State<'_, App>,
    caller: Caller,
    id: RequestKey,
    job: crate::ids::JobId,
) -> Result<surface::human::Submitted, Failure> {
    surface::human::draft::human_draft_submit(&app.surface, caller.0, id, job).await
}
