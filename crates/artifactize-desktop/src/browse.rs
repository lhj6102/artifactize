//! Typed desktop adapter for the shared browse commands.
use crate::{App, Failure};
use artifactize_core::surface;
use serde::Serialize;
use specta::Type;
pub(crate) use surface::browse::*;
#[derive(Debug, Clone, Serialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RunOrigin {
    Cli,
    Mcp,
    /// A Chat session whose conversation refers to the Run, found through Chat.
    Chat {
        session_id: crate::ids::SessionKey,
        title: String,
    },
    Unknown,
}

impl From<&artifactize_core::runs::Origin> for RunOrigin {
    fn from(origin: &artifactize_core::runs::Origin) -> Self {
        use artifactize_core::runs::Origin;
        match origin {
            Origin::Cli => Self::Cli,
            Origin::Mcp => Self::Mcp,
            Origin::Unknown => Self::Unknown,
        }
    }
}

/// Navigate, read the state and return what to show.
#[tauri::command]
#[specta::specta]
pub async fn browse(
    app: tauri::State<'_, App>,
    navigate: Navigate,
) -> Result<BrowseView<RunOrigin>, Failure> {
    let mut view: BrowseView<RunOrigin> = surface::browse::browse(&app.surface, navigate).await?;
    if let ShownRun::Read(run) = &mut view.run
        && !matches!(run.origin, Some(RunOrigin::Cli))
    {
        let id = run.id.clone().into_inner();
        if let Some(origin) = app.chat.run_origin(&id).await {
            run.origin = Some(origin);
        }
    }
    Ok(view)
}

/// Redraw ages and running times from the shown snapshot, without reading the state.
#[tauri::command]
#[specta::specta]
pub fn redraw(app: tauri::State<'_, App>) -> BrowseView<RunOrigin> {
    let mut view: BrowseView<RunOrigin> = surface::browse::redraw(&app.surface);
    if let ShownRun::Read(run) = &mut view.run
        && let Some(origin) = app.chat.known_origin(&run.id.clone().into_inner())
    {
        run.origin = Some(origin);
    }
    view
}

/// Completion candidates for the pane search's last term.
#[tauri::command]
#[specta::specta]
pub fn pane_complete(app: tauri::State<'_, App>, query: String) -> Completion {
    surface::browse::pane_complete(&app.surface, query)
}
