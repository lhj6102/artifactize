//! What the agent reported it changed (J-CHAT-CHANGES): the files of the ACP `diff` content its
//! completed tool calls carried, in one turn or in the whole session, each with the lines it
//! added and removed. Only reported edits are here; what a command changed on disk shows in
//! what verify would run (the branch's Current), never as a diff.
use artifactize_chat_client::{self as client, Reply, Request};
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{App, Failure, ids::SessionKey};

/// Kept lines shown around a change, as a unified diff shows them.
const CONTEXT_LINES: usize = 3;
/// The most cells the line comparison of one edit may take; an edit larger than that, after its
/// unchanged first and last lines are set aside, reads as all its old lines removed and all its
/// new lines added. It bounds the work of reading a conversation again while a turn streams.
const COMPARED_CELLS: usize = 1 << 20;

/// How one line of a change reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ChatLineKind {
    Kept,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatDiffLine {
    pub kind: ChatLineKind,
    pub text: String,
}

/// One stretch of an edit: its changed lines with a few kept ones around them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatDiffHunk {
    pub lines: Vec<ChatDiffLine>,
}

/// A file the agent reported changing, its edits in the order it reported them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatFileChange {
    /// From the session's checkout when it lies inside it, else as the agent named it.
    pub path: String,
    pub added: u32,
    pub removed: u32,
    /// The agent's report of an edit was cut short, so its counts are of what was kept.
    pub truncated: bool,
    pub hunks: Vec<ChatDiffHunk>,
}

/// How many files a scope changed, and how many lines in all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatChangeSummary {
    pub files: u32,
    pub added: u32,
    pub removed: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatChanges {
    pub summary: ChatChangeSummary,
    pub files: Vec<ChatFileChange>,
}

/// Which turns the changes are of: one turn, by its place in the conversation, or all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ChatChangeScope {
    Turn { at: u32 },
    Session,
}

