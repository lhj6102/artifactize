//! Workspace-scoped tools injected into direct provider turns.
use crate::{platform, repository::Identity};
use artifactize_provider::secret::Inventory;
use rig_core::completion::ToolDefinition;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

/// Binding read, edit, and tool-output size keeps tool replay bounded.
const FILE_BYTES: u64 = 4 * 1024 * 1024;
const OUTPUT_BYTES: u64 = 64 * 1024;
const MAX_FILES: usize = 4096;
/// A search match includes only enough context to identify the matching line.
const MATCH_CHARS: usize = 512;
const TOOL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

pub(crate) struct Tools<'a> {
    root: &'a Path,
    state: &'a Path,
    checkout: Option<&'a Identity>,
    inventory: &'a Inventory,
}

impl<'a> Tools<'a> {
    pub(crate) fn new(root: &'a Path, state: &'a Path, inventory: &'a Inventory) -> Self {
        Self {
            root,
            state,
            inventory,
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
            definition(
                "run_command",
                "Run a native executable with literal arguments in the workspace.",
                json!({"program":{"type":"string"},"args":{"type":"array","items":{"type":"string"}},"cwd":{"type":"string"}}),
                &["program"],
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
        crate::task::blocking(move || super::verify_checkout(&root, expected.as_ref())).await??;
        if name == "run_command" {
            return self.command(parse(arguments)?, cancel).await;
        }
        let name = name.to_owned();
        let root = self.root.to_owned();
        crate::task::blocking(move || file_tool(&root, &name, arguments)).await?
    }
    async fn command(
        &self,
        options: Command,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        use artifactize_foundation::platform::executable;
        use tokio::io::{AsyncRead, AsyncReadExt};
        let cwd = target(self.root, &options.cwd)?;
        let directory = executable::open_verified_directory(&cwd).map_err(text_error)?;
        let mut environment = platform::environment::for_command();
        environment.retain(|_, value| {
            !self
                .inventory
                .contains(&artifactize_chat_client::platform::os_text(value))
        });
        platform::environment::strip_relative_path_entries(&mut environment);
        let program = platform::program_path(&options.program).map_err(text_error)?;
        let path = platform::program::resolve_with(&program, &cwd, |name| {
            platform::environment::lookup(&environment, name).map(ToOwned::to_owned)
        })
        .map_err(text_error)?;
        let mut file = executable::open_verified_executable(&path).map_err(text_error)?;
        let sha256 = executable::hash(&mut file).map_err(text_error)?;
        let args: Vec<_> = options.args.iter().map(Into::into).collect();
        let mut child = crate::children::spawn_verified(
            self.state,
            executable::Launch {
                path: &path,
                file,
                sha256: &sha256,
                cwd: &cwd,
                directory,
                environment: &environment,
                args: &args,
            },
        )
        .await
        .map_err(text_error)?;
        let child = &mut child.child;
        child.stdin().take();
        let stdout = child.stdout().take().expect("verified spawn pipes stdout");
        let stderr = child.stderr().take().expect("verified spawn pipes stderr");
        async fn capture(mut stream: impl AsyncRead + Unpin) -> std::io::Result<Vec<u8>> {
            let mut bytes = Vec::new();
            (&mut stream)
                .take(OUTPUT_BYTES + 1)
                .read_to_end(&mut bytes)
                .await?;
            tokio::io::copy(&mut stream, &mut tokio::io::sink()).await?;
            Ok(bytes)
        }
        let output =
            async { tokio::try_join!(child.wait_leader(), capture(stdout), capture(stderr)) };
        let result = tokio::select! {
            _ = cancel.cancelled() => Err("Command stopped.".into()),
            output = tokio::time::timeout(TOOL_TIMEOUT, output) => output.map_err(|_| "Command timed out.".to_owned()).and_then(|output| output.map_err(text_error)),
        };
        child.cleanup().await.map_err(text_error)?;
        let (status, mut stdout, mut stderr) = result?;
        let truncated = stdout.len().max(stderr.len()) > OUTPUT_BYTES as usize;
        stdout.truncate(OUTPUT_BYTES as usize);
        stderr.truncate(OUTPUT_BYTES as usize);
        let output = json!({"exitCode":status.code(), "stdout":platform::clean_program_text(&stdout), "stderr":platform::clean_program_text(&stderr), "truncated":truncated}).to_string();
        if status.success() {
            Ok(output)
        } else {
            Err(output)
        }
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
#[derive(Deserialize)]
struct Command {
    program: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    cwd: String,
}

fn read(path: &Path) -> Result<String, String> {
    let mut text = String::new();
    platform::open_regular(path)
        .map_err(text_error)?
        .take(FILE_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(text_error)?;
    if text.len() as u64 > FILE_BYTES {
        return Err("File exceeds the workspace tool limit.".into());
    }
    Ok(text)
}
fn write(path: &Path, text: &str) -> Result<String, String> {
    if text.len() as u64 > FILE_BYTES {
        return Err("File exceeds the workspace tool limit.".into());
    }
    platform::open_no_follow(
        std::fs::File::options()
            .create(true)
            .write(true)
            .truncate(true),
        path,
    )
    .map_err(text_error)?
    .write_all(text.as_bytes())
    .map_err(text_error)?;
    Ok(format!("Wrote {}.", platform::path_text(path)))
}
fn file_tool(root: &Path, name: &str, arguments: Value) -> Result<String, String> {
    match name {
        "read" => {
            let ReadFile {
                path,
                start_line,
                end_line,
            } = parse(arguments)?;
            let text = read(&target(root, &path)?)?;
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
            write(&target(root, &path)?, &text)
        }
        "edit" => {
            let Edit {
                path,
                old_text,
                new_text,
            } = parse(arguments)?;
            let path = target(root, &path)?;
            let mut text = read(&path)?;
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
            write(&path, &text)
        }
        "list" => {
            let List { path } = parse(arguments)?;
            let path = target(root, &path)?;
            let directory = platform::open_directory(&path).map_err(text_error)?;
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
                if let Ok(directory) = platform::open_directory(&path) {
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
                    } else if let Ok(text) = read(&path) {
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
