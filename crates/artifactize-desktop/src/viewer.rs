//! Typed desktop adapter for the shared viewer commands.
use crate::ids::RequestKey;
use crate::{App, Caller, Failure};
use artifactize_core::surface;
pub(crate) use surface::viewer::*;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opening_a_different_target_creates_a_window_instead_of_reusing_the_old_one() {
        use tauri::Manager;

        let mock = tauri::test::mock_app();
        let profile = tempfile::tempdir().unwrap();
        let app = App::new(crate::Launch {
            mode: crate::Mode::Monitor,
            state: profile.path().join("verify"),
            repo: None,
            reviewer: "alice".parse().unwrap(),
            request: None,
            chat_state: None,
        });
        let first = app.viewers.remember_for_test(
            "/work/one".into(),
            serde_json::from_str(r#""checkout""#).unwrap(),
            "files".into(),
        );
        let same = app.viewers.remember_for_test(
            "/work/one".into(),
            serde_json::from_str(r#""checkout""#).unwrap(),
            "files".into(),
        );
        let new = app.viewers.remember_for_test(
            "/work/one".into(),
            serde_json::from_str(r#""alternate""#).unwrap(),
            "files".into(),
        );
        for session in [first, same, new] {
            crate::windows::viewer(
                mock.handle(),
                &app,
                session,
                "Checkout".into(),
                &tokio_util::sync::CancellationToken::new(),
            )
            .unwrap();
        }
        assert!(
            mock.get_webview_window(&format!("viewer-{first}"))
                .is_some()
        );
        assert!(mock.get_webview_window(&format!("viewer-{same}")).is_none());
        assert!(mock.get_webview_window(&format!("viewer-{new}")).is_some());
        for window in mock.webview_windows().into_values() {
            window.destroy().unwrap();
        }
    }
}

#[tauri::command]
#[specta::specta]
pub async fn viewer_context(
    app: tauri::State<'_, App>,
    caller: Caller,
    session: u32,
) -> Result<ViewerContext, Failure> {
    surface::viewer::viewer_context(&app.surface, caller.0, session).await
}

#[tauri::command]
#[specta::specta]
pub fn viewer_entry(
    app: tauri::State<'_, App>,
    caller: Caller,
    session: u32,
) -> Result<ViewerEntry, Failure> {
    surface::viewer::viewer_entry(&app.surface, caller.0, session)
}

#[tauri::command]
#[specta::specta]
pub async fn viewer_files(
    app: tauri::State<'_, App>,
    caller: Caller,
    session: u32,
    path: String,
) -> Result<Vec<ViewerFile>, Failure> {
    surface::viewer::viewer_files(&app.surface, caller.0, session, path).await
}

#[tauri::command]
#[specta::specta]
pub async fn viewer_read_text(
    app: tauri::State<'_, App>,
    caller: Caller,
    session: u32,
    path: String,
) -> Result<String, Failure> {
    surface::viewer::viewer_read_text(&app.surface, caller.0, session, path).await
}

/// The library's declaration-only Viewer graph, in the typed IPC view.
#[tauri::command]
#[specta::specta]
pub async fn viewer_declarations(
    app: tauri::State<'_, App>,
    caller: Caller,
    session: u32,
) -> Result<DeclaredGraph, Failure> {
    surface::viewer::viewer_declarations(&app.surface, caller.0, session).await
}

#[tauri::command]
#[specta::specta]
pub fn viewer_close(
    app: tauri::State<'_, App>,
    caller: Caller,
    session: u32,
) -> Result<(), Failure> {
    surface::viewer::viewer_close(&app.surface, caller.0, session)
}

/// Append to the review that was active when Point began, never to its replacement.
#[tauri::command]
#[specta::specta]
pub async fn viewer_point(
    app: tauri::State<'_, App>,
    caller: Caller,
    session: u32,
    review: RequestKey,
    text: String,
) -> Result<(), Failure> {
    surface::viewer::viewer_point(&app.surface, caller.0, session, review, text).await
}

#[tauri::command]
#[specta::specta]
pub async fn active_review_set(
    app: tauri::State<'_, App>,
    request: Option<RequestKey>,
) -> Result<(), Failure> {
    surface::viewer::active_review_set(&app.surface, request).await
}
