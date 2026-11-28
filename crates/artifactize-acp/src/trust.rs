//! Explicit Workspace Trust gate for ACP agents.
//!
//! The host builds the launch configuration (command, arguments, and environment) from sources
//! outside the repository. Once started in the workspace, the agent itself can read local hooks,
//! settings, and MCP configuration before an ACP permission prompt. Those reads are not host
//! launch inputs.
//!
//! Consent binds `(agent_id, TrustScope, LauncherFingerprint)`. Before every spawn or warm
//! reuse, the gate hashes the resolved executable's bytes directly to recheck consent.

use std::path::{Path, PathBuf};

use artifactize_foundation::platform::executable::Executable;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::State;
use crate::{
    platform,
    storage::{Storage, Tokens},
    workspace as repository,
};

use super::AgentId;

const TRUST_FILE: &str = "trust.json";
const TRUST_LOCK: &str = "trust";
/// Current schema version for saved Workspace Trust records.
const TRUST_SCHEMA_VERSION: u32 = 1;

/// What repository or directory the user explicitly trusted for an ACP agent.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TrustScope {
    /// Canonical git `common_dir`: covers all branches and worktrees of this repository.
    GitRepo {
        #[serde(with = "crate::platform::path_serde")]
        common_dir: PathBuf,
    },
    /// Canonical absolute path for non-git folders (never collapses into `Identity::default()`).
    Directory {
        #[serde(with = "crate::platform::path_serde")]
        canonical_path: PathBuf,
    },
}

impl TrustScope {
    /// Derive the exact trust scope for a worktree and its git identity.
    pub fn for_worktree(worktree: &Path, identity: &repository::Identity) -> Result<Self, String> {
        let canonical =
            platform::paths::canonical_target(worktree).map_err(|error| error.to_string())?;
        if let Some(common_dir) = &identity.common_dir {
            let common =
                platform::paths::canonical_target(common_dir).map_err(|error| error.to_string())?;
            Ok(Self::GitRepo { common_dir: common })
        } else {
            Ok(Self::Directory {
                canonical_path: canonical,
            })
        }
    }

    pub fn display_label(&self) -> String {
        match self {
            Self::GitRepo { common_dir } => {
                format!("Git repository ({})", platform::path_text(common_dir))
            }
            Self::Directory { canonical_path } => platform::path_text(canonical_path),
        }
    }

    pub fn disclosure(&self) -> &'static str {
        match self {
            Self::GitRepo { .. } => {
                "Trusting a Git repository covers all branches and worktrees of that repository; checking out an untrusted branch will not re-prompt."
            }
            Self::Directory { .. } => {
                "Trusting this directory allows the ACP agent to run natively inside it and read any local configuration files before prompting."
            }
        }
    }
}

/// Complete executable + argument identity bound to a workspace trust entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LauncherFingerprint {
    #[serde(with = "crate::platform::path_serde")]
    pub resolved_executable: PathBuf,
    pub executable_sha256: String,
    pub args_hash: String,
}

impl LauncherFingerprint {
    pub(crate) fn for_image(executable: &Executable, args: &[String]) -> Self {
        Self {
            resolved_executable: executable.path().to_owned(),
            executable_sha256: executable.sha256(),
            args_hash: hash_args(args),
        }
    }

    /// Fingerprint this launch, its environment, and the native authentication generation.
    pub fn runtime_fingerprint(&self, auth_generation: u64, environment: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(platform::path_text(&self.resolved_executable).as_bytes());
        hasher.update([0]);
        hasher.update(self.executable_sha256.as_bytes());
        hasher.update([0]);
        hasher.update(self.args_hash.as_bytes());
        hasher.update([0]);
        hasher.update(auth_generation.to_le_bytes());
        hasher.update([0]);
        hasher.update(environment.as_bytes());
        hex_digest(hasher.finalize().as_slice())
    }
}

/// One persisted Workspace Trust consent record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustRecord {
    pub agent_id: AgentId,
    pub scope: TrustScope,
    pub fingerprint: LauncherFingerprint,
    #[serde(with = "time::serde::rfc3339")]
    pub granted_at: time::OffsetDateTime,
}

