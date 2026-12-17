//! Typed desktop adapter for the shared human search commands.
use crate::browse::Completion;
use crate::ids::RequestKey;
use crate::{App, Failure};
use artifactize_core::surface;
pub(crate) use surface::human::search::*;
/// A page of Review results; `start` is the `next` cursor of the previous page of this query.
#[tauri::command]
#[specta::specta]
pub async fn human_search(
    app: tauri::State<'_, App>,
    query: String,
    start: Option<u32>,
) -> Result<ReviewPage, Failure> {
    surface::human::search::human_search(&app.surface, query, start).await
}

/// Number of Human reviews waiting for a person, claimed or not, independent of the Pane
/// filter.
#[tauri::command]
#[specta::specta]
pub async fn human_waiting_count(app: tauri::State<'_, App>) -> Result<u32, Failure> {
    surface::human::search::human_waiting_count(&app.surface).await
}

/// Complete the current Review query term using the library's grammar and suggestions.
#[tauri::command]
#[specta::specta]
pub async fn human_search_complete(
    app: tauri::State<'_, App>,
    query: String,
) -> Result<Completion, Failure> {
    surface::human::search::human_search_complete(&app.surface, query).await
}

/// Open the exact review ID even when the saved filter would not list it.
#[tauri::command]
#[specta::specta]
pub async fn human_open_reference(
    app: tauri::State<'_, App>,
    id: RequestKey,
    query: String,
) -> Result<OpenReview, Failure> {
    surface::human::search::human_open_reference(&app.surface, id, query).await
}
