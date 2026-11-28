//! Workspace-scoped tools injected into direct provider turns.
use crate::{platform, repository::Identity};
use artifactize_chat_client::platform::{Owner, STATE_MARKER};
use artifactize_foundation::platform::{files::EntryName, private::open_workspace_file};
use rig_core::completion::ToolDefinition;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

/// Binding read, edit, and tool-output size keeps tool replay bounded.
const FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_FILES: usize = 4096;
/// A search match includes only enough context to identify the matching line.
const MATCH_CHARS: usize = 512;

pub(crate) struct Tools<'a> {
    root: &'a Path,
    owner: &'a Owner,
    checkout: Option<&'a Identity>,
}

impl<'a> Tools<'a> {
    pub(crate) fn new(root: &'a Path, owner: &'a Owner) -> Self {
        Self {
            root,
            owner,
            checkout: None,
        }
    }
    pub(crate) fn guard_checkout(mut self, identity: Option<&'a Identity>) -> Self {
        self.checkout = identity;
        self
    }
    pub(crate) fn list(&self) -> Vec<ToolDefinition> {
        let definition = |name: &str, description: &str, fields: Value, required: &[&str]| {
            ToolDefinition {
                name: name.into(),
                description: description.into(),
                parameters: json!({"type":"object", "properties":fields, "required":required, "additionalProperties":false}),
            }
        };
        vec![
            definition(
                "read",
                "Read a UTF-8 file. Optional lines are one-based and inclusive.",
                json!({"path":{"type":"string"},"start_line":{"type":"integer"},"end_line":{"type":"integer"}}),
                &["path"],
            ),
            definition(
                "list",
                "List entries in a workspace directory.",
                json!({"path":{"type":"string"}}),
                &[],
            ),
            definition(
                "glob",
                "Find workspace file paths matching a glob pattern.",
                json!({"path":{"type":"string"},"pattern":{"type":"string"}}),
                &["pattern"],
            ),
            definition(
                "grep",
                "Find a literal string in workspace files.",
                json!({"path":{"type":"string"},"pattern":{"type":"string"}}),
                &["pattern"],
            ),
            definition(
                "write",
                "Write UTF-8 text to a workspace file. Parent must exist.",
                json!({"path":{"type":"string"},"text":{"type":"string"}}),
                &["path", "text"],
            ),
            definition(
                "edit",
                "Replace exactly one occurrence of old_text in a workspace file.",
                json!({"path":{"type":"string"},"old_text":{"type":"string"},"new_text":{"type":"string"}}),
                &["path", "old_text", "new_text"],
            ),
        ]
    }
    pub(crate) async fn call(
        &self,
        name: &str,
        arguments: Value,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        let root = self.root.to_owned();
        let expected = self.checkout.cloned();
        let name = name.to_owned();
        let cancel = cancel.clone();
        let owner = self.owner.clone();
        crate::task::blocking(move || {
            // Stop/timeout can drop the awaiting future but cannot join an in-progress
            // filesystem operation. The closure keeps the lease until it has finished.
            if cancel.is_cancelled() {
                return Err("Workspace tool stopped.".into());
            }
            crate::workspace::check_state(owner.state(), &root)?;
            super::verify_checkout(&root, expected.as_ref())?;
            file_tool(&root, &name, arguments)
        })
        .await?
    }
}

fn text_error(error: impl std::fmt::Display) -> String {
    error.to_string()
}
fn parse<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(text_error)
}
fn target(root: &Path, text: &str) -> Result<PathBuf, String> {
    let relative = platform::files::path_from_text(text).map_err(text_error)?;
    if !relative.components().all(|component| {
        matches!(
            component,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        )
    }) {
        return Err(
            "Tool path must be relative to the workspace without parent components.".into(),
        );
    }
    let path = crate::workspace::canonical_target(&root.join(relative)).map_err(text_error)?;
    if !platform::is_within(&path, root) {
        return Err("Tool path leaves the workspace.".into());
    }
    Ok(path)
}

