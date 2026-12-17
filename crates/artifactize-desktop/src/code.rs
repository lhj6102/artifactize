//! Typed desktop adapter for the shared code commands.
use crate::ids::RunKey;
use crate::{App, Failure};
use artifactize_core::surface;
pub(crate) use surface::code::*;

/// The shown Run's code, lit by the shown snapshot.
#[tauri::command]
#[specta::specta]
pub async fn run_code(app: tauri::State<'_, App>, run: RunKey) -> Result<RunCode, Failure> {
    surface::code::run_code(&app.surface, run).await
}
