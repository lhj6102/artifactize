//! `@` mentions in the composer (J-CHAT-MENTION): the files and folders of a session's checkout,
//! the Artifacts of its Current and its recent Runs, found as a person types; and what a chosen
//! one becomes in the message. A mention goes as standard ACP prompt content only
//! (ACP-PROMPT-CONTENT): a file or folder as a `resource_link` to its file URI, an Artifact or a
//! Run as an embedded text `resource` saying where it is defined, its verdict and the evals that
//! fail or wait for a person, with the `artifactize:run/<id>` link the Artifactize MCP server
//! reads. Declarations, status and Runs are read through the Verify library (DS-VERIFY-BY-LIBRARY).
use artifactize_chat_client::{self as client, Reply, Request, SessionId};
use artifactize_core::{
    monitor::live::{self, Current, CurrentArtifact},
    platform,
    project::{EvalCondition, selection::Selection},
    runs,
    types::{ArtifactName, RunId},
    workspace::canonical_target,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

use super::{ChatRunState, run_link};
use crate::{
    App, Failure,
    browse::PathKey,
    ids::{ArtifactKey, EpochMillis, RunKey},
};

/// The most files and folders one checkout's index holds: enough for a large repository, while
/// the walk and every match over it stay well inside the list's 100 ms.
const MAX_ENTRIES: usize = 50_000;
/// How old an index may be before the next look at it reads the checkout again, in the
/// background: files and declarations change while a person works, but not at every key.
const REFRESH: Duration = Duration::from_secs(10);
/// The newest Runs of the checkout the list matches against.
const RECENT_RUNS: u32 = 20;
/// How many of each group the list shows: a short list above the composer, as `/` commands are.
const SHOWN_FILES: usize = 8;
const SHOWN_ARTIFACTS: usize = 5;
const SHOWN_RUNS: usize = 5;
/// The longest a sent Artifact's status check may hold the message; past it the Artifact goes
/// without its status, which the message says.
const STATUS_BOUND: Duration = Duration::from_secs(10);
/// How Artifactize names an Artifact it embeds; nothing reads this link, the text is embedded.
const ARTIFACT_LINK: &str = "artifactize:artifact/";
/// How `artifactize mcp` names a Run in the links it returns and reads.
const RUN_LINK: &str = "artifactize:run/";
/// What an embedded Artifact or Run is: text a person and an agent read as it is.
const MENTION_TYPE: &str = "text/plain";

/// One thing a person named with `@`, as the composer holds it and the conversation shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ChatMention {
    /// A file or folder, by its path from the checkout's root.
    File { path: PathKey, folder: bool },
    /// An Artifact of the checkout's Current.
    Artifact { name: ArtifactKey },
    /// A Run of the checkout.
    Run { id: RunKey },
}

