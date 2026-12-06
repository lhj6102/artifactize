//! Catalog, trust, sign-in and plugin settings at the daemon seam.
use super::model::{AgentId, ConfigOption, PromptCapabilities};
use artifactize_provider::llm::models::ListedModel;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LauncherFingerprint {
    #[serde(with = "crate::platform::path_serde")]
    pub resolved_executable: PathBuf,
    pub executable_sha256: String,
    pub args_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustRecord {
    pub agent_id: AgentId,
    pub scope: TrustScope,
    pub fingerprint: LauncherFingerprint,
    pub granted_at: String,
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DistributionKind {
    Binary,
    Archive,
    Npx,
    Uvx,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryInstallSpec {
    pub registry_id: AgentId,
    pub display_name: String,
    pub exact_version: String,
    pub platform: String,
    pub distribution_kind: DistributionKind,
    pub package_or_url: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env_pairs: BTreeMap<String, String>,
    #[serde(default)]
    pub build_scripts_allowed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_sha256: Option<String>,
    /// Explicitly true only when the user confirmed the computed SHA-256 of an unsigned entry.
    #[serde(default)]
    pub allow_unsigned_digest: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryEntry {
    pub id: AgentId,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    pub spec: RegistryInstallSpec,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentTier {
    Preset,
    Registry,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomAgent {
    pub id: AgentId,
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Secret env variable names whose values the daemon stores separately and never echoes here.
    #[serde(default)]
    pub secret_env_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry: Option<RegistryInstallSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrypoint_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogEntry {
    pub id: AgentId,
    pub name: String,
    pub tier: AgentTier,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub secret_env_keys: Vec<String>,
    pub can_disable_project_config: bool,
    pub native_sandbox_note: String,
    pub login_action: String,
    pub install_hint: String,
    #[serde(default)]
    pub supports_update: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry: Option<RegistryInstallSpec>,
}

/// A way a Registry or custom agent signs itself in, as it advertised it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthMethod {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AgentAvailability {
    Ready {
        #[serde(with = "crate::platform::path_serde")]
        executable: PathBuf,
        version: Option<String>,
        models: Vec<ListedModel>,
        config_options: Vec<ConfigOption>,
        /// What the agent accepts in a message besides text and links.
        #[serde(default)]
        prompt: PromptCapabilities,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mcp: Option<crate::mcp::Capabilities>,
    },
    NotSetUp {
        #[serde(with = "crate::platform::path_serde::option")]
        executable: Option<PathBuf>,
        version: Option<String>,
        reason: String,
        login_action: String,
        /// How a Registry or custom agent signs itself in over ACP.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        auth_methods: Vec<AuthMethod>,
    },
    Missing {
        reason: String,
    },
    TooOld {
        #[serde(with = "crate::platform::path_serde")]
        executable: PathBuf,
        version: String,
        required_version: String,
        reason: String,
    },
    Failed {
        #[serde(with = "crate::platform::path_serde::option")]
        executable: Option<PathBuf>,
        version: Option<String>,
        error: String,
    },
}

/// An agent CLI's sign-in as the CLI reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SignInState {
    Missing,
    TooOld { error: String },
    SignedOut,
    SignedIn { account: Option<String> },
    Quota { error: String },
    RateLimited { error: String },
    Failed { error: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInStatus {
    #[serde(with = "crate::platform::path_serde::option")]
    pub path: Option<PathBuf>,
    pub version: Option<String>,
    pub required_version: Option<semver::Version>,
    pub state: SignInState,
}

/// A user-configured, native-stdio MCP server. Only variables explicitly named in `env` and
/// non-secret native process variables are present in the child.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Plugin {
    pub name: String,
    #[serde(with = "crate::platform::path_serde")]
    pub command: PathBuf,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub skills: Vec<Skill>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Skill {
    pub name: String,
    pub instructions: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LoginState {
    Waiting,
    /// The URL the CLI printed; `by_hand` when the code its page gives finishes the sign-in.
    Prompt {
        url: String,
        by_hand: bool,
    },
    Completed,
    Failed {
        message: String,
    },
}
