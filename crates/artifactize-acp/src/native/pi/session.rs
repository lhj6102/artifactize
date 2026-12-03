//! Pi session discovery and selectable native model/reasoning settings.

use std::{
    fs::File,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::platform;

use super::{
    Result,
    rpc::{Command, Rpc},
};

pub(super) const MODEL: &str = "model";
pub(super) const THINKING: &str = "thought_level";

/// Only the first transcript record is needed for a lookup; a broken file must not drive reads.
const MAX_HEADER: u64 = 64 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct State {
    pub session_id: String,
    pub session_file: Option<String>,
    model: Option<Model>,
    thinking_level: String,
}

#[derive(Deserialize)]
pub(super) struct Model {
    pub provider: String,
    pub id: String,
    name: Option<String>,
}

impl Model {
    fn value(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }

    fn display(&self) -> String {
        format!(
            "{}/{}",
            self.provider,
            self.name.as_deref().unwrap_or(&self.id)
        )
    }
}

#[derive(Deserialize)]
struct Models {
    models: Vec<Model>,
}

#[derive(Deserialize)]
struct Levels {
    levels: Vec<String>,
}

pub(super) struct Settings {
    models: Vec<Model>,
    model: String,
    levels: Vec<String>,
    level: String,
}

impl Settings {
    pub async fn read<W: AsyncWrite + Unpin, R: AsyncRead + Unpin>(
        rpc: &mut Rpc<W, R>,
        state: State,
    ) -> Result<Self> {
        let Models { models } = rpc.request(Command::GetAvailableModels, json!({})).await?;
        let models: Vec<_> = models
            .into_iter()
            .filter(|model| !model.provider.is_empty() && !model.id.is_empty())
            .collect();
        if models.is_empty() {
            return Err("Pi authentication required: no models are available. Sign in with /login in Pi or configure a model in Pi, then try again.".into());
        }
        let model = state
            .model
            .as_ref()
            .map(Model::value)
            .filter(|value| models.iter().any(|model| model.value() == *value))
            .ok_or_else(|| {
                "Pi has no active available model. Select a model in Pi, then try again.".to_owned()
            })?;
        let Levels { levels } = rpc
            .request(Command::GetAvailableThinkingLevels, json!({}))
            .await?;
        if !levels.contains(&state.thinking_level) {
            return Err(
                "Pi reported a reasoning level that its current model does not offer.".into(),
            );
        }
        Ok(Self {
            models,
            model,
            levels,
            level: state.thinking_level,
        })
    }

    pub fn as_config(&self) -> Vec<Value> {
        let models: Vec<_> = self
            .models
            .iter()
            .map(|model| json!({"value":model.value(), "name":model.display()}))
            .collect();
        let levels: Vec<_> = self
            .levels
            .iter()
            .map(|level| json!({"value":level, "name":format!("Thinking: {level}")}))
            .collect();
        vec![
            json!({"type":"select", "id":MODEL, "category":"model", "name":"Model", "description":"Select the model for this session", "currentValue":self.model, "options":models}),
            json!({"type":"select", "id":THINKING, "category":"thought_level", "name":"Thinking", "description":"Set the reasoning effort for this session", "currentValue":self.level, "options":levels}),
        ]
    }

    pub fn model(&self, requested: &str) -> Option<&Model> {
        self.models
            .iter()
            .find(|model| model.value() == requested)
            .or_else(|| {
                let mut same_name = self.models.iter().filter(|model| model.id == requested);
                let first = same_name.next()?;
                same_name.next().is_none().then_some(first)
            })
    }

    pub fn supports_level(&self, level: &str) -> bool {
        self.levels.iter().any(|candidate| candidate == level)
    }
}

#[derive(Deserialize)]
struct Header {
    #[serde(rename = "type")]
    kind: String,
    id: String,
    #[serde(deserialize_with = "platform::path_serde::deserialize_external")]
    cwd: PathBuf,
}

pub(super) fn find_session(current_file: &str, id: &str, cwd: &Path) -> Result<PathBuf> {
    let session_file =
        platform::external_path(current_file).map_err(|_| "Invalid Pi session path.")?;
    let dir = session_file
        .parent()
        .filter(|path| path.is_absolute())
        .ok_or("Invalid Pi session directory.")?;
    let directory =
        platform::open_directory(dir).map_err(|_| "Cannot open the Pi session directory.")?;
    let files =
        platform::read_dir(&directory).map_err(|_| "Cannot list the Pi session directory.")?;
    let workspace =
        platform::open_verified_worktree(cwd).map_err(|_| "Cannot open the Pi workspace.")?;
    // Pi's default files are named <timestamp>_<session-id>.jsonl. An exact UUID suffix avoids
    // opening unrelated transcripts. The header is authoritative for both the ID and the cwd.
    let suffix = format!("_{id}.jsonl");
    files
        .filter_map(std::result::Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.ends_with(&suffix))
        })
        .find_map(|entry| {
            let name = entry.file_name();
            let component = platform::files::EntryName::new(&name)?;
            let file = platform::files::open_entry(&directory, &component).ok()?;
            let header = header(file)?;
            (header.kind == "session"
                && header.id == id
                && header.cwd.is_absolute()
                && platform::same_directory(&workspace, &header.cwd).unwrap_or(false))
            .then(|| dir.join(name))
        })
        .ok_or_else(|| "Pi session is not available in this workspace.".into())
}

fn header(file: File) -> Option<Header> {
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut reader = BufReader::new(file).take(MAX_HEADER);
    let mut line = Vec::new();
    reader.read_until(b'\n', &mut line).ok()?;
    line.ends_with(b"\n")
        .then(|| serde_json::from_slice(&line).ok())
        .flatten()
}