/// What `@` finds for the text after it, in the list's three groups, best first.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatMentions {
    pub files: Vec<ChatMentionFile>,
    pub artifacts: Vec<ChatMentionArtifact>,
    pub runs: Vec<ChatMentionRun>,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatMentionFile {
    /// Its path from the checkout's root, with `/`.
    pub path: PathKey,
    pub folder: bool,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatMentionArtifact {
    pub name: ArtifactKey,
    /// The file that binds it, from the project's root with `/`, and the binding's line.
    pub definition: PathKey,
    pub line: u32,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatMentionRun {
    pub id: RunKey,
    /// Its state as its reference shows it; none when the Run cannot be read.
    pub state: Option<ChatRunState>,
    pub created_at: EpochMillis,
    /// What its requester said it works on.
    pub comment: Option<String>,
}

/// One file or folder of a checkout's index.
#[derive(Debug, Clone)]
struct Entry {
    path: PathBuf,
    /// The path as people read it, with `/`.
    text: String,
    folder: bool,
}

/// What `@` lists of one checkout, read in one go.
struct Index {
    read_at: Instant,
    files: Vec<Entry>,
    /// The Current's Artifacts as declared, without status; `None` when they cannot be read.
    current: Option<Arc<Current>>,
}

#[derive(Default)]
struct Slot {
    index: Option<Arc<Index>>,
    refreshing: bool,
}

/// Each checkout's index, kept between lookups, and the Run states that can no longer change.
#[derive(Default)]
pub struct Mentions {
    slots: Mutex<BTreeMap<PathBuf, Slot>>,
    settled: Mutex<BTreeMap<RunId, ChatRunState>>,
}

/// The most settled Run states kept; a few lists' worth.
const SETTLED_RUNS: usize = 256;

impl Mentions {
    /// The checkout's index: the kept one, read again in the background once it is older than
    /// [`REFRESH`], or read now when there is none yet.
    async fn index(self: &Arc<Self>, worktree: &Path) -> Result<Arc<Index>, Failure> {
        let kept = {
            let mut slots = self.slots.lock().expect("mention index lock");
            let slot = slots.entry(worktree.to_owned()).or_default();
            let kept = slot.index.clone();
            if let Some(index) = &kept
                && index.read_at.elapsed() >= REFRESH
                && !slot.refreshing
            {
                slot.refreshing = true;
                let (mentions, worktree) = (Arc::clone(self), worktree.to_owned());
                tauri::async_runtime::spawn(async move {
                    let read = read_index(worktree.clone()).await;
                    mentions.keep(&worktree, read.ok());
                });
            }
            kept
        };
        if let Some(index) = kept {
            return Ok(index);
        }
        let index = read_index(worktree.to_owned()).await?;
        self.keep(worktree, Some(Arc::clone(&index)));
        Ok(index)
    }

    /// The checkout's Current as the index last read it (J-CHAT-PLAN); `None` when its
    /// declarations cannot be read.
    pub(super) async fn current(
        self: &Arc<Self>,
        worktree: &Path,
    ) -> Result<Option<Arc<Current>>, Failure> {
        Ok(self.index(worktree).await?.current.clone())
    }

    fn keep(&self, worktree: &Path, index: Option<Arc<Index>>) {
        let mut slots = self.slots.lock().expect("mention index lock");
        let slot = slots.entry(worktree.to_owned()).or_default();
        slot.refreshing = false;
        if index.is_some() {
            slot.index = index;
        }
    }

    /// The state a listed Run shows: a settled one as it was read once, any other read now.
    async fn run_state(&self, state: &Path, run: &RunId) -> Option<ChatRunState> {
        if let Some(settled) = self.settled.lock().expect("settled runs lock").get(run) {
            return Some(*settled);
        }
        let reference = runs::reference(state, run).await.ok()?;
        if reference.state.is_terminal() {
            let mut settled = self.settled.lock().expect("settled runs lock");
            if settled.len() >= SETTLED_RUNS {
                settled.clear();
            }
            settled.insert(run.clone(), reference.state.into());
        }
        Some(reference.state.into())
    }
}

/// Read a checkout's files and folders as Git sees them (its `.gitignore` files and the like
/// leave theirs out) and its Current's declarations.
async fn read_index(worktree: PathBuf) -> Result<Arc<Index>, Failure> {
    crate::failure::joined(
        tokio::task::spawn_blocking(move || {
            if !platform::is_directory(&worktree) {
                return Err(Failure::Missing(
                    "This checkout cannot be read now.".to_owned(),
                ));
            }
            let files = walk(&worktree);
            let current = live::outline(&worktree).ok().map(Arc::new);
            Ok(Arc::new(Index {
                read_at: Instant::now(),
                files,
                current,
            }))
        })
        .await,
    )?
}

/// The checkout's files and folders, nearest the root first, within [`MAX_ENTRIES`]. A name
/// that is not Unicode cannot be typed after `@` and is left out.
fn walk(root: &Path) -> Vec<Entry> {
    let mut entries: Vec<Entry> = ignore::WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .build()
        .filter_map(Result::ok)
        .filter(|entry| entry.depth() > 0)
        .filter_map(|entry| {
            let folder = entry.file_type()?.is_dir();
            let path = entry.path().strip_prefix(root).ok()?.to_owned();
            let text = artifactize_tools::files::path_text(&path);
            (path.to_str().is_some()).then_some(Entry { path, text, folder })
        })
        .take(MAX_ENTRIES)
        .collect();
    entries.sort_by(|one, other| {
        (one.path.components().count(), &one.text)
            .cmp(&(other.path.components().count(), &other.text))
    });
    entries
}

/// How well `query` matches `text`, higher is better; `None` unless each character of `query`
/// appears in `text` in order, case ignored. A character at the start of a word, right after the
/// one before it, or in the last path segment counts more, and a shorter text wins a tie.
fn score(query: &str, text: &str) -> Option<i64> {
    let query: Vec<char> = query.chars().map(lower).collect();
    let Some(&first) = query.first() else {
        return Some(0);
    };
    let original: Vec<char> = text.chars().collect();
    let chars: Vec<char> = original.iter().copied().map(lower).collect();
    let trimmed = original.len() - usize::from(original.last() == Some(&'/') && original.len() > 1);
    let last_segment = original[..trimmed]
        .iter()
        .rposition(|&char| char == '/')
        .map_or(0, |slash| slash + 1);
    let boundary = |at: usize| {
        at == 0
            || matches!(original[at - 1], '/' | '-' | '_' | '.' | ' ')
            || (original[at - 1].is_lowercase() && original[at].is_uppercase())
    };
    let best = (0..chars.len())
        .filter(|&start| chars[start] == first)
        .filter_map(|start| {
            let mut total = 0i64;
            let mut previous: Option<usize> = None;
            let mut from = start;
            for &wanted in &query {
                let at = (from..chars.len()).find(|&at| chars[at] == wanted)?;
                total += 1
                    + if boundary(at) { 8 } else { 0 }
                    + if previous.is_some_and(|before| before + 1 == at) {
                        6
                    } else {
                        0
                    }
                    + if at >= last_segment { 3 } else { 0 };
                previous = Some(at);
                from = at + 1;
            }
            Some(total)
        })
        .max()?;
    let length = i64::try_from(chars.len()).unwrap_or(i64::MAX);
    Some(best * 64 - length)
}

fn lower(char: char) -> char {
    char.to_lowercase().next().unwrap_or(char)
}

/// The best `limit` of `items` for `query` by the text `key` gives, best first; with nothing
/// typed, the first `limit` in their own order.
fn best<'a, T>(
    items: impl IntoIterator<Item = &'a T>,
    query: &str,
    limit: usize,
    key: impl Fn(&T) -> String,
) -> Vec<&'a T> {
    if query.is_empty() {
        return items.into_iter().take(limit).collect();
    }
    let mut found: Vec<(i64, &T)> = items
        .into_iter()
        .filter_map(|item| score(query, &key(item)).map(|score| (score, item)))
        .collect();
    found.sort_by(|(one, _), (other, _)| other.cmp(one));
    found
        .into_iter()
        .take(limit)
        .map(|(_, item)| item)
        .collect()
}

