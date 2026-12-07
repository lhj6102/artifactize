//! Git identity for Workspace Trust and workspace selection.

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
    crate::platform::program::git_output(args, path)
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

/// Read the repository and worktree that bind a launch. Consent covers the repository, not
/// a branch; only callers displaying or binding a Chat branch need to ask for HEAD too.
pub(crate) fn launch_identity(path: &Path) -> Identity {
    match (
        git_path(path, "--git-common-dir"),
        git_path(path, "--show-toplevel"),
    ) {
        (Some(common_dir), Some(worktree_path)) => Identity {
            common_dir: Some(common_dir),
            worktree_path: Some(worktree_path),
            branch: None,
        },
        _ => Identity::default(),
    }
}

/// Missing paths and non-Git workspaces have no inferred Git identity.
pub fn identify(path: &Path) -> Identity {
    let mut identity = launch_identity(path);
    if identity.worktree_path.is_some() {
        identity.branch = checked_out_branch(path);
    }
    identity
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
    launch_worktrees(common_dir).unwrap_or_default()
}

/// Admission cannot silently fall back to a partial set of repository source roots.
pub(crate) fn launch_worktrees(common_dir: &Path) -> std::io::Result<Vec<Worktree>> {
    let args = [OsStr::new("--git-dir"), common_dir.as_os_str()]
        .into_iter()
        .chain(["worktree", "list", "--porcelain", "-z"].map(OsStr::new));
    let output = crate::platform::program::git_output(args, common_dir).ok_or_else(|| {
        std::io::Error::other("Could not verify the repository's worktree locations.")
    })?;
    let mut trees = parse_worktrees(&output);
    for i in (0..trees.len()).rev() {
        if !crate::platform::paths::target_exists(&trees[i].path)? {
            trees.remove(i);
        }
    }
    Ok(trees)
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

/// Adapt repository discovery to the native probe-directory lease. A probe never creates
/// files under a registered workspace or a directory carrying a project marker.
pub fn isolated_probe(
    prefix: &str,
    workspace: Option<&std::path::Path>,
) -> Result<crate::platform::PrivateTempDir, artifactize_foundation::platform::probe::Error> {
    isolated_probe_in(prefix, &crate::platform::temporary_directory(), workspace)
}

pub(crate) fn isolated_probe_in(
    prefix: &str,
    parent: &Path,
    workspace: Option<&Path>,
) -> Result<crate::platform::PrivateTempDir, artifactize_foundation::platform::probe::Error> {
    use artifactize_foundation::platform::probe::{Markers, directory};
    directory(
        prefix,
        parent,
        workspace.as_slice(),
        &Markers {
            names: &[".git"],
            suffixes: &[],
        },
    )
}
