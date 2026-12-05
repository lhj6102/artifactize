//! OS notifications (J-SET-NOTIFY). Each system shows them its own way; Tauri's notification
//! plugin is the one layer that knows how (P-ONE-LAYER), and this is the app's only way to it.
//! The window decides when one is shown: its setting is on and it is not in front.
use crate::{App, Failure};
use std::sync::{Arc, OnceLock};
use tauri_plugin_notification::NotificationExt;

type Show = Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync>;

/// The way to the system's notifications, once the app's window is set up.
#[derive(Default)]
pub(crate) struct Notices(OnceLock<Show>);

impl Notices {
    pub(crate) fn attach<R: tauri::Runtime>(&self, handle: tauri::AppHandle<R>) {
        let _ = self.0.set(Arc::new(move |title, body| {
            handle
                .notification()
                .builder()
                .title(title)
                .body(body)
                .show()
                .map_err(|error| error.to_string())
        }));
    }
}

/// Show one notification: `title` says what happened, `body` where.
#[tauri::command]
#[specta::specta]
pub fn notify(app: tauri::State<'_, App>, title: String, body: String) -> Result<(), Failure> {
    let show = app
        .notices
        .0
        .get()
        .ok_or_else(|| Failure::Action("Notifications are not set up yet.".into()))?;
    show(&title, &body).map_err(Failure::Action)
}