fn line(binding: Option<&artifactize_core::config::Binding>) -> u32 {
    u32::try_from(binding.map_or(1, |binding| binding.line)).unwrap_or(u32::MAX)
}

/// List what `@` followed by `query` names in `worktree`: its files and folders, its Current's
/// Artifacts and its recent Runs, best first. Files and Artifacts come from an index read in the
/// background; the Runs are listed now.
#[tauri::command]
#[specta::specta]
pub async fn chat_mentions(
    app: tauri::State<'_, App>,
    worktree: PathKey,
    query: String,
) -> Result<ChatMentions, Failure> {
    let worktree = checkout(&worktree.to_path())?;
    let index = app.mentions.index(&worktree).await?;
    let query = query.trim();
    let files = best(&index.files, query, SHOWN_FILES, |entry| entry.text.clone())
        .into_iter()
        .map(|entry| ChatMentionFile {
            path: PathKey::new(&entry.path),
            folder: entry.folder,
        })
        .collect();
    let artifacts = index.current.as_ref().map_or_else(Vec::new, |current| {
        best(&current.artifacts, query, SHOWN_ARTIFACTS, |artifact| {
            artifact.name.to_string()
        })
        .into_iter()
        .map(|artifact| ChatMentionArtifact {
            name: artifact.name.clone().into(),
            definition: PathKey::new(&artifact.definition),
            line: line(artifact.binding.as_ref()),
        })
        .collect()
    });
    let state = &app.launch.state;
    let listed = runs::list(state, Some(&worktree), RECENT_RUNS, 0)
        .await
        .unwrap_or_default();
    let mut runs = Vec::new();
    for run in best(&listed, query, SHOWN_RUNS, |run| {
        format!(
            "{} {}",
            run.id,
            run.comment.as_ref().map_or("", |comment| comment.as_str())
        )
    }) {
        runs.push(ChatMentionRun {
            id: run.id.clone().into(),
            state: app.mentions.run_state(state, &run.id).await,
            created_at: run.created_at.time().into(),
            comment: run.comment.as_ref().map(ToString::to_string),
        });
    }
    Ok(ChatMentions {
        files,
        artifacts,
        runs,
    })
}