#[derive(Deserialize)]
struct ReadFile {
    path: String,
    start_line: Option<usize>,
    end_line: Option<usize>,
}
#[derive(Deserialize)]
struct WriteFile {
    path: String,
    text: String,
}
#[derive(Deserialize)]
struct Edit {
    path: String,
    old_text: String,
    new_text: String,
}
#[derive(Deserialize)]
struct Find {
    #[serde(default)]
    path: String,
    pattern: String,
}
#[derive(Deserialize)]
struct List {
    #[serde(default)]
    path: String,
}
fn read(root: &Path, path: &Path) -> Result<String, String> {
    let parent = workspace_parent(root, path)?;
    let name = path
        .file_name()
        .and_then(EntryName::new)
        .ok_or("Expected a workspace file.")?;
    let file = platform::files::open_entry(&parent, &name).map_err(text_error)?;
    if !file.metadata().map_err(text_error)?.is_file() {
        return Err("Expected a workspace file.".into());
    }
    let mut text = String::new();
    file.take(FILE_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(text_error)?;
    if text.len() as u64 > FILE_BYTES {
        return Err("File exceeds the workspace tool limit.".into());
    }
    Ok(text)
}
fn check_directory(directory: &File) -> Result<(), String> {
    match platform::entry_kind(directory, OsStr::new(STATE_MARKER)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err("Workspace tools cannot enter a private Chat state directory.".into()),
        Err(error) => Err(text_error(error)),
    }
}

fn workspace_directory(root: &Path, directory: &Path) -> Result<File, String> {
    let relative = directory
        .strip_prefix(root)
        .map_err(|_| "Tool path leaves the workspace.")?;
    let mut opened = platform::open_directory(root).map_err(text_error)?;
    check_directory(&opened)?;
    for component in relative.components() {
        let entry = EntryName::new(component.as_os_str())
            .ok_or("Invalid workspace directory component.")?;
        opened = platform::files::open_entry(&opened, &entry).map_err(text_error)?;
        if !opened.metadata().map_err(text_error)?.is_dir() {
            return Err("Expected a workspace directory.".into());
        }
        check_directory(&opened)?;
    }
    Ok(opened)
}

fn workspace_parent(root: &Path, path: &Path) -> Result<File, String> {
    workspace_directory(root, path.parent().ok_or("File has no parent directory.")?)
}

fn write(root: &Path, path: &Path, text: &str) -> Result<String, String> {
    if text.len() as u64 > FILE_BYTES {
        return Err("File exceeds the workspace tool limit.".into());
    }
    let parent = workspace_parent(root, path)?;
    let name = path.file_name().ok_or("Expected a workspace file.")?;
    let mut file = open_workspace_file(&parent, name).map_err(text_error)?;
    file.set_len(0)
        .and_then(|()| file.write_all(text.as_bytes()))
        .map_err(text_error)?;
    Ok(format!("Wrote {}.", platform::path_text(path)))
}
fn file_tool(root: &Path, name: &str, arguments: Value) -> Result<String, String> {
    crate::workspace::outside_stores(root)?;
    match name {
        "read" => {
            let ReadFile {
                path,
                start_line,
                end_line,
            } = parse(arguments)?;
            let path = target(root, &path)?;
            let text = read(root, &path)?;
            let first = start_line.unwrap_or(1).max(1) - 1;
            let rest = end_line.unwrap_or(usize::MAX).saturating_sub(first);
            Ok(text
                .lines()
                .skip(first)
                .take(rest)
                .collect::<Vec<_>>()
                .join("\n"))
        }
        "write" => {
            let WriteFile { path, text } = parse(arguments)?;
            write(root, &target(root, &path)?, &text)
        }
        "edit" => {
            let Edit {
                path,
                old_text,
                new_text,
            } = parse(arguments)?;
            let path = target(root, &path)?;
            let mut text = read(root, &path)?;
            if old_text.is_empty() {
                return Err("old_text must not be empty.".into());
            }
            let mut matches = text.match_indices(&old_text);
            let Some((start, _)) = matches.next() else {
                return Err("old_text was not found.".into());
            };
            if matches.next().is_some() {
                return Err("old_text must occur exactly once.".into());
            }
            text.replace_range(start..start + old_text.len(), &new_text);
            write(root, &path, &text)
        }
        "list" => {
            let List { path } = parse(arguments)?;
            let path = target(root, &path)?;
            let directory = workspace_directory(root, &path)?;
            let mut names = platform::read_dir(&directory)
                .map_err(text_error)?
                .take(MAX_FILES)
                .map(|entry| entry.map(|entry| platform::path_text(Path::new(&entry.file_name()))))
                .collect::<Result<Vec<_>, _>>()
                .map_err(text_error)?;
            names.sort();
            Ok(names.join("\n"))
        }
        "glob" | "grep" => {
            let Find { path, pattern } = parse(arguments)?;
            let path = target(root, &path)?;
            let glob = (name == "glob")
                .then(|| globset::Glob::new(&pattern).map(|glob| glob.compile_matcher()))
                .transpose()
                .map_err(text_error)?;
            let mut pending = vec![path];
            let mut visited = 0;
            let mut found = Vec::new();
            while let Some(path) = pending.pop() {
                visited += 1;
                if visited > MAX_FILES || found.len() >= MAX_FILES {
                    break;
                }
                if let Ok(directory) = workspace_directory(root, &path) {
                    if let Ok(entries) = platform::read_dir(&directory) {
                        pending.extend(
                            entries
                                .filter_map(Result::ok)
                                .filter(|entry| entry.file_name() != ".git")
                                .take(MAX_FILES)
                                .map(|entry| path.join(entry.file_name())),
                        );
                    }
                } else if let Ok(rel) = path.strip_prefix(root) {
                    if let Some(glob) = &glob {
                        if glob.is_match(rel) {
                            found.push(platform::path_text(rel));
                        }
                    } else if let Ok(text) = read(root, &path) {
                        found.extend(
                            text.lines()
                                .enumerate()
                                .filter(|(_, line)| line.contains(&pattern))
                                .take(MAX_FILES)
                                .map(|(index, line)| {
                                    format!(
                                        "{}:{}:{}",
                                        platform::path_text(rel),
                                        index + 1,
                                        line.chars().take(MATCH_CHARS).collect::<String>()
                                    )
                                }),
                        );
                    }
                }
            }
            found.sort();
            Ok(found.join("\n"))
        }
        _ => Err(format!("Unknown workspace tool {name}.")),
    }
}

#[cfg(test)]
mod tests;
