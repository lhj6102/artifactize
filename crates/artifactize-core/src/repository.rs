//! Git display identity, separate from the artifactize workspace used for execution.

use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::platform::path_serde::option"
    )]
    pub common_dir: Option<PathBuf>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::platform::path_serde::option"
    )]
    pub worktree_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

fn git(path: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let args = [OsStr::new("-C"), path.as_os_str()]
        .into_iter()
        .chain(args.iter().map(OsStr::new));
    crate::process::tool_output("git", args)
}

fn git_path(path: &Path, arg: &str) -> Option<PathBuf> {
    let output = git(path, &["rev-parse", "--path-format=absolute", arg])?;
    // Only the native output terminator is removed; path bytes remain the platform's own.
    let path = crate::platform::path_from_line(&output);
    crate::platform::canonicalize(&path).ok()
}

/// The named Git branch currently checked out, if any.
pub fn checked_out_branch(path: &Path) -> Option<String> {
    git(path, &["symbolic-ref", "--quiet", "--short", "HEAD"]).map(|bytes| {
        crate::platform::output_text(crate::platform::fingerprint_line_ending(&bytes).0)
            .into_owned()
    })
}

/// Whether the Git checkout at `path` has a remote to push to; a folder outside Git has none.
/// It only reads the repository's configuration.
pub fn has_remote(path: &Path) -> bool {
    git(path, &["remote"]).is_some_and(|output| !output.trim_ascii().is_empty())
}

/// Where a folder of a Git checkout was cloned from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Upstream {
    pub url: String,
    /// The commit checked out; none while the folder differs from it.
    pub commit: Option<String>,
    /// The folder inside the repository; empty for its root.
    pub path: String,
}

/// The `origin` remote of the checkout holding `folder`; none without one, or when it is a
/// path of this machine.
pub(crate) fn upstream(folder: &Path) -> Option<Upstream> {
    let line = |args: &[&str]| {
        let bytes = git(folder, args)?;
        let line = crate::platform::fingerprint_line_ending(&bytes).0;
        Some(crate::platform::output_text(line).into_owned())
    };
    let url = public_url(&line(&["remote", "get-url", "origin"])?)?;
    let clean = git(folder, &["status", "--porcelain", "--ignored", "--", "."])
        .is_some_and(|changes| changes.is_empty());
    Some(Upstream {
        url,
        commit: clean.then(|| line(&["rev-parse", "HEAD"])).flatten(),
        path: line(&["rev-parse", "--show-prefix"])?
            .trim_end_matches('/')
            .to_owned(),
    })
}

/// A remote's address without the credentials it may carry; none for a local path.
fn public_url(remote: &str) -> Option<String> {
    let Some((scheme, rest)) = remote.split_once("://") else {
        // `git@github.com:owner/repo`, which holds no password, not `C:\repo` or `../repo`.
        let (host, _) = remote.split_once(':')?;
        return (host.contains('@') && !host.contains('/')).then(|| remote.to_owned());
    };
    if scheme == "file" {
        return None;
    }
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = authority.rsplit('@').next().expect("a split yields a part");
    Some(format!("{scheme}://{host}/{path}"))
}

/// Missing paths and non-Git workspaces have no inferred Git identity.
pub fn identify(path: &Path) -> Identity {
    let common_dir = git_path(path, "--git-common-dir");
    let worktree_path = git_path(path, "--show-toplevel");
    if common_dir.is_none() || worktree_path.is_none() {
        return Identity::default();
    }
    let branch = checked_out_branch(path);
    Identity {
        common_dir,
        worktree_path,
        branch,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: Option<String>,
}

/// The worktrees Git lists for `common_dir` that exist now: one Git marks prunable (its folder
/// was removed) or whose folder is gone is not a worktree any more. NUL-delimited porcelain does
/// not quote spaces, tabs or newlines in paths.
pub fn worktrees(common_dir: &Path) -> Vec<Worktree> {
    let args = [OsStr::new("--git-dir"), common_dir.as_os_str()]
        .into_iter()
        .chain(["worktree", "list", "--porcelain", "-z"].map(OsStr::new));
    crate::process::tool_output("git", args)
        .map(|output| parse_worktrees(&output))
        .unwrap_or_default()
        .into_iter()
        .filter(|tree| crate::platform::paths::target_exists(&tree.path).unwrap_or(false))
        .collect()
}

fn parse_worktrees(bytes: &[u8]) -> Vec<Worktree> {
    let mut trees: Vec<(Worktree, bool)> = Vec::new();
    for field in bytes.split(|byte| *byte == 0) {
        if let Some(path) = field.strip_prefix(b"worktree ") {
            let path = crate::platform::path_from_bytes(path);
            trees.push((Worktree { path, branch: None }, false));
        } else if let Some((tree, _)) = trees.last_mut()
            && let Some(branch) = field.strip_prefix(b"branch refs/heads/")
        {
            tree.branch = Some(crate::platform::output_text(branch).into_owned());
        } else if let Some((_, prunable)) = trees.last_mut()
            && (field == b"prunable" || field.starts_with(b"prunable "))
        {
            *prunable = true;
        }
    }
    trees
        .into_iter()
        .filter_map(|(tree, prunable)| (!prunable).then_some(tree))
        .collect()
}

#[cfg(test)]
mod tests;