/// A checkout as the platform resolves it, so one folder is one index however it is spelled.
pub(super) fn checkout(worktree: &Path) -> Result<PathBuf, Failure> {
    canonical_target(worktree)
        .map_err(|_| Failure::Missing("This checkout cannot be read now.".to_owned()))
}

/// The checkout session `id` works in now.
async fn worktree(app: &App, id: &SessionId) -> Result<PathBuf, Failure> {
    match app
        .chat
        .call(Request::Read { id: id.clone() })
        .await
        .map_err(Failure::Read)?
    {
        Reply::View(view) => checkout(&view.session.worktree),
        _ => Err(Failure::Action(super::service::unexpected())),
    }
}

/// What `attachments` become in session `id`'s message, in order: a mention is read now in the
/// session's checkout, everything else goes as the composer read it.
pub(super) async fn contents(
    app: &App,
    id: &SessionId,
    attachments: Vec<super::ChatAttachment>,
) -> Result<Vec<client::ContentBlock>, Failure> {
    let mut checkout: Option<PathBuf> = None;
    let mut contents = Vec::with_capacity(attachments.len());
    for attachment in attachments {
        let mention = match client::ContentBlock::try_from(attachment) {
            Ok(content) => {
                contents.push(content);
                continue;
            }
            Err(mention) => mention,
        };
        let worktree = match &checkout {
            Some(worktree) => worktree.clone(),
            None => checkout.insert(worktree(app, id).await?).clone(),
        };
        contents.push(resolve(app, &worktree, mention).await?);
    }
    Ok(contents)
}

