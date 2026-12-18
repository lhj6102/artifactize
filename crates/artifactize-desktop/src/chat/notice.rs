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
        // The E2E test build writes each notification to the file the suite names instead:
        // every system shows them its own way and none lets a test read one back.
        #[cfg(feature = "e2e")]
        if let Some(path) = artifactize_core::platform::environment::var("ARTIFACTIZE_E2E_NOTICES")
        {
            let path = std::path::PathBuf::from(path);
            let _ = self
                .0
                .set(Arc::new(move |title, body| record(&path, title, body)));
            return;
        }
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

/// Append one notification to the E2E suite's file, a JSON object per line.
#[cfg(feature = "e2e")]
fn record(path: &std::path::Path, title: &str, body: &str) -> Result<(), String> {
    use std::io::Write as _;
    let line = serde_json::json!({ "title": title, "body": body });
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| writeln!(file, "{line}"))
        .map_err(|error| error.to_string())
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