/// Details returned when a turn or warm reuse requires explicit workspace trust consent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustRequirement {
    pub agent_id: AgentId,
    pub agent_name: String,
    pub scope: TrustScope,
    pub fingerprint: LauncherFingerprint,
    pub disclosure: String,
    pub reason: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedTrust {
    version: u32,
    #[serde(default)]
    entries: Vec<TrustRecord>,
}

impl Default for SavedTrust {
    fn default() -> Self {
        Self {
            version: TRUST_SCHEMA_VERSION,
            entries: Vec::new(),
        }
    }
}

/// Resolve an ACP program from an empty private tempdir (never from `worktree`) and, for
/// built-in presets, reject executables located inside `worktree`.
pub fn resolve_executable(
    program: &str,
    worktree: Option<&Path>,
    reject_inside_worktree: bool,
) -> Result<PathBuf, String> {
    executable_paths(program, worktree, reject_inside_worktree).map(|(_, canonical)| canonical)
}

/// Return both native lookup spelling (needed for virtualenv layout) and its canonical target.
pub(crate) fn executable_paths(
    program: &str,
    worktree: Option<&Path>,
    reject_inside_worktree: bool,
) -> Result<(PathBuf, PathBuf), String> {
    let probe_dir = crate::workspace::isolated_probe("artifactize-resolve-", worktree)
        .map_err(|error| format!("Cannot create executable resolution tempdir: {error}."))?;
    let program_path = platform::program_path(program)
        .map_err(|error| format!("Invalid ACP program path {program:?}: {error}."))?;
    let resolved = platform::program::resolve(&program_path, probe_dir.path())
        .map_err(|error| format!("Cannot find ACP executable {program:?}: {error}."))?;
    let canonical = platform::canonicalize(&resolved).map_err(|error| {
        format!(
            "Cannot canonicalize ACP executable {}: {error}.",
            platform::path_text(&resolved)
        )
    })?;
    if reject_inside_worktree && let Some(worktree) = worktree {
        outside_worktree(&canonical, worktree)?;
    }
    Ok((resolved, canonical))
}

/// Refuse a built-in preset's resolved executable `canonical` inside `worktree` or its enclosing
/// Git worktree root, including when locating an executable for a probe.
pub fn outside_worktree(canonical: &Path, worktree: &Path) -> Result<(), String> {
    let canonical_worktree =
        platform::paths::canonical_target(worktree).map_err(|error| error.to_string())?;
    if platform::is_within(canonical, &canonical_worktree) {
        return Err(format!(
            "Refusing to launch built-in ACP preset executable {} located inside the workspace {}.",
            platform::path_text(canonical),
            platform::path_text(&canonical_worktree),
        ));
    }
    if let Some(root) = repository::identify(&canonical_worktree).worktree_path {
        let canonical_root = platform::paths::canonical_target(&root).unwrap_or(root);
        if platform::is_within(canonical, &canonical_root) {
            return Err(format!(
                "Refusing to launch built-in ACP preset executable {} located inside the workspace {}.",
                platform::path_text(canonical),
                platform::path_text(&canonical_root),
            ));
        }
    }
    Ok(())
}

/// Pure deterministic digest over an argument vector.
pub fn hash_args(args: &[String]) -> String {
    let mut hasher = Sha256::new();
    for arg in args {
        hasher.update((arg.len() as u64).to_le_bytes());
        hasher.update(arg.as_bytes());
    }
    hex_digest(hasher.finalize().as_slice())
}