/// The files `blocks` changed, as the agent reported them: the diffs of its tool calls that
/// completed, a file once however often it was edited. A permission request's diffs are what a
/// tool would do and are not counted; neither is a tool that failed or was cancelled.
pub fn changes<'a>(
    blocks: impl IntoIterator<Item = &'a client::Block>,
    root: &str,
) -> Vec<ChatFileChange> {
    let diffs = blocks.into_iter().flat_map(|block| match block {
        client::Block::Tool {
            status: client::ToolStatus::Completed,
            result,
            content,
            ..
        } if result.as_ref().and_then(|result| result.failed) != Some(true) => content
            .iter()
            .filter_map(|item| match item {
                client::ToolContent::Diff(diff) => Some(diff),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    });
    let mut files: Vec<ChatFileChange> = Vec::new();
    for diff in diffs {
        let path = relative(&diff.path, root);
        let script = script(diff.old_text.as_deref().unwrap_or(""), &diff.new_text);
        let count = |kind| count(script.iter().filter(|(each, _)| *each == kind).count());
        let (added, removed) = (count(ChatLineKind::Added), count(ChatLineKind::Removed));
        let hunks = hunks(&script);
        match files.iter_mut().find(|file| file.path == path) {
            Some(file) => {
                file.added = file.added.saturating_add(added);
                file.removed = file.removed.saturating_add(removed);
                file.truncated |= diff.truncated;
                file.hunks.extend(hunks);
            }
            None => files.push(ChatFileChange {
                path,
                added,
                removed,
                truncated: diff.truncated,
                hunks,
            }),
        }
    }
    files
}

pub fn summary(files: &[ChatFileChange]) -> ChatChangeSummary {
    ChatChangeSummary {
        files: count(files.len()),
        added: files
            .iter()
            .fold(0, |sum, file| sum.saturating_add(file.added)),
        removed: files
            .iter()
            .fold(0, |sum, file| sum.saturating_add(file.removed)),
    }
}

fn count(lines: usize) -> u32 {
    u32::try_from(lines).unwrap_or(u32::MAX)
}

/// `path` from the checkout's root `root`, both as the host wrote them, when it lies inside it.
fn relative(path: &str, root: &str) -> String {
    let root = root.trim_end_matches(['/', '\\']);
    path.strip_prefix(root)
        .and_then(|rest| rest.strip_prefix(['/', '\\']))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(path)
        .to_owned()
}

/// Each line of `old` and `new` as kept, removed or added, in the order a unified diff reads
/// them: what both share is kept, and the rest is found by the longest common subsequence of
/// their lines.
fn script<'a>(old: &'a str, new: &'a str) -> Vec<(ChatLineKind, &'a str)> {
    let (old, new): (Vec<_>, Vec<_>) = (old.lines().collect(), new.lines().collect());
    let first = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let (old_rest, new_rest) = (&old[first..], &new[first..]);
    let last = old_rest
        .iter()
        .rev()
        .zip(new_rest.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (old_mid, new_mid) = (
        &old_rest[..old_rest.len() - last],
        &new_rest[..new_rest.len() - last],
    );
    let kept = |lines: &[&'a str]| {
        lines
            .iter()
            .map(|line| (ChatLineKind::Kept, *line))
            .collect::<Vec<_>>()
    };
    let mut script = kept(&old[..first]);
    script.extend(compared(old_mid, new_mid));
    script.extend(kept(&old_rest[old_rest.len() - last..]));
    script
}

fn compared<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<(ChatLineKind, &'a str)> {
    let removed = old.iter().map(|line| (ChatLineKind::Removed, *line));
    let added = new.iter().map(|line| (ChatLineKind::Added, *line));
    let cells = (old.len() + 1).saturating_mul(new.len() + 1);
    if old.is_empty() || new.is_empty() || cells > COMPARED_CELLS {
        return removed.chain(added).collect();
    }
    // `longest[i][j]`: the longest common subsequence of `old[i..]` and `new[j..]`.
    let width = new.len() + 1;
    let mut longest = vec![0u32; cells];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            longest[i * width + j] = if old[i] == new[j] {
                longest[(i + 1) * width + j + 1] + 1
            } else {
                longest[(i + 1) * width + j].max(longest[i * width + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut script = Vec::with_capacity(old.len() + new.len());
    while i < old.len() && j < new.len() {
        if old[i] == new[j] {
            script.push((ChatLineKind::Kept, old[i]));
            (i, j) = (i + 1, j + 1);
        } else if longest[(i + 1) * width + j] >= longest[i * width + j + 1] {
            script.push((ChatLineKind::Removed, old[i]));
            i += 1;
        } else {
            script.push((ChatLineKind::Added, new[j]));
            j += 1;
        }
    }
    script.extend(old[i..].iter().map(|line| (ChatLineKind::Removed, *line)));
    script.extend(new[j..].iter().map(|line| (ChatLineKind::Added, *line)));
    script
}

/// The changed stretches of `script`, each with up to [`CONTEXT_LINES`] kept lines on either
/// side; two stretches closer than that share one hunk.
fn hunks(script: &[(ChatLineKind, &str)]) -> Vec<ChatDiffHunk> {
    let changed: Vec<usize> = script
        .iter()
        .enumerate()
        .filter(|(_, (kind, _))| *kind != ChatLineKind::Kept)
        .map(|(at, _)| at)
        .collect();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for at in changed {
        let (start, end) = (
            at.saturating_sub(CONTEXT_LINES),
            (at + CONTEXT_LINES + 1).min(script.len()),
        );
        match spans.last_mut() {
            Some(last) if start <= last.1 => last.1 = end,
            _ => spans.push((start, end)),
        }
    }
    spans
        .into_iter()
        .map(|(start, end)| ChatDiffHunk {
            lines: script[start..end]
                .iter()
                .map(|(kind, text)| ChatDiffLine {
                    kind: *kind,
                    text: (*text).to_owned(),
                })
                .collect(),
        })
        .collect()
}

/// The files the agent reported changing in one turn of session `id`, or in all its turns
/// (J-CHAT-CHANGES), read from the conversation as Chat keeps it.
#[tauri::command]
#[specta::specta]
pub async fn chat_changes(
    app: tauri::State<'_, App>,
    id: SessionKey,
    scope: ChatChangeScope,
) -> Result<ChatChanges, Failure> {
    let Reply::View(view) = app
        .chat
        .call(Request::Read {
            id: super::session_id(id),
        })
        .await
        .map_err(Failure::Read)?
    else {
        return Err(Failure::Read(super::unexpected()));
    };
    let root = artifactize_tools::files::path_text(&view.session.worktree);
    let files = match scope {
        ChatChangeScope::Session => changes(view.turns.iter().flat_map(|turn| &turn.blocks), &root),
        ChatChangeScope::Turn { at } => {
            let turn = usize::try_from(at)
                .ok()
                .and_then(|at| view.turns.get(at))
                .ok_or_else(|| {
                    Failure::Missing("This turn is no longer in the conversation.".into())
                })?;
            changes(&turn.blocks, &root)
        }
    };
    Ok(ChatChanges {
        summary: summary(&files),
        files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ChatLineKind::{Added, Kept, Removed};

    fn tool(status: client::ToolStatus, diffs: &[(&str, Option<&str>, &str)]) -> client::Block {
        client::Block::Tool {
            call_id: None,
            name: "edit".into(),
            plugin_name: None,
            tool_name: None,
            title: None,
            arguments: "{}".into(),
            result: None,
            tool_kind: client::ToolKind::Edit,
            status,
            summary: String::new(),
            locations: Vec::new(),
            content: diffs
                .iter()
                .map(|(path, old, new)| {
                    client::ToolContent::Diff(client::ToolDiff {
                        path: (*path).into(),
                        old_text: old.map(Into::into),
                        new_text: (*new).into(),
                        truncated: false,
                    })
                })
                .collect(),
        }
    }

    fn kinds(script: &[(ChatLineKind, &str)]) -> Vec<(ChatLineKind, String)> {
        script
            .iter()
            .map(|(kind, text)| (*kind, (*text).to_owned()))
            .collect()
    }

    #[test]
    fn a_changed_line_is_one_removed_and_one_added_line_between_kept_ones() {
        assert_eq!(
            kinds(&script("a\nb\nc\n", "a\nB\nc\n")),
            vec![
                (Kept, "a".into()),
                (Removed, "b".into()),
                (Added, "B".into()),
                (Kept, "c".into())
            ]
        );
    }

    #[test]
    fn a_new_file_adds_every_line_and_removes_none() {
        let files = changes(
            &[tool(
                client::ToolStatus::Completed,
                &[("/repo/new.md", None, "one\ntwo\n")],
            )],
            "/repo",
        );
        assert_eq!(
            summary(&files),
            ChatChangeSummary {
                files: 1,
                added: 2,
                removed: 0
            }
        );
        assert_eq!(
            files[0].path, "new.md",
            "a path inside the checkout is shown from its root"
        );
    }

    #[test]
    fn lines_moved_apart_keep_what_both_versions_share() {
        let edited = script("x\na\nb\nc\ny\n", "a\nc\nz\n");
        let added = edited.iter().filter(|(kind, _)| *kind == Added).count();
        let removed = edited.iter().filter(|(kind, _)| *kind == Removed).count();
        assert_eq!(
            (added, removed),
            (1, 3),
            "a and c are kept; x, b and y go; z comes"
        );
    }

    #[test]
    fn edits_of_one_file_add_up_and_files_keep_the_order_they_were_first_edited_in() {
        let blocks = [
            tool(
                client::ToolStatus::Completed,
                &[("b.md", Some("1\n"), "2\n"), ("a.md", None, "x\n")],
            ),
            tool(
                client::ToolStatus::Completed,
                &[("b.md", Some("3\n"), "4\n5\n")],
            ),
        ];
        let files = changes(&blocks, "/repo");
        assert_eq!(
            files
                .iter()
                .map(|file| file.path.as_str())
                .collect::<Vec<_>>(),
            ["b.md", "a.md"]
        );
        assert_eq!(
            (files[0].added, files[0].removed, files[0].hunks.len()),
            (3, 2, 2)
        );
        assert_eq!(
            summary(&files),
            ChatChangeSummary {
                files: 2,
                added: 4,
                removed: 2
            }
        );
    }

    #[test]
    fn only_completed_tools_count_and_a_permission_request_shows_what_would_change() {
        let blocks = [
            tool(client::ToolStatus::Cancelled, &[("a.md", None, "x\n")]),
            tool(client::ToolStatus::Failed, &[("b.md", None, "x\n")]),
            tool(client::ToolStatus::Running, &[("c.md", None, "x\n")]),
            client::Block::Permission {
                permission_id: "p".into(),
                title: "Edit".into(),
                tool_kind: client::ToolKind::Edit,
                summary: String::new(),
                detail: None,
                options: Vec::new(),
                status: client::PermissionStatus::Pending,
                selected_option_id: None,
                call_id: None,
                content: vec![client::ToolContent::Diff(client::ToolDiff {
                    path: "d.md".into(),
                    old_text: None,
                    new_text: "x\n".into(),
                    truncated: false,
                })],
            },
        ];
        assert!(changes(&blocks, "/repo").is_empty());
    }

    #[test]
    fn far_apart_changes_are_separate_hunks_with_three_kept_lines_around_each() {
        let old: String = (1..=20).map(|n| format!("line {n}\n")).collect();
        let new = old
            .replace("line 2\n", "two\n")
            .replace("line 18\n", "eighteen\n");
        let shown = hunks(&script(&old, &new));
        assert_eq!(shown.len(), 2);
        let first: Vec<_> = shown[0]
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect();
        assert_eq!(
            first,
            ["line 1", "line 2", "two", "line 3", "line 4", "line 5"]
        );
    }

    #[test]
    fn an_edit_too_large_to_compare_reads_as_replaced_whole() {
        let old: String = (0..1100).map(|n| format!("old {n}\n")).collect();
        let new: String = (0..1100).map(|n| format!("new {n}\n")).collect();
        let replaced = script(&old, &new);
        assert_eq!(replaced.len(), 2200);
        assert!(replaced[..1100].iter().all(|(kind, _)| *kind == Removed));
    }

    #[test]
    fn a_path_outside_the_checkout_stays_as_the_agent_named_it() {
        assert_eq!(relative("/elsewhere/a.md", "/repo"), "/elsewhere/a.md");
        assert_eq!(relative("/repo/src/a.rs", "/repo/"), "src/a.rs");
        assert_eq!(relative("/repository/a.rs", "/repo"), "/repository/a.rs");
    }
}
