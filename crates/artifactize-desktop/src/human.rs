//! Typed desktop adapter for the shared human commands.
use crate::ids::JobId;
use crate::ids::RequestKey;
use crate::{App, Caller, Failure};
use artifactize_core::surface;
pub(crate) use surface::human::*;
pub mod draft;
pub mod search;

/// Open request `id` in the shared Human Detail. `reload: false` redraws the last read view
/// (its waiting time) without reading the state.
#[tauri::command]
#[specta::specta]
pub async fn human_open(
    app: tauri::State<'_, App>,
    id: RequestKey,
    reload: bool,
) -> Result<HumanView, Failure> {
    surface::human::human_open(&app.surface, id, reload).await
}

/// Claim request `id` for this reviewer; nothing else claims. A claim of this window is offered
/// for release on quit, whichever screen took it.
#[tauri::command]
#[specta::specta]
pub async fn human_claim(
    app: tauri::State<'_, App>,
    caller: Caller,
    id: RequestKey,
    job: JobId,
) -> Result<Acted, Failure> {
    surface::human::human_claim(&app.surface, caller.0, id, job).await
}

/// Run tool `tool` of request `id`; job number `job` cancels it. The run needs this
/// reviewer's claim on a request that still waits and unchanged declarations. What it prints
/// arrives as [`log::HumanToolLog`] events while it runs; a launch tool answers at once and its
/// program's output keeps arriving until it exits.
#[tauri::command]
#[specta::specta]
pub async fn human_run(
    app: tauri::State<'_, App>,
    caller: Caller,
    id: RequestKey,
    tool: String,
    job: JobId,
) -> Result<Notice, Failure> {
    surface::human::human_run(&app.surface, caller.0, id, tool, job).await
}

/// Cancel running job `job`: a tool, or a submission's fingerprint recheck.
#[tauri::command]
#[specta::specta]
pub fn human_cancel(app: tauri::State<'_, App>, caller: Caller, job: JobId) {
    surface::human::human_cancel(&app.surface, caller.0, job)
}

/// Submit `verdict` with `issues` for request `id` and publish it like `request submit`: GREEN
/// with none, RED with at least one, or it fails as `invalid` and the request keeps waiting.
#[tauri::command]
#[specta::specta]
pub async fn human_submit(
    app: tauri::State<'_, App>,
    caller: Caller,
    id: RequestKey,
    verdict: Verdict,
    issues: Vec<String>,
    job: JobId,
) -> Result<Submitted, Failure> {
    surface::human::human_submit(&app.surface, caller.0, id, verdict, issues, job).await
}

/// Release this reviewer's claims on `ids` without a verdict.
#[tauri::command]
#[specta::specta]
pub async fn human_release(
    app: tauri::State<'_, App>,
    caller: Caller,
    ids: Vec<RequestKey>,
    job: JobId,
) -> Result<Acted, Failure> {
    surface::human::human_release(&app.surface, caller.0, ids, job).await
}

/// Claims this window took and has neither submitted nor released, for the quit prompt.
#[tauri::command]
#[specta::specta]
pub async fn human_taken(app: tauri::State<'_, App>) -> Result<Vec<RequestKey>, Failure> {
    surface::human::human_taken(&app.surface).await
}

/// Release and quit only releases claims this app took and still owns.
#[tauri::command]
#[specta::specta]
pub async fn human_release_taken(
    app: tauri::State<'_, App>,
    caller: Caller,
    ids: Vec<RequestKey>,
    job: JobId,
) -> Result<Acted, Failure> {
    surface::human::human_release_taken(&app.surface, caller.0, ids, job).await
}