/// The ACP content `mention` becomes in `worktree`, or why it cannot go.
async fn resolve(
    app: &App,
    worktree: &Path,
    mention: ChatMention,
) -> Result<client::ContentBlock, Failure> {
    let state = &app.launch.state;
    match mention {
        ChatMention::File { path, folder } => {
            let path = path.to_path();
            let shown = artifactize_tools::files::path_text(&path);
            let gone = || Failure::Missing(format!("@{shown} is no longer in this checkout."));
            let found = inside(worktree, &path).ok_or_else(gone)?;
            // A link in the checkout names what it leads to: only what lies inside goes.
            let target = canonical_target(&found).map_err(|_| gone())?;
            if !platform::is_within(&target, worktree) {
                return Err(Failure::Invalid(format!(
                    "@{shown} leads outside this checkout, so it is not sent."
                )));
            }
            let kind_holds = if folder {
                platform::is_directory(&target)
            } else {
                platform::is_regular_file(&target)
            };
            if !kind_holds {
                return Err(gone());
            }
            file_link(&found, &shown, folder).ok_or_else(gone)
        }
        ChatMention::Artifact { name } => {
            let name = name.into_inner();
            let outline = {
                let worktree = worktree.to_owned();
                crate::failure::joined(
                    tokio::task::spawn_blocking(move || live::outline(&worktree)).await,
                )?
                .map_err(Failure::Read)?
            };
            let artifact = outline.artifact(&name).ok_or_else(|| {
                Failure::Missing(format!(
                    "The Artifact {name} is no longer declared in this checkout."
                ))
            })?;
            let status = artifact_status(worktree, state, &name).await;
            let latest = latest_run(state, worktree).await;
            Ok(embedded(
                format!("{ARTIFACT_LINK}{name}"),
                artifact_text(artifact, status.as_ref(), latest.as_ref()),
            ))
        }
        ChatMention::Run { id } => {
            let id = id.into_inner();
            let evidence = runs::evidence(state, &id)
                .await
                .map_err(|error| Failure::Missing(format!("Run {id} cannot be read: {error}")))?;
            let defined = {
                let worktree = worktree.to_owned();
                crate::failure::joined(
                    tokio::task::spawn_blocking(move || live::outline(&worktree).ok()).await,
                )?
            };
            Ok(embedded(
                format!("{RUN_LINK}{id}"),
                run_text(&evidence, defined.as_ref()),
            ))
        }
    }
}

/// `path` under `root`, when it names something inside it: relative, with no `..`.
fn inside(root: &Path, path: &Path) -> Option<PathBuf> {
    path.components()
        .all(|component| matches!(component, Component::Normal(_)))
        .then(|| root.join(path))
        .filter(|_| path.components().next().is_some())
}

/// A file or folder as an ACP resource link: its file URI, named by its path in the checkout.
fn file_link(path: &Path, shown: &str, folder: bool) -> Option<client::ContentBlock> {
    let uri = if folder {
        url::Url::from_directory_path(path)
    } else {
        url::Url::from_file_path(path)
    }
    .ok()?;
    Some(client::ContentBlock::ResourceLink(client::Link {
        uri: uri.into(),
        label: Some(if folder {
            format!("{shown}/")
        } else {
            shown.to_owned()
        }),
    }))
}

fn embedded(uri: String, text: String) -> client::ContentBlock {
    client::ContentBlock::Resource {
        uri,
        mime_type: Some(MENTION_TYPE.to_owned()),
        text: Some(text),
        blob: None,
        truncated: false,
    }
}

/// The Artifact's status in the checkout now, as `artifactize status` checks it, within
/// [`STATUS_BOUND`]; why not, when the check fails or takes longer.
async fn artifact_status(
    worktree: &Path,
    state: &Path,
    name: &ArtifactName,
) -> Result<CurrentArtifact, String> {
    let selection = Selection::Artifact {
        artifact_id: name.clone(),
    };
    let token = CancellationToken::new();
    let checked = tokio::time::timeout(
        STATUS_BOUND,
        live::scan_scope(worktree, state, &selection, None, token.clone(), |_| {}),
    )
    .await;
    let current = checked.map_err(|_| {
        token.cancel();
        format!(
            "its check took longer than {} seconds",
            STATUS_BOUND.as_secs()
        )
    })??;
    current
        .artifact(name)
        .cloned()
        .ok_or_else(|| "it was not found when checked".to_owned())
}

/// The newest Run of the checkout, as its reference shows it.
async fn latest_run(state: &Path, worktree: &Path) -> Option<runs::Reference> {
    let newest = runs::list(state, Some(worktree), 1, 0).await.ok()?;
    runs::reference(state, &newest.first()?.id).await.ok()
}

