//! The folders a client opened as projects: Chat lists them, with their checkouts' branches,
//! before any session works in them. Only the folder is kept; what it holds is read when listed.
use super::{Error, Receipts};
use crate::{broker, platform};
use std::path::PathBuf;

impl Receipts {
    /// Keep `workspace` as a project; opening it again makes it the newest.
    pub(crate) async fn open_project(&self, workspace: PathBuf) -> Result<(), String> {
        let key = platform::path_text(&workspace);
        let opened = broker::now().to_string();
        self.call(move |db| {
            db.execute(
                "INSERT INTO chat_projects(workspace, opened_at) VALUES(?1, ?2)
                 ON CONFLICT(workspace) DO UPDATE SET opened_at=excluded.opened_at",
                [key, opened],
            )?;
            Ok::<_, Error>(())
        })
        .await
    }

    /// The opened projects, newest first. A folder whose saved text no longer reads as a path
    /// is left out.
    pub(crate) async fn projects(&self) -> Result<Vec<PathBuf>, String> {
        self.call(|db| {
            let mut rows = db.prepare(
                "SELECT workspace FROM chat_projects ORDER BY opened_at DESC, workspace",
            )?;
            let texts = rows
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok::<_, Error>(
                texts
                    .iter()
                    .filter_map(|text| platform::files::path_from_text(text).ok())
                    .collect(),
            )
        })
        .await
    }
}
