//! A request opened by ID that is not a waiting Human review: its read-only Detail in its Run,
//! as a Run's Detail shows it.
use crate::{
    App, Failure,
    detail::{self, DetailView},
};
use artifactize_core::inspect;
use time::OffsetDateTime;

/// The read-only Detail of request `id` in its Run.
#[tauri::command]
#[specta::specta]
pub async fn request_detail(
    app: tauri::State<'_, App>,
    id: crate::ids::RequestKey,
) -> Result<DetailView, Failure> {
    let context = inspect::request_context(&app.launch.state, &id.into_inner())
        .await
        .map_err(Failure::Read)?;
    Ok(detail::view(
        &app.launch.state,
        &context.run,
        &context.requests,
        &context.target.node,
        OffsetDateTime::now_utc(),
    ))
}