pub(crate) fn hex_digest(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Read all saved Workspace Trust records.
pub fn list_trust(state: Option<&Path>, repo: Option<&Path>) -> Result<Vec<TrustRecord>, String> {
    list_trust_in(State::Path(state), repo)
}

pub fn list_trust_in(state: State<'_>, repo: Option<&Path>) -> Result<Vec<TrustRecord>, String> {
    let storage = Storage::inspect(state, repo, Tokens::Trust)?;
    Ok(storage
        .read::<SavedTrust>(TRUST_FILE)?
        .unwrap_or_default()
        .entries)
}

/// Check whether `(agent_id, scope, fingerprint)` already has explicit consent.
pub fn check_trust(
    state: Option<&Path>,
    repo: Option<&Path>,
    agent_id: &AgentId,
    agent_name: &str,
    scope: &TrustScope,
    fingerprint: &LauncherFingerprint,
) -> Result<Result<(), TrustRequirement>, String> {
    check_trust_in(
        State::Path(state),
        repo,
        agent_id,
        agent_name,
        scope,
        fingerprint,
    )
}

pub fn check_trust_in(
    state: State<'_>,
    repo: Option<&Path>,
    agent_id: &AgentId,
    agent_name: &str,
    scope: &TrustScope,
    fingerprint: &LauncherFingerprint,
) -> Result<Result<(), TrustRequirement>, String> {
    let entries = list_trust_in(state, repo)?;
    if entries.iter().any(|entry| {
        &entry.agent_id == agent_id && &entry.scope == scope && &entry.fingerprint == fingerprint
    }) {
        return Ok(Ok(()));
    }
    let changed_binary = entries
        .iter()
        .any(|entry| &entry.agent_id == agent_id && &entry.scope == scope);
    let reason = if changed_binary {
        format!(
            "The executable or arguments for {agent_name} changed since you last trusted this workspace."
        )
    } else {
        format!(
            "{agent_name} will run natively in this workspace and can read repository settings, hooks and MCP configs before any permission prompt."
        )
    };
    Ok(Err(TrustRequirement {
        agent_id: agent_id.clone(),
        agent_name: agent_name.to_owned(),
        scope: scope.clone(),
        fingerprint: fingerprint.clone(),
        disclosure: scope.disclosure().to_owned(),
        reason,
    }))
}

/// Grant (or update) consent for `(agent_id, scope, fingerprint)` under cross-window file lock.
pub async fn grant_trust(
    state: Option<&Path>,
    repo: Option<&Path>,
    agent_id: AgentId,
    scope: TrustScope,
    fingerprint: LauncherFingerprint,
) -> Result<TrustRecord, String> {
    grant_trust_in(State::Path(state), repo, agent_id, scope, fingerprint).await
}

pub async fn grant_trust_in(
    state: State<'_>,
    repo: Option<&Path>,
    agent_id: AgentId,
    scope: TrustScope,
    fingerprint: LauncherFingerprint,
) -> Result<TrustRecord, String> {
    let storage = Storage::new(state, repo, Tokens::Trust)?;
    let _lock = storage.lock(TRUST_LOCK).await?;
    let mut saved: SavedTrust = storage.read(TRUST_FILE)?.unwrap_or_default();
    saved
        .entries
        .retain(|entry| !(entry.agent_id == agent_id && entry.scope == scope));
    let record = TrustRecord {
        agent_id,
        scope,
        fingerprint,
        granted_at: time::OffsetDateTime::now_utc(),
    };
    saved.entries.push(record.clone());
    storage.save(TRUST_FILE, &saved)?;
    Ok(record)
}

/// Revoke workspace trust for `(agent_id, scope)`. Returns whether a matching entry existed.
pub async fn revoke_trust(
    state: Option<&Path>,
    repo: Option<&Path>,
    agent_id: &AgentId,
    scope: &TrustScope,
) -> Result<bool, String> {
    revoke_trust_in(State::Path(state), repo, agent_id, scope).await
}

pub async fn revoke_trust_in(
    state: State<'_>,
    repo: Option<&Path>,
    agent_id: &AgentId,
    scope: &TrustScope,
) -> Result<bool, String> {
    let storage = Storage::new(state, repo, Tokens::Trust)?;
    let _lock = storage.lock(TRUST_LOCK).await?;
    let mut saved: SavedTrust = storage.read(TRUST_FILE)?.unwrap_or_default();
    let before = saved.entries.len();
    saved
        .entries
        .retain(|entry| !(&entry.agent_id == agent_id && &entry.scope == scope));
    let removed = saved.entries.len() != before;
    if removed {
        storage.save(TRUST_FILE, &saved)?;
    }
    Ok(removed)
}

#[cfg(test)]
mod tests;
