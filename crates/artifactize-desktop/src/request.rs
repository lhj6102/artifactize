//! Typed desktop adapter for the shared request commands.
use crate::detail::DetailView;
use crate::{App, Failure};
use artifactize_core::surface;
/// The read-only Detail of request `id` in its Run.
#[tauri::command]
#[specta::specta]
pub async fn request_detail(
    app: tauri::State<'_, App>,
    id: crate::ids::RequestKey,
) -> Result<DetailView, Failure> {
    surface::request::request_detail(&app.surface, id).await
}