/// A Run's state as the library names it: `GREEN`, `WAITING_HUMAN`, ….
pub(super) fn state_word(state: runs::State) -> String {
    serde_json::to_value(state)
        .ok()
        .and_then(|value| value.as_str().map(str::to_uppercase))
        .unwrap_or_default()
}

fn run_line(reference: &runs::Reference) -> String {
    format!(
        "{RUN_LINK}{} ({})",
        reference.run,
        state_word(reference.state)
    )
}

/// Where `artifact` is bound, as `.artifactize/engine.artf:12`.
fn definition(artifact: &CurrentArtifact) -> String {
    format!(
        "{}:{}",
        artifactize_tools::files::path_text(&artifact.definition),
        line(artifact.binding.as_ref())
    )
}

/// What an embedded Artifact says: where it is defined, its status now with the evals that fail
/// or wait for a person, and the checkout's newest Run.
fn artifact_text(
    declared: &CurrentArtifact,
    status: Result<&CurrentArtifact, &String>,
    latest: Option<&runs::Reference>,
) -> String {
    let mut text = format!(
        "Artifactize Artifact {} of this checkout's Current.\nDefined at {}",
        declared.name,
        definition(declared)
    );
    if let Some(called) = declared
        .binding
        .as_ref()
        .and_then(|binding| binding.macro_name.as_deref())
    {
        text.push_str(&format!(", made by {called}"));
    }
    text.push_str(&format!(".\nPath: {}\n", declared.written_path));
    match status {
        Ok(checked) => {
            text.push_str(&format!("Status now: {}\n", checked.state));
            let failing: Vec<_> = checked
                .evals
                .iter()
                .filter(|eval| matches!(eval.state, EvalCondition::Red | EvalCondition::Error))
                .map(|eval| format!("- {} ({}): {}", eval.id, eval.state, eval.title))
                .collect();
            let waiting: Vec<_> = checked
                .evals
                .iter()
                .filter(|eval| {
                    matches!(
                        eval.state,
                        EvalCondition::WaitingHuman | EvalCondition::Deferred
                    )
                })
                .map(|eval| format!("- {}: {}", eval.id, eval.title))
                .collect();
            text.push_str(&listed("Failing evals", &failing));
            text.push_str(&listed("Waiting for a person", &waiting));
        }
        Err(why) => text.push_str(&format!("Status now: not checked, because {why}.\n")),
    }
    match latest {
        Some(reference) => text.push_str(&format!(
            "Newest Run of this checkout: {}; the Artifactize MCP server reads it with resources/read.\n",
            run_line(reference)
        )),
        None => text.push_str("This checkout has no Run yet.\n"),
    }
    text
}

/// What an embedded Run says: its verdict, the evals that failed or wait for a person, each
/// with where its Artifact is defined when this checkout declares it, how many of its results
/// were reused, and the Human sign-offs it holds, by whom (J-CHAT-COMMIT cites the same).
fn run_text(evidence: &runs::Evidence, current: Option<&Current>) -> String {
    let reference = &evidence.reference;
    let named = |eval: &artifactize_core::types::EvalId| {
        let defined = eval
            .as_str()
            .split_once('/')
            .and_then(|(artifact, _)| artifact.parse::<ArtifactName>().ok())
            .and_then(|artifact| current?.artifact(&artifact).map(definition));
        match defined {
            Some(at) => format!("- {eval} (defined at {at})"),
            None => format!("- {eval}"),
        }
    };
    let failing: Vec<_> = reference.failed.iter().map(named).collect();
    let waiting: Vec<_> = reference.waiting.iter().map(named).collect();
    let signed: Vec<_> = evidence
        .signed_off
        .iter()
        .map(|signoff| format!("- {}", super::commit::signed_off_text(signoff)))
        .collect();
    format!(
        "Artifactize Run {}: {}.\nThe Artifactize MCP server reads it with resources/read: {RUN_LINK}{}\n{}{}Reused results: {} of {} evals.\n{}",
        reference.run,
        state_word(reference.state),
        reference.run,
        listed("Failing evals", &failing),
        listed("Waiting for a person", &waiting),
        evidence.reused,
        evidence.evals,
        listed("Signed off by people", &signed),
    )
}

