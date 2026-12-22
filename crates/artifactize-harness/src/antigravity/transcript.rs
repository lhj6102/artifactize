//! The transcript of a review's conversation. `agy conversations clean` deletes the
//! conversation but leaves this directory of plain text, with all that was read and found.

use std::path::{Path, PathBuf};

use artifactize_foundation::platform::{
    files::{EntryName, open_directory, open_entry},
    private::remove_tree,
};

use super::wire::ConversationId;
use crate::platform::{self, Environment};

/// Where the CLI keeps the transcripts, below the home directory.
const DIRECTORIES: [&str; 3] = [".gemini", "antigravity-cli", "brain"];

/// Remove the directory named by `id` and nothing else. Anything unexpected on the way to it,
/// a link included, leaves everything as it is. The review's result does not depend on it.
pub async fn remove(environment: &Environment, id: &ConversationId) {
    let Some(home) = platform::home(environment) else {
        return;
    };
    let Some(id) = id.uuid().map(str::to_owned) else {
        return;
    };
    // Windows retries for a while when a closing process still holds a file.
    let _ = tokio::task::spawn_blocking(move || {
        find(&home, &id).is_some_and(|transcript| remove_tree(&transcript).is_ok())
    })
    .await;
}

/// The transcript's directory, when it and every directory on the way are no links.
fn find(home: &Path, id: &str) -> Option<PathBuf> {
    let mut path = home.to_owned();
    let mut directory = open_directory(home).ok()?;
    for name in DIRECTORIES.into_iter().chain([id]) {
        path.push(name);
        directory = open_entry(&directory, &EntryName::new(name.as_ref())?).ok()?;
        if !directory.metadata().ok()?.is_dir() {
            return None;
        }
    }
    Some(path)
}
