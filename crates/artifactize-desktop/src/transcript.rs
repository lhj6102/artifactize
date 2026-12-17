//! Typed desktop adapter for the shared transcript commands.
use crate::ids::TranscriptHandle;
use crate::{App, Failure};
use artifactize_core::surface;
pub(crate) use surface::transcript::*;

/// Resolve request `id`'s session and open a reader for it. With the `handle` already open
/// for it, resolve again only when the request's session facts changed, as the terminal
/// monitor does: a queued request gains its session once it runs. An unchanged session keeps
/// its reader and position; another session replaces it.
#[tauri::command]
#[specta::specta]
pub async fn transcript_open(
    app: tauri::State<'_, App>,
    id: crate::ids::RequestKey,
    handle: Option<TranscriptHandle>,
) -> Result<Opened, Failure> {
    surface::transcript::transcript_open(&app.surface, id, handle).await
}

/// The visible rows of transcript `handle` in a `columns` × `rows` pane, after moving and
/// toggling the activity group on `toggle` (a row of the last window). `changed` re-reads
/// the session file after a change hint or probe.
#[tauri::command]
#[specta::specta]
pub async fn transcript_window(
    app: tauri::State<'_, App>,
    handle: TranscriptHandle,
    columns: u32,
    rows: u32,
    movement: Option<Movement>,
    toggle: Option<u32>,
    changed: bool,
) -> Result<TranscriptView, Failure> {
    surface::transcript::transcript_window(
        &app.surface,
        handle,
        columns,
        rows,
        movement,
        toggle,
        changed,
    )
    .await
}

/// Close transcript `handle`; its reader removes its temporary files.
#[tauri::command]
#[specta::specta]
pub fn transcript_close(app: tauri::State<'_, App>, handle: TranscriptHandle) {
    surface::transcript::transcript_close(&app.surface, handle)
}