fn listed(heading: &str, lines: &[String]) -> String {
    if lines.is_empty() {
        format!("{heading}: none.\n")
    } else {
        format!("{heading}:\n{}\n", lines.join("\n"))
    }
}

/// The mention a sent attachment was, as the conversation names it again: a file link this app
/// named by its path in the checkout, or an Artifact or a Run it embedded.
pub(super) fn sent(content: &client::ContentBlock) -> Option<ChatMention> {
    match content {
        client::ContentBlock::ResourceLink(client::Link {
            uri,
            label: Some(label),
        }) if uri.starts_with("file:") => {
            let (path, folder) = label
                .strip_suffix('/')
                .map_or((label.as_str(), false), |path| (path, true));
            let path = artifactize_tools::files::path_from_text(path).ok()?;
            Some(ChatMention::File {
                path: PathKey::new(&path),
                folder,
            })
        }
        client::ContentBlock::Resource { uri, .. } => {
            if let Some(run) = run_link::linked(uri) {
                return Some(ChatMention::Run { id: run.into() });
            }
            let name: ArtifactName = uri.strip_prefix(ARTIFACT_LINK)?.parse().ok()?;
            Some(ChatMention::Artifact { name: name.into() })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rank<'a>(query: &str, texts: &[&'a str]) -> Vec<&'a str> {
        best(texts, query, texts.len(), |text| (*text).to_owned())
            .into_iter()
            .copied()
            .collect()
    }

    #[test]
    fn every_typed_character_must_appear_in_order() {
        assert!(score("mrs", "src/main.rs").is_some());
        assert!(score("MAIN", "src/main.rs").is_some());
        assert!(score("srm", "src/main.rs").is_some());
        assert_eq!(score("rsm", "src/main.rs"), None);
        assert_eq!(score("x", "src/main.rs"), None);
        assert_eq!(score("", "anything"), Some(0));
    }

    #[test]
    fn a_name_typed_at_word_starts_ranks_above_scattered_letters() {
        assert_eq!(
            rank("main", &["crates/domain/mod.rs", "src/main.rs"]),
            ["src/main.rs", "crates/domain/mod.rs"]
        );
        assert_eq!(
            rank("chat", &["crates/artifactize-chat/src/lib.rs", "chat.md"]),
            ["chat.md", "crates/artifactize-chat/src/lib.rs"]
        );
        assert_eq!(
            rank("cm", &["crates/xcxm.rs", "ui/src/chat/ChatMode.svelte"]),
            ["ui/src/chat/ChatMode.svelte", "crates/xcxm.rs"]
        );
    }

    #[test]
    fn the_last_segment_and_a_shorter_path_win_ties() {
        assert_eq!(
            rank("notes", &["notes/release/a.md", "release/notes.md"]),
            ["release/notes.md", "notes/release/a.md"]
        );
        assert_eq!(
            rank("ship", &["ship/ship.md", "ship"]),
            ["ship", "ship/ship.md"]
        );
    }

    #[test]
    fn nothing_typed_lists_the_first_in_their_own_order() {
        assert_eq!(
            best(&["b", "a", "c"], "", 2, |text| (*text).to_owned()),
            [&"b", &"a"]
        );
    }

    #[test]
    fn only_a_relative_path_inside_the_checkout_is_resolved() {
        let root = Path::new("checkout");
        assert_eq!(
            inside(root, Path::new("src/main.rs")),
            Some(root.join("src/main.rs"))
        );
        assert_eq!(inside(root, Path::new("../elsewhere")), None);
        assert_eq!(inside(root, Path::new("src/../../elsewhere")), None);
        assert_eq!(inside(root, Path::new("")), None);
        assert_eq!(
            inside(
                root,
                &artifactize_tools::files::current_directory().unwrap()
            ),
            None
        );
    }

    fn run(state: runs::State, failed: &[&str], waiting: &[&str]) -> runs::Evidence {
        runs::Evidence {
            reference: runs::Reference {
                run: "run-7".parse().unwrap(),
                state,
                failed: failed.iter().map(|eval| eval.parse().unwrap()).collect(),
                waiting: waiting.iter().map(|eval| eval.parse().unwrap()).collect(),
            },
            evals: 3,
            reused: 1,
            signed_off: Vec::new(),
        }
    }

    #[test]
    fn a_run_says_its_verdict_its_link_and_what_fails_or_waits() {
        let text = run_text(
            &run(runs::State::Red, &["ship/check"], &["release/signoff"]),
            None,
        );
        assert_eq!(
            text,
            "Artifactize Run run-7: RED.\n\
             The Artifactize MCP server reads it with resources/read: artifactize:run/run-7\n\
             Failing evals:\n- ship/check\n\
             Waiting for a person:\n- release/signoff\n\
             Reused results: 1 of 3 evals.\n\
             Signed off by people: none.\n"
        );
        let mut signed = run(runs::State::WaitingHuman, &[], &[]);
        signed.signed_off.push(runs::SignedOff {
            eval: "release/notes".parse().unwrap(),
            reviewer: Some("bob".parse().unwrap()),
            verdict: runs::SignoffVerdict::Green,
        });
        let waiting = run_text(&signed, None);
        assert!(waiting.starts_with("Artifactize Run run-7: WAITING_HUMAN.\n"));
        assert!(waiting.contains("Failing evals: none.\nWaiting for a person: none.\n"));
        assert!(waiting.ends_with("Signed off by people:\n- release/notes by bob (GREEN)\n"));
    }

    fn file(uri: &str, label: Option<&str>) -> client::ContentBlock {
        client::ContentBlock::ResourceLink(client::Link {
            uri: uri.into(),
            label: label.map(str::to_owned),
        })
    }

    #[test]
    fn the_conversation_names_again_what_was_mentioned_and_nothing_else() {
        let file_uri = url::Url::from_file_path(
            artifactize_tools::files::current_directory()
                .unwrap()
                .join("notes.md"),
        )
        .unwrap()
        .to_string();
        assert_eq!(
            sent(&file(&file_uri, Some("release/notes.md"))),
            Some(ChatMention::File {
                path: PathKey::new(Path::new("release/notes.md")),
                folder: false
            })
        );
        assert_eq!(
            sent(&file(&file_uri, Some("release/"))),
            Some(ChatMention::File {
                path: PathKey::new(Path::new("release")),
                folder: true
            })
        );
        assert_eq!(sent(&file("https://example.test/a", Some("a"))), None);
        assert_eq!(sent(&file(&file_uri, None)), None);
        assert_eq!(
            sent(&embedded("artifactize:run/run-7".into(), String::new())),
            Some(ChatMention::Run {
                id: "run-7".parse::<RunId>().unwrap().into()
            })
        );
        assert_eq!(
            sent(&embedded("artifactize:artifact/ship".into(), String::new())),
            Some(ChatMention::Artifact {
                name: "ship".parse::<ArtifactName>().unwrap().into()
            })
        );
        assert_eq!(sent(&embedded("notes.md".into(), "attached".into())), None);
    }

    #[test]
    fn a_file_or_folder_links_to_its_file_uri_by_its_path() {
        let folder = artifactize_tools::files::current_directory()
            .unwrap()
            .join("release");
        let Some(client::ContentBlock::ResourceLink(link)) = file_link(&folder, "release", true)
        else {
            panic!("a folder is a resource link");
        };
        assert_eq!(link.label.as_deref(), Some("release/"));
        assert_eq!(
            url::Url::parse(&link.uri).unwrap().to_file_path().unwrap(),
            folder
        );
        assert!(link.uri.ends_with('/'));
    }
}
