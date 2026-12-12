//! ACP agent catalog: built-in presets, pinned ACP Registry installs, and machine-local agents.
//!
//! The host builds the command, arguments, and environment from sources outside the repository.
//! Any workspace files an agent reads after it starts are not inputs to that launch configuration.
//! Status, version, and model probes run exclusively in empty private temporary directories.

use artifactize_foundation::platform::executable::Executable;
use artifactize_provider::llm::models::ListedModel;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::{LaunchError, State};
use crate::{
    launcher::{Arguments, Launcher, Sources, resolve_program},
    platform, process,
    storage::{Storage, Tokens},
};

use artifactize_provider::agents::{self, Agent, Chat, SignIn};

use super::{
    AgentId, ConfigOption, Inventory, Problem,
    trust::{self, LauncherFingerprint},
    wire::INITIALIZE_TIMEOUT,
};

const AGENTS_FILE: &str = "agents.json";
const AGENTS_LOCK: &str = "agents";
const SECRETS_FILE: &str = "secrets.json";
const SECRETS_LOCK: &str = "secrets";
const AGENTS_SCHEMA_VERSION: u32 = 1;
/// Official ACP Registry discovery URL (latest is discovery-only; installs pin exact versions).
pub const DEFAULT_REGISTRY_URL: &str =
    "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";
/// Environment override for offline Registry discovery tests.
const REGISTRY_URL_ENV: &str = "ARTIFACTIZE_ACP_REGISTRY_URL";
/// Probe results are cached per `(agent_id, resolved_executable, args_hash, mtime_or_version, auth_generation)`.
pub const PROBE_CACHE_TTL: Duration = Duration::from_secs(2 * 60);
/// Interactive probe timeout (matches model listing timeout).
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
/// Network fetch timeout for Registry catalog discovery and pinned artifact downloads.
const REGISTRY_FETCH_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum size of a single custom secret env value.
const MAX_SECRET_VALUE_BYTES: usize = 16 * 1024;
/// Maximum Registry artifact download size (256 MiB) to bound local disk usage.
const MAX_REGISTRY_ARTIFACT_BYTES: usize = 256 * 1024 * 1024;
/// The Registry index is metadata, not a binary download. Reject an unbounded feed.
const MAX_REGISTRY_FEED_BYTES: usize = 8 * 1024 * 1024;
/// Antigravity minimum CLI version for ACP model support.
pub const ANTIGRAVITY_MINIMUM: semver::Version = semver::Version::new(1, 5, 1);

/// Alternate Google auth env vars removed for Antigravity so its own Google login is used.
pub(crate) const ANTIGRAVITY_ALTERNATE_AUTH: &[&str] = &[
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_GENAI_USE_VERTEXAI",
];

static AUTH_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Bump after any native CLI login/logout so probe caches and runtime fingerprints refresh.
pub fn bump_auth_generation() -> u64 {
    AUTH_GENERATION.fetch_add(1, Ordering::SeqCst) + 1
}

pub fn auth_generation() -> u64 {
    AUTH_GENERATION.load(Ordering::SeqCst)
}

/// The ACP facts of a built-in agent. Its name, CLI, sign-in and how its Chat runs come from
/// the provider's agent catalog ([`Agent`]); these are what only ACP needs.
#[derive(Debug, Clone)]
pub struct Preset {
    /// The agent's ID in the provider's agent catalog.
    pub id: &'static str,
    pub version_args: &'static [&'static str],
    pub minimum_version: Option<semver::Version>,
    pub env_denylist: &'static [&'static str],
    pub extra_env: &'static [(&'static str, &'static str)],
    pub supports_same_child_load: bool,
    pub can_disable_project_config: bool,
    pub native_sandbox_note: &'static str,
    /// Whether the CLI's sign-in takes the code its page gives on its input.
    pub finish_by_hand: bool,
}

/// The built-in agents, in the provider's catalog order.
pub const PRESETS: &[Preset] = &[
    Preset {
        id: "claude",
        version_args: &["--version"],
        minimum_version: None,
        env_denylist: &["CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CODE_SIMPLE"],
        extra_env: &[],
        supports_same_child_load: true,
        can_disable_project_config: false,
        native_sandbox_note: "Runs Claude Code's native harness through a built-in ACP bridge in the worktree. After launch, Claude Code itself may read repository `.claude/` settings and hooks. ACP client fs/terminal callbacks are disabled (not an OS sandbox).",
        finish_by_hand: true,
    },
    Preset {
        id: "codex",
        version_args: &["--version"],
        minimum_version: None,
        env_denylist: &[],
        extra_env: &[],
        supports_same_child_load: true,
        can_disable_project_config: false,
        native_sandbox_note: "Runs Codex's native harness through a built-in ACP bridge in the worktree; native sandbox/approval modes are exposed via `configOptions`. ACP client fs/terminal callbacks are disabled (not an OS sandbox).",
        finish_by_hand: false,
    },
    Preset {
        id: "antigravity",
        version_args: &["--version"],
        minimum_version: Some(ANTIGRAVITY_MINIMUM),
        env_denylist: ANTIGRAVITY_ALTERNATE_AUTH,
        extra_env: &[("AGY_CLI_DISABLE_AUTO_UPDATE", "true")],
        supports_same_child_load: true,
        can_disable_project_config: true,
        native_sandbox_note: "Runs natively in the worktree via `agy acp`; ACP client fs/terminal callbacks are disabled (not an OS sandbox).",
        finish_by_hand: true,
    },
    Preset {
        id: "opencode",
        version_args: &["--version"],
        minimum_version: None,
        env_denylist: &[],
        extra_env: &[],
        supports_same_child_load: true,
        can_disable_project_config: false,
        native_sandbox_note: "Runs OpenCode natively via ACP in the worktree. After launch, OpenCode itself may read `opencode.json` in the worktree. ACP client fs/terminal callbacks are disabled (not an OS sandbox).",
        finish_by_hand: false,
    },
    Preset {
        id: "copilot",
        version_args: &["--version"],
        minimum_version: None,
        env_denylist: &[],
        extra_env: &[],
        supports_same_child_load: true,
        can_disable_project_config: false,
        native_sandbox_note: "Runs GitHub Copilot CLI natively via ACP in the worktree. ACP client fs/terminal callbacks are disabled (not an OS sandbox).",
        finish_by_hand: false,
    },
    Preset {
        id: "cursor",
        version_args: &["--version"],
        minimum_version: None,
        env_denylist: &[],
        extra_env: &[],
        supports_same_child_load: true,
        can_disable_project_config: false,
        native_sandbox_note: "Runs Cursor Agent natively via ACP in the worktree. ACP client fs/terminal callbacks are disabled (not an OS sandbox).",
        finish_by_hand: false,
    },
    Preset {
        id: "goose",
        version_args: &["--version"],
        minimum_version: None,
        env_denylist: &[],
        extra_env: &[],
        supports_same_child_load: true,
        can_disable_project_config: false,
        native_sandbox_note: "Runs Goose natively via ACP in the worktree. ACP client fs/terminal callbacks are disabled (not an OS sandbox).",
        finish_by_hand: false,
    },
    Preset {
        id: "pi",
        version_args: &["--version"],
        minimum_version: None,
        env_denylist: &[],
        extra_env: &[],
        supports_same_child_load: true,
        can_disable_project_config: false,
        native_sandbox_note: "Runs pi through a built-in ACP bridge in the worktree. ACP client fs/terminal callbacks are disabled (not an OS sandbox).",
        finish_by_hand: false,
    },
];

impl Preset {
    /// The provider's catalog entry of this agent.
    pub fn agent(&self) -> &'static Agent {
        agents::agent(self.id).expect("every preset is an agent of the provider's catalog")
    }

    /// The agent's own CLI, also when bridged by artifactize.
    pub fn program(&self) -> &'static str {
        self.agent().program
    }

    pub fn args(&self) -> &'static [&'static str] {
        match self.agent().chat {
            Chat::Native { args } => args,
            Chat::Bundled => crate::native::Kind::preset(self.id)
                .expect("every bundled preset has a driver")
                .args(),
        }
    }

    /// How a person signs in to the agent's CLI, as words.
    pub fn login_action(&self) -> String {
        let agent = self.agent();
        match agent.sign_in {
            SignIn::Commands { login, .. } | SignIn::Acp { login } => {
                std::iter::once(agent.program)
                    .chain(login.iter().copied())
                    .collect::<Vec<_>>()
                    .join(" ")
            }
            SignIn::Terminal { command } => command.to_owned(),
        }
    }

    /// How to install the agent's CLI.
    pub fn install_hint(&self) -> String {
        let agent = self.agent();
        format!(
            "Install {} (`{}`): {}",
            agent.kept_by, agent.program, agent.install_url
        )
    }
}

/// The built-in agent with this ID, or with an earlier name of it.
pub fn preset_by_id(id: &str) -> Option<&'static Preset> {
    let id = agents::agent(id)?.id;
    PRESETS.iter().find(|preset| preset.id == id)
}

/// Whether `id` names a built-in agent or its Chat adapter, under any name it had: no custom
/// or Registry agent can take it.
pub fn is_builtin_preset(id: &str) -> bool {
    // pi-acp was a reserved Registry ID, but never a built-in session target.
    preset_by_id(id).is_some() || id == "pi-acp"
}

/// Whether `name` matches a built-in ACP preset or a saved machine-local ACP agent.
pub fn is_acp_agent(name: &str, state: &State, repo: Option<&Path>) -> bool {
    if is_builtin_preset(name) {
        return true;
    }
    list_custom(state, repo)
        .map(|agents| agents.iter().any(|agent| agent.id.as_str() == name))
        .unwrap_or(false)
}

/// Distribution kind for an official ACP Registry entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DistributionKind {
    Binary,
    Archive,
    Npx,
    Uvx,
}

/// Complete resolved specification bound to user consent before installing from the ACP Registry.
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

/// One discovered entry from the official ACP Registry (discovery-only; never auto-executed).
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

/// Tier of an ACP agent in the catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentTier {
    Preset,
    Registry,
    Custom,
}

/// A machine-local custom or Registry-installed ACP agent.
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
    /// Secret environment variable names; their values are stored separately.
    #[serde(default)]
    pub secret_env_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry: Option<RegistryInstallSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Expected bytes of a direct native entrypoint, not the checksum of an opaque wrapper.
    pub entrypoint_sha256: Option<String>,
}

/// A separately stored secret environment value redacted in `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecretEnvValue(String);

impl SecretEnvValue {
    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw.is_empty() || raw.len() > MAX_SECRET_VALUE_BYTES {
            return Err(format!(
                "Secret environment value must be 1–{MAX_SECRET_VALUE_BYTES} bytes."
            ));
        }
        if raw.bytes().any(|byte| byte == 0) {
            return Err("Secret environment value cannot contain NUL bytes.".into());
        }
        Ok(Self(raw.to_owned()))
    }

    /// Access only for launch configuration and redaction, never for display.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SecretEnvValue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SecretEnvValue(…)")
    }
}

/// Unified descriptor of any ACP agent (preset, Registry-installed, or custom) resolved for launch.
#[derive(Debug, Clone)]
pub struct AgentSpec {
    pub id: AgentId,
    pub name: String,
    pub tier: AgentTier,
    pub program: String,
    pub(crate) entrypoint_sha256: Option<String>,
    pub args: Vec<String>,
    pub version_args: Vec<String>,
    pub minimum_version: Option<semver::Version>,
    pub env_denylist: Vec<String>,
    pub extra_env: BTreeMap<String, String>,
    pub secret_env: BTreeMap<String, SecretEnvValue>,
    pub supports_same_child_load: bool,
    pub native_sandbox_note: String,
    pub can_disable_project_config: bool,
    pub install_hint: String,
    pub login_action: String,
}

impl AgentSpec {
    /// The spec of a built-in agent's Chat, running the same CLI it uses to sign in.
    pub fn from_preset(preset: &Preset) -> Self {
        Self {
            id: preset.id.parse().expect("built-in preset id is valid"),
            name: preset.agent().name.to_owned(),
            tier: AgentTier::Preset,
            program: preset.program().to_owned(),
            entrypoint_sha256: None,
            args: preset.args().iter().map(|arg| (*arg).to_owned()).collect(),
            version_args: preset
                .version_args
                .iter()
                .map(|arg| (*arg).to_owned())
                .collect(),
            minimum_version: preset.minimum_version.clone(),
            env_denylist: preset
                .env_denylist
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            extra_env: preset
                .extra_env
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            secret_env: BTreeMap::new(),
            supports_same_child_load: preset.supports_same_child_load,
            native_sandbox_note: preset.native_sandbox_note.to_owned(),
            can_disable_project_config: preset.can_disable_project_config,
            install_hint: preset.install_hint(),
            login_action: preset.login_action(),
        }
    }

    /// The spec that runs a built-in agent's own CLI, for its sign-in and version: the agent's
    /// environment, with the CLI as its program.
    pub fn of_cli(preset: &Preset) -> Self {
        Self {
            program: preset.agent().program.to_owned(),
            args: Vec::new(),
            ..Self::from_preset(preset)
        }
    }

    /// Build the child environment for probes, sign-in, and workspace sessions.
    /// Relative `PATH` entries and denylisted auth keys are stripped after applying custom and
    /// secret overrides so those overrides cannot reintroduce them.
    pub fn build_env(&self, for_worktree: bool) -> BTreeMap<OsString, OsString> {
        let mut env = platform::environment::for_agent();
        // A custom configuration can explicitly set a provider key below; the default
        // agent does not inherit keys configured for the direct HTTP transport.
        for provider in artifactize_provider::names::HttpProvider::ALL {
            if let Some(variable) = artifactize_provider::auth::providers::key_variable(provider) {
                platform::environment::remove(&mut env, variable);
            }
        }

        for (key, value) in &self.extra_env {
            platform::environment::set(&mut env, key, value);
        }
        for (key, secret) in &self.secret_env {
            platform::environment::set(&mut env, key, secret.expose());
        }
        platform::environment::strip_startup_overrides(&mut env);
        if for_worktree {
            platform::environment::strip_relative_path_entries(&mut env);
        }
        for name in &self.env_denylist {
            platform::environment::remove(&mut env, name);
        }
        env
    }

    /// Do not pass inherited managed credentials to an agent. Explicit overrides were
    /// selected by the owner and are still subject to the denylist in `build_env`.
    pub(crate) fn managed_env(&self, inventory: &Inventory) -> BTreeMap<OsString, OsString> {
        let mut env = self.build_env(true);
        env.retain(|key, value| {
            !inventory.contains(&platform::os_text(value))
                || self
                    .extra_env
                    .keys()
                    .chain(self.secret_env.keys())
                    .any(|explicit| platform::environment::same_name(key, explicit.as_ref()))
        });
        if crate::native::Kind::of(self) == Some(crate::native::Kind::Claude) {
            const STARTUP_RESULTS: &str = "CLAUDE_CODE_STARTUP_FAILURE_RESULTS";
            // Request a structured result instead of stderr alone on known startup failures.
            env.retain(|key, _| !platform::environment::same_name(key, STARTUP_RESULTS.as_ref()));
            env.insert(STARTUP_RESULTS.into(), "1".into());
        }
        env
    }

    /// A digest of the variables this agent is launched with, its secrets included, for the
    /// runtime fingerprint; the values themselves are never kept.
    pub fn environment_digest(&self) -> String {
        let mut text = Vec::new();
        for (key, value) in &self.extra_env {
            text.extend_from_slice(key.as_bytes());
            text.push(0);
            text.extend_from_slice(value.as_bytes());
            text.push(0);
        }
        text.push(1);
        for (key, secret) in &self.secret_env {
            text.extend_from_slice(key.as_bytes());
            text.push(0);
            text.extend_from_slice(secret.expose().as_bytes());
            text.push(0);
        }
        hex_sha256(&text)
    }

    /// All secret values exposed to this agent's environment (saved `secret_env` values PLUS any
    /// inherited credential-bearing environment variables not stripped by `env_denylist`) for
    /// `StreamRedactor` (`ACP-REDACTED`).
    pub(crate) fn known_secrets(&self) -> Vec<String> {
        let mut secrets: Vec<String> = self
            .secret_env
            .values()
            .map(|secret| secret.expose().to_owned())
            .collect();
        for (key, value) in self.build_env(true) {
            let Some(key_str) = platform::os_unicode(&key) else {
                continue;
            };
            if is_sensitive_env_name(key_str)
                && let Some(val_str) = platform::os_unicode(&value)
                && !val_str.is_empty()
                && !secrets.iter().any(|existing| existing == val_str)
            {
                secrets.push(val_str.to_owned());
            }
        }
        secrets
    }
}

fn is_sensitive_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "ANTHROPIC_API_KEY"
            | "OPENAI_API_KEY"
            | "GEMINI_API_KEY"
            | "GOOGLE_API_KEY"
            | "AWS_SECRET_ACCESS_KEY"
            | "AWS_ACCESS_KEY_ID"
            | "AWS_SESSION_TOKEN"
            | "GH_TOKEN"
            | "GITHUB_TOKEN"
    ) || upper.ends_with("_API_KEY")
        || upper.ends_with("_ACCESS_KEY")
        || upper.ends_with("_SECRET_KEY")
        || upper.ends_with("_PRIVATE_KEY")
        || upper.ends_with("_AUTH_KEY")
        || upper.ends_with("_SIGNING_KEY")
        || upper.ends_with("_ENCRYPTION_KEY")
        || upper.ends_with("_TOKEN")
        || upper.ends_with("_SECRET")
        || upper.ends_with("_PASSWORD")
        || upper.ends_with("_PASSWD")
        || upper.ends_with("_CREDENTIAL")
        || upper.ends_with("_CREDENTIALS")
}

/// Summary of an ACP agent in the catalog.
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

/// Result of probing an ACP agent in an empty private tempdir.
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
        /// What the agent accepts in a prompt besides text and links.
        #[serde(default)]
        prompt: crate::PromptCapabilities,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mcp: Option<crate::wire::McpCapabilities>,
    },
    NotSetUp {
        #[serde(with = "crate::platform::path_serde::option")]
        executable: Option<PathBuf>,
        version: Option<String>,
        reason: String,
        login_action: String,
        /// How a Registry or custom agent signs itself in over ACP; a built-in agent signs in
        /// with its own CLI instead.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        auth_methods: Vec<crate::AuthMethod>,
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

impl AgentAvailability {
    /// Update the model catalogue from the ACP session's advertised config options, preserving
    /// per-model effort data already discovered by a probe for the other, non-active models.
    pub fn update_config(&mut self, options: Vec<ConfigOption>) {
        if let Self::Ready {
            models,
            config_options,
            ..
        } = self
        {
            *models = crate::wire::listed_models(&options, models);
            *config_options = options;
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedAgents {
    version: u32,
    #[serde(default)]
    agents: Vec<CustomAgent>,
}

impl Default for SavedAgents {
    fn default() -> Self {
        Self {
            version: AGENTS_SCHEMA_VERSION,
            agents: Vec::new(),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedSecrets {
    #[serde(default)]
    by_agent: BTreeMap<String, BTreeMap<String, SecretEnvValue>>,
}

/// List all saved custom and Registry-installed ACP agents.
pub fn list_custom(state: &State, repo: Option<&Path>) -> Result<Vec<CustomAgent>, String> {
    let storage = Storage::inspect(state, repo, Tokens::Agents)?;
    Ok(storage
        .read::<SavedAgents>(AGENTS_FILE)?
        .unwrap_or_default()
        .agents)
}

/// List the full 3-tier catalog (built-in presets + Registry-installed + custom agents).
pub fn list_catalog(state: &State, repo: Option<&Path>) -> Result<Vec<CatalogEntry>, String> {
    let mut entries: Vec<CatalogEntry> = PRESETS
        .iter()
        .map(|preset| {
            let spec = AgentSpec::from_preset(preset);
            CatalogEntry {
                id: spec.id,
                name: spec.name,
                tier: AgentTier::Preset,
                command: spec.program,
                args: spec.args,
                env: BTreeMap::new(),
                secret_env_keys: Vec::new(),
                can_disable_project_config: preset.can_disable_project_config,
                native_sandbox_note: preset.native_sandbox_note.to_owned(),
                login_action: spec.login_action,
                install_hint: spec.install_hint,
                supports_update: preset.agent().update.is_some(),
                registry: None,
            }
        })
        .collect();
    for custom in list_custom(state, repo)? {
        let tier = if custom.registry.is_some() {
            AgentTier::Registry
        } else {
            AgentTier::Custom
        };
        entries.push(CatalogEntry {
            id: custom.id,
            name: custom.name,
            tier,
            command: custom.command,
            args: custom.args,
            env: custom.env,
            secret_env_keys: custom.secret_env_keys,
            can_disable_project_config: false,
            native_sandbox_note: "Custom ACP agent running natively in the worktree. ACP client fs/terminal callbacks are disabled (not an OS sandbox).".into(),
            login_action: String::new(),
            install_hint: String::new(),
            supports_update: false,
            registry: custom.registry,
        });
    }
    Ok(entries)
}

/// Resolve an `AgentId` to its launch configuration, including any separately stored secrets.
pub fn resolve_spec(
    agent_id: &AgentId,
    state: &State,
    repo: Option<&Path>,
) -> Result<AgentSpec, String> {
    let sources = Sources::discover(repo).map_err(|error| error.to_string())?;
    resolve_spec_with_sources(agent_id, state, repo, &sources).map_err(|error| error.to_string())
}

pub(crate) fn resolve_spec_with_sources(
    agent_id: &AgentId,
    state: &State,
    repo: Option<&Path>,
    sources: &Sources,
) -> Result<AgentSpec, LaunchError> {
    if let Some(preset) = preset_by_id(agent_id.as_str()) {
        return Ok(AgentSpec::from_preset(preset));
    }
    let storage = Storage::inspect_launch(state, repo, sources, Tokens::Agents)?;
    let custom = storage
        .read::<SavedAgents>(AGENTS_FILE)?
        .unwrap_or_default()
        .agents
        .into_iter()
        .find(|agent| &agent.id == agent_id)
        .ok_or_else(|| format!("No ACP agent named {agent_id:?} is configured."))?;
    let secret_env = storage
        .read::<SavedSecrets>(SECRETS_FILE)?
        .unwrap_or_default()
        .by_agent
        .remove(agent_id.as_str())
        .unwrap_or_default();
    let tier = if custom.registry.is_some() {
        AgentTier::Registry
    } else {
        AgentTier::Custom
    };
    Ok(AgentSpec {
        id: custom.id,
        name: custom.name,
        tier,
        program: custom.command,
        entrypoint_sha256: custom.entrypoint_sha256,
        args: custom.args,
        version_args: vec!["--version".into()],
        minimum_version: None,
        env_denylist: Vec::new(),
        extra_env: custom.env,
        secret_env,
        supports_same_child_load: true,
        native_sandbox_note: "Custom ACP agent running natively in the worktree. ACP client fs/terminal callbacks are disabled (not an OS sandbox).".into(),
        can_disable_project_config: false,
        install_hint: String::new(),
        login_action: String::new(),
    })
}

/// Save or update a machine-local custom ACP agent and its optional secret env values.
pub async fn save_custom_agent(
    state: &State,
    repo: Option<&Path>,
    mut agent: CustomAgent,
    set_secrets: BTreeMap<String, SecretEnvValue>,
    remove_secret_keys: &[String],
) -> Result<CustomAgent, String> {
    if is_builtin_preset(agent.id.as_str()) {
        return Err(format!(
            "{} is a built-in agent and cannot be shadowed by a custom agent.",
            agent.id
        ));
    }
    if agent.name.trim().is_empty() {
        return Err("Custom ACP agent display name cannot be empty.".into());
    }
    if agent.command.trim().is_empty() {
        return Err("Custom ACP agent command cannot be empty.".into());
    }
    if let Some(digest) = &agent.entrypoint_sha256
        && (digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return Err("The direct ACP executable pin must be a SHA-256 digest.".into());
    }
    let secrets_storage = Storage::new(state, repo, Tokens::Secrets)?;
    let _secrets_lock = secrets_storage.lock(SECRETS_LOCK).await?;
    let mut secrets: SavedSecrets = secrets_storage.read(SECRETS_FILE)?.unwrap_or_default();
    let agent_secrets = secrets
        .by_agent
        .entry(agent.id.as_str().to_owned())
        .or_default();
    for key in remove_secret_keys {
        agent_secrets.remove(key);
    }
    for (key, value) in set_secrets {
        agent_secrets.insert(key, value);
    }
    agent.secret_env_keys = agent_secrets.keys().cloned().collect();
    secrets_storage.save(SECRETS_FILE, &secrets)?;

    let agents_storage = Storage::new(state, repo, Tokens::Agents)?;
    let _agents_lock = agents_storage.lock(AGENTS_LOCK).await?;
    let mut saved: SavedAgents = agents_storage.read(AGENTS_FILE)?.unwrap_or_default();
    saved.agents.retain(|existing| existing.id != agent.id);
    saved.agents.push(agent.clone());
    agents_storage.save(AGENTS_FILE, &saved)?;
    invalidate_probe_cache(&agent.id);
    Ok(agent)
}

/// Remove a custom or Registry-installed ACP agent and its stored secrets.
pub async fn remove_custom_agent(
    state: &State,
    repo: Option<&Path>,
    id: &AgentId,
) -> Result<bool, String> {
    if is_builtin_preset(id.as_str()) {
        return Err(format!("{id} is a built-in agent and cannot be removed."));
    }
    let agents_storage = Storage::new(state, repo, Tokens::Agents)?;
    let _agents_lock = agents_storage.lock(AGENTS_LOCK).await?;
    let mut saved: SavedAgents = agents_storage.read(AGENTS_FILE)?.unwrap_or_default();
    let before = saved.agents.len();
    saved.agents.retain(|existing| &existing.id != id);
    let removed = saved.agents.len() != before;
    if removed {
        agents_storage.save(AGENTS_FILE, &saved)?;
    }

    let secrets_storage = Storage::new(state, repo, Tokens::Secrets)?;
    let _secrets_lock = secrets_storage.lock(SECRETS_LOCK).await?;
    let mut secrets: SavedSecrets = secrets_storage.read(SECRETS_FILE)?.unwrap_or_default();
    if secrets.by_agent.remove(id.as_str()).is_some() {
        secrets_storage.save(SECRETS_FILE, &secrets)?;
    }
    invalidate_probe_cache(id);
    Ok(removed)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ProbeCacheKey {
    agent_id: AgentId,
    worktree: Option<PathBuf>,
    resolved_executable: PathBuf,
    args_hash: String,
    environment: String,
    mtime_secs: Option<u64>,
    auth_generation: u64,
}

struct CachedProbe {
    recorded_at: Instant,
    availability: AgentAvailability,
}

fn probe_cache() -> &'static Mutex<BTreeMap<ProbeCacheKey, CachedProbe>> {
    static CACHE: OnceLock<Mutex<BTreeMap<ProbeCacheKey, CachedProbe>>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

pub fn invalidate_probe_cache(agent_id: &AgentId) {
    if let Ok(mut cache) = probe_cache().lock() {
        cache.retain(|key, _| &key.agent_id != agent_id);
    }
}

/// Probe an ACP agent strictly inside an empty private tempdir (never `cwd = worktree`),
/// returning availability, models, and live `configOptions` without triggering interactive auth.
pub async fn probe_agent(
    agent_id: &AgentId,
    state: &State,
    repo: Option<&Path>,
    force_refresh: bool,
) -> AgentAvailability {
    // Git output, inventory and custom-agent files can all block. The daemon must be
    // free to admit concurrent children and service Create while probes are pending.
    let agent = agent_id.clone();
    let state = state.clone();
    let workspace = repo.map(Path::to_owned);
    let validated = crate::task::blocking(move || {
        let repo = workspace.as_deref();
        let sources = Sources::discover(repo)?;
        let inventory = state.launch_inventory(&sources)?;
        let spec = resolve_spec_with_sources(&agent, &state, repo, &sources)
            .map_err(|error| error.redacted(&inventory.stream()))?;
        Ok::<_, LaunchError>((spec, inventory))
    })
    .await
    .map_err(LaunchError::from)
    .and_then(std::convert::identity);
    let (spec, inventory) = match validated {
        Ok(launch) => launch,
        Err(error) => {
            return AgentAvailability::Failed {
                executable: None,
                version: None,
                error: error.to_string(),
            };
        }
    };
    probe_spec(&spec, repo, force_refresh, &inventory).await
}

/// Probe `spec` as `probe_agent` does. Launch sources in the workspace or its repository are
/// refused before anything runs (`ACP-CONFIG-SOURCES`).
pub async fn probe_spec(
    spec: &AgentSpec,
    worktree: Option<&Path>,
    force_refresh: bool,
    inventory: &Inventory,
) -> AgentAvailability {
    let redactor = inventory.stream_with(spec.known_secrets());
    scrub_availability(
        probe_unredacted(spec, worktree, force_refresh, inventory).await,
        &redactor,
    )
}

async fn probe_unredacted(
    spec: &AgentSpec,
    worktree: Option<&Path>,
    force_refresh: bool,
    inventory: &Inventory,
) -> AgentAvailability {
    let lookup = {
        let spec = spec.clone();
        let worktree = worktree.map(Path::to_owned);
        let inventory = inventory.clone();
        crate::task::blocking(move || {
            probe_lookup(&spec, worktree.as_deref(), force_refresh, &inventory)
        })
        .await
    };
    let cache_key = match lookup {
        Ok(ProbeLookup::Live(key)) => key,
        Ok(ProbeLookup::Known(result)) => return result,
        Err(error) => {
            return AgentAvailability::Failed {
                executable: None,
                version: None,
                error: error.to_string(),
            };
        }
    };
    let redactor = inventory.stream_with(spec.known_secrets());
    let availability = scrub_availability(
        run_live_probe(spec, &cache_key.resolved_executable, worktree, inventory).await,
        &redactor,
    );
    if let Ok(mut cache) = probe_cache().lock() {
        cache.insert(
            cache_key,
            CachedProbe {
                recorded_at: Instant::now(),
                availability: availability.clone(),
            },
        );
    }
    availability
}

enum ProbeLookup {
    Known(AgentAvailability),
    Live(ProbeCacheKey),
}

// Keep the entire lookup on a blocking worker, including the registry-backed PATH walk
// for missing programs and the private directory's cleanup on every early return.
fn probe_lookup(
    spec: &AgentSpec,
    worktree: Option<&Path>,
    force_refresh: bool,
    inventory: &Inventory,
) -> ProbeLookup {
    let probe_dir = match crate::workspace::isolated_probe("artifactize-acp-probe-", worktree) {
        Ok(dir) => dir,
        Err(error) => {
            return ProbeLookup::Known(AgentAvailability::Failed {
                executable: None,
                version: None,
                error: format!("Cannot create ACP probe directory: {error}."),
            });
        }
    };
    let env = spec.managed_env(inventory);
    let declared = match resolve_program(&spec.program, probe_dir.path(), &env) {
        Ok(path) => path,
        Err(_) => {
            return ProbeLookup::Known(AgentAvailability::Missing {
                reason: if spec.install_hint.is_empty() {
                    format!("Executable {:?} is not on PATH.", spec.program)
                } else {
                    format!(
                        "{} (`{}`) is not on PATH. {}",
                        spec.name, spec.program, spec.install_hint
                    )
                },
            });
        }
    };
    let resolved = match Sources::discover(worktree)
        .map_err(LaunchError::from)
        .and_then(|sources| sources.resolve(&declared))
    {
        Ok(path) => path,
        Err(error) => {
            return ProbeLookup::Known(AgentAvailability::Failed {
                executable: Some(declared),
                version: None,
                error: error.to_string(),
            });
        }
    };
    let mtime_secs = std::fs::metadata(&resolved)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|modified| modified.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs());
    let cache_key = ProbeCacheKey {
        agent_id: spec.id.clone(),
        worktree: worktree.map(Path::to_owned),
        resolved_executable: resolved,
        args_hash: trust::hash_args(&spec.args),
        environment: spec.environment_digest(),
        mtime_secs,
        auth_generation: auth_generation(),
    };
    if !force_refresh
        && let Ok(cache) = probe_cache().lock()
        && let Some(entry) = cache.get(&cache_key)
        && entry.recorded_at.elapsed() < PROBE_CACHE_TTL
    {
        return ProbeLookup::Known(entry.availability.clone());
    }

    ProbeLookup::Live(cache_key)
}

fn scrub_availability(
    value: AgentAvailability,
    redactor: &crate::redactor::StreamRedactor,
) -> AgentAvailability {
    let text = |input: String| {
        crate::wire::bound_text(
            &redactor.redact_all(&input),
            crate::wire::PERMISSION_DETAIL_BYTES,
        )
        .0
    };
    let path = |input: PathBuf| {
        let shown = platform::path_text(&input);
        (redactor.redact_all(&shown) == shown).then_some(input)
    };
    match value {
        AgentAvailability::Ready {
            executable,
            version,
            models,
            config_options,
            prompt,
            mcp,
        } => {
            let Some(executable) = path(executable) else {
                return AgentAvailability::Failed {
                    executable: None,
                    version: None,
                    error: "The agent path contained unsafe text.".into(),
                };
            };
            AgentAvailability::Ready {
                executable,
                version: version.map(text),
                models: models
                    .into_iter()
                    .filter(|model| redactor.redact_all(model.slug.as_str()) == model.slug.as_str())
                    .map(|model| ListedModel {
                        display_name: text(model.display_name),
                        efforts: model.efforts.into_iter().map(text).collect(),
                        default_effort: model.default_effort.map(text),
                        ..model
                    })
                    .collect(),
                config_options: super::transport::redact_options(&config_options, redactor),
                prompt,
                mcp,
            }
        }
        AgentAvailability::NotSetUp {
            executable,
            version,
            reason,
            login_action,
            auth_methods,
        } => AgentAvailability::NotSetUp {
            executable: executable.and_then(path),
            version: version.map(text),
            reason: text(reason),
            login_action: text(login_action),
            auth_methods: auth_methods
                .into_iter()
                .filter(|method| text(method.id.clone()) == method.id)
                .map(|method| crate::AuthMethod {
                    name: text(method.name),
                    description: method.description.map(text),
                    ..method
                })
                .collect(),
        },
        AgentAvailability::Missing { reason } => AgentAvailability::Missing {
            reason: text(reason),
        },
        AgentAvailability::TooOld {
            executable,
            version,
            required_version,
            reason,
        } => match path(executable) {
            Some(executable) => AgentAvailability::TooOld {
                executable,
                version: text(version),
                required_version: text(required_version),
                reason: text(reason),
            },
            None => AgentAvailability::Failed {
                executable: None,
                version: None,
                error: text(reason),
            },
        },
        AgentAvailability::Failed {
            executable,
            version,
            error,
        } => AgentAvailability::Failed {
            executable: executable.and_then(path),
            version: version.map(text),
            error: text(error),
        },
    }
}

/// The arguments an isolated probe or ACP sign-out starts `spec` with: Antigravity leaves its
/// default customizations out of the empty directory.
fn probe_args(spec: &AgentSpec) -> Vec<String> {
    let mut args = spec.args.clone();
    if spec.tier == AgentTier::Preset && spec.id.as_str() == "antigravity" {
        args.push("--sandbox".into());
        args.push("--include-default-customizations=false".into());
    }
    args
}

/// Sign out an ACP agent cleanly via its ACP `logout` method inside an isolated empty private
/// tempdir outside any Git checkout.
pub(crate) async fn logout_spec(
    spec: &AgentSpec,
    repo: Option<&Path>,
    inventory: &Inventory,
) -> Result<(), String> {
    let probe_dir = crate::workspace::isolated_probe("artifactize-acp-logout-", repo)
        .map_err(|error| format!("Cannot create {} logout directory: {error}.", spec.name))?;
    let args = probe_args(spec);
    let redactor = inventory.stream_with(spec.known_secrets());
    let (mut child, mut conn) = process::spawn_isolated_acp(
        spec,
        Arguments::Launch(&args),
        &probe_dir,
        repo,
        &spec.build_env(true),
        redactor.clone(),
    )
    .await
    .map_err(|error| redactor.redact_all(&format!("Cannot start {}: {error}.", spec.name)))?;
    let mut stderr = child.stderr().take().expect("logout stderr piped");
    let stderr_task = tokio::spawn(async move { read_bounded_stderr(&mut stderr).await });
    let result = tokio::time::timeout(PROBE_TIMEOUT, conn.logout())
        .await
        .unwrap_or_else(|_| {
            Err(Problem::Failed(format!(
                "{} did not answer ACP logout in time.",
                spec.name
            )))
        });
    drop(conn);
    let _ = process::terminate(&mut child).await;
    let _ = child.cleanup().await;
    let stderr_bytes = stderr_task.await.expect("ACP stderr reader task");
    let stderr_text = platform::output_text(&stderr_bytes);

    bump_auth_generation();
    invalidate_probe_cache(&spec.id);

    match result {
        Ok(()) => Ok(()),
        Err(problem) => {
            let final_problem = if stderr_text.contains(super::wire::AUTH_LINK_MARKER) {
                Problem::SignedOut {
                    agent: spec.name.clone(),
                    hint: spec.install_hint.clone(),
                }
            } else {
                problem
            };
            Err(redactor
                .redact_all(&artifactize_provider::llm::Failure::from(final_problem).message))
        }
    }
}

/// Sign a Registry or custom agent in with one of the ACP methods it advertised, in an empty
/// private directory. The agent keeps its own login; stopping `cancel` stops it.
pub(crate) async fn authenticate_spec(
    spec: &AgentSpec,
    method: &str,
    repo: Option<&Path>,
    inventory: &Inventory,
    cancel: CancellationToken,
) -> Result<(), String> {
    let probe_dir = crate::workspace::isolated_probe("artifactize-acp-sign-in-", repo)
        .map_err(|error| format!("Cannot create {} sign-in directory: {error}.", spec.name))?;
    let args = probe_args(spec);
    let redactor = inventory.stream_with(spec.known_secrets());
    let (mut child, mut conn) = process::spawn_isolated_acp(
        spec,
        Arguments::Launch(&args),
        &probe_dir,
        repo,
        &spec.managed_env(inventory),
        redactor.clone(),
    )
    .await
    .map_err(|error| redactor.redact_all(&format!("Cannot start {}: {error}.", spec.name)))?;
    let mut stderr = child.stderr().take().expect("sign-in stderr piped");
    let stderr_task = tokio::spawn(async move { read_bounded_stderr(&mut stderr).await });
    let result = tokio::select! {
        result = conn.authenticate(method) => result.map_err(|problem| {
            redactor.redact_all(&artifactize_provider::llm::Failure::from(problem).message)
        }),
        () = cancel.cancelled() => Err("Sign-in was cancelled.".to_owned()),
    };
    drop(conn);
    let _ = process::terminate(&mut child).await;
    let _ = child.cleanup().await;
    let _ = stderr_task.await;
    bump_auth_generation();
    invalidate_probe_cache(&spec.id);
    result
}

async fn run_live_probe(
    spec: &AgentSpec,
    executable: &Path,
    worktree: Option<&Path>,
    inventory: &Inventory,
) -> AgentAvailability {
    let redactor = inventory.stream_with(spec.known_secrets());
    let cancel = CancellationToken::new();
    let deadline = tokio::time::Instant::now() + PROBE_TIMEOUT;

    let version_dir = match crate::workspace::isolated_probe("artifactize-acp-version-", worktree) {
        Ok(dir) => dir,
        Err(error) => {
            return AgentAvailability::Failed {
                executable: Some(executable.to_path_buf()),
                version: None,
                error: format!("Cannot create ACP version probe directory: {error}."),
            };
        }
    };
    let version = probe_version(
        spec,
        worktree,
        version_dir.path(),
        deadline,
        &cancel,
        inventory,
    )
    .await;
    drop(version_dir);
    let detected_version = match version {
        Ok(version) => version,
        Err(error) if spec.minimum_version.is_some() => {
            return AgentAvailability::Failed {
                executable: Some(executable.to_path_buf()),
                version: None,
                error: redactor.redact_all(&format!(
                    "Cannot read the {} CLI version: {error}",
                    spec.name
                )),
            };
        }
        Err(_) => None,
    };
    if let Some(minimum) = &spec.minimum_version {
        match detected_version
            .as_deref()
            .filter(|version| semver::Version::parse(version).is_ok())
        {
            None => {
                return AgentAvailability::Failed {
                    executable: Some(executable.to_path_buf()),
                    version: None,
                    error: format!(
                        "Cannot read the {} CLI version; requires {minimum} or newer.",
                        spec.name
                    ),
                };
            }
            Some(found)
                if semver::Version::parse(found).is_ok_and(|version| version < *minimum) =>
            {
                return AgentAvailability::TooOld {
                    executable: executable.to_path_buf(),
                    version: found.to_owned(),
                    required_version: minimum.to_string(),
                    reason: format!(
                        "{} {found} is too old; update to {minimum} or newer.",
                        spec.name
                    ),
                };
            }
            Some(_) => {}
        }
    }

    if crate::native::Kind::of(spec).is_some()
        && let Some(preset) = preset_by_id(spec.id.as_str())
        && let SignIn::Commands { status, .. } = preset.agent().sign_in
    {
        match crate::sign_in::command_status(preset, status, worktree, inventory).await {
            crate::sign_in::State::SignedIn { .. } => {}
            crate::sign_in::State::SignedOut => {
                return AgentAvailability::NotSetUp {
                    executable: Some(executable.to_owned()),
                    version: detected_version,
                    reason: format!("Sign in to {}.", spec.name),
                    login_action: spec.login_action.clone(),
                    auth_methods: Vec::new(),
                };
            }
            crate::sign_in::State::Failed { error } => {
                return AgentAvailability::Failed {
                    executable: Some(executable.to_owned()),
                    version: detected_version,
                    error,
                };
            }
            _ => unreachable!("CLI status only reports signed in, signed out or an error"),
        }
    }

    let probe_dir = match crate::workspace::isolated_probe("artifactize-acp-models-", worktree) {
        Ok(dir) => dir,
        Err(error) => {
            return AgentAvailability::Failed {
                executable: Some(executable.to_path_buf()),
                version: detected_version,
                error: format!("Cannot create ACP model probe directory: {error}."),
            };
        }
    };

    let args = probe_args(spec);
    let (mut child, mut conn) = match process::spawn_isolated_acp(
        spec,
        Arguments::Launch(&args),
        &probe_dir,
        worktree,
        &spec.managed_env(inventory),
        redactor.clone(),
    )
    .await
    {
        Ok(child) => child,
        Err(error) => {
            return AgentAvailability::Failed {
                executable: Some(executable.to_path_buf()),
                version: detected_version,
                error: format!("Cannot start {}: {error}.", spec.name),
            };
        }
    };
    let mut stderr = child.stderr().take().expect("probe stderr piped");
    let stderr_task = tokio::spawn(async move { read_bounded_stderr(&mut stderr).await });
    let result = tokio::time::timeout(PROBE_TIMEOUT, conn.inspect_models())
        .await
        .unwrap_or_else(|_| {
            Err(Problem::Failed(format!(
                "{} did not answer the ACP probe in time.",
                spec.name
            )))
        });
    // A built-in agent signs in with its own CLI, never through ACP (J-SET-SIGN-IN).
    let auth_methods = if spec.tier == AgentTier::Preset {
        Vec::new()
    } else {
        conn.auth_methods()
    };
    let mcp = conn.mcp_capabilities();
    drop(conn);
    let _ = process::terminate(&mut child).await;
    let _ = child.cleanup().await;
    let stderr_bytes = stderr_task.await.expect("ACP stderr reader task");
    let stderr_text = platform::output_text(&stderr_bytes);

    let version_str = detected_version;
    match result {
        // Return agent-advertised models and options only after redaction.
        Ok((models, config_options, prompt)) => AgentAvailability::Ready {
            executable: executable.to_path_buf(),
            version: version_str,
            models,
            config_options,
            prompt,
            mcp,
        },
        Err(problem) => {
            let classified = if stderr_text.contains(super::wire::AUTH_LINK_MARKER) {
                Problem::SignedOut {
                    agent: spec.name.clone(),
                    hint: spec.install_hint.clone(),
                }
            } else if matches!(problem, Problem::Failed(_)) {
                Problem::classify_text(&spec.name, &spec.install_hint, &stderr_text)
                    .unwrap_or(problem)
            } else {
                problem
            };
            let failure = artifactize_provider::llm::Failure::from(classified);
            if failure.code == artifactize_provider::llm::Code::Authentication {
                AgentAvailability::NotSetUp {
                    executable: Some(executable.to_path_buf()),
                    version: version_str,
                    reason: format!("Sign in to {}.", spec.name),
                    login_action: spec.login_action.clone(),
                    auth_methods,
                }
            } else {
                AgentAvailability::Failed {
                    executable: Some(executable.to_path_buf()),
                    version: version_str,
                    error: redactor.redact_all(&failure.message),
                }
            }
        }
    }
}

/// Maximum stderr bytes retained from a short-lived ACP probe or logout child (`ACP-REDACTED`).
pub(crate) const PROBE_STDERR_LIMIT: usize = 64 * 1024;
/// Drain stderr in small chunks so a noisy child cannot add a large transient allocation.
const PROBE_STDERR_CHUNK: usize = 4 * 1024;
/// Pinned package downloads and optional native builds may take longer than a probe.
const PACKAGE_INSTALL_TIMEOUT: Duration = Duration::from_secs(120);
/// Creating the isolated venv is local except when uv needs the selected interpreter.
const VENV_CREATE_TIMEOUT: Duration = Duration::from_secs(60);

pub(crate) async fn read_bounded_stderr(stderr: &mut tokio::process::ChildStderr) -> Vec<u8> {
    use tokio::io::AsyncReadExt;
    let mut kept = Vec::new();
    let mut buf = [0u8; PROBE_STDERR_CHUNK];
    while let Ok(count) = stderr.read(&mut buf).await {
        if count == 0 {
            break;
        }
        kept.extend_from_slice(&buf[..count]);
        if kept.len() > PROBE_STDERR_LIMIT {
            kept.drain(..kept.len() - PROBE_STDERR_LIMIT);
        }
    }
    kept
}

async fn probe_version(
    spec: &AgentSpec,
    worktree: Option<&Path>,
    probe_dir: &Path,
    deadline: tokio::time::Instant,
    cancel: &CancellationToken,
    inventory: &Inventory,
) -> io::Result<Option<String>> {
    if spec.version_args.is_empty() {
        return Ok(None);
    }
    let output = process::run_isolated(
        spec,
        Arguments::Version {
            launch: &spec.args,
            version: &spec.version_args,
        },
        probe_dir,
        worktree,
        &spec.managed_env(inventory),
        deadline
            .saturating_duration_since(tokio::time::Instant::now())
            .min(INITIALIZE_TIMEOUT),
        cancel.clone(),
    )
    .await?;
    if !output.status.success() {
        return Ok(None);
    }
    Ok(catalog_version(
        &spec.id,
        &inventory.scrub(&platform::output_text(&output.stdout)),
    ))
}

/// Keep the version as the CLI spells it. Cursor's dated builds can have leading zeroes
/// (for example, `2026.02.27-e7d2ef6`), which SemVer rejects.
pub(crate) fn catalog_version(agent: &AgentId, text: &str) -> Option<String> {
    text.split_whitespace().find_map(|word| {
        let word = word.strip_prefix('v').unwrap_or(word);
        if semver::Version::parse(word).is_ok() {
            return Some(word.to_owned());
        }
        if agent.as_str() != "cursor" {
            return None;
        }
        let (date, build) = word.split_once('-').unwrap_or((word, ""));
        let mut fields = date.split('.');
        let valid_date = [4, 2, 2].into_iter().all(|length| {
            fields.next().is_some_and(|part| {
                part.len() == length && part.bytes().all(|ch| ch.is_ascii_digit())
            })
        }) && fields.next().is_none();
        let valid_build = build
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-');
        (valid_date && valid_build).then(|| word.to_owned())
    })
}

/// Discover official ACP Registry entries (`latest` is discovery-only; never auto-executed).
/// Built-in agents and their Chat adapters are left out: they are set up from the agent.
pub async fn discover_registry() -> Result<Vec<RegistryEntry>, String> {
    let raw = registry_feed().await?;
    let platform_key = current_platform_key();
    Ok(raw
        .agents
        .into_iter()
        .filter_map(|item| {
            let id = item.id.parse::<AgentId>().ok()?;
            // A built-in agent and its Chat adapter are set up from the agent's own entry.
            if is_builtin_preset(id.as_str()) {
                return None;
            }
            let spec = resolve_registry_spec(&id, &item, platform_key)?;
            Some(RegistryEntry {
                id,
                name: item.name,
                version: item.version,
                description: item.description.unwrap_or_default(),
                spec,
            })
        })
        .collect())
}

async fn registry_feed() -> Result<RawRegistryFeed, String> {
    let url = platform::environment::var_text(REGISTRY_URL_ENV)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_REGISTRY_URL.to_owned());
    let client = reqwest::Client::builder()
        .timeout(REGISTRY_FETCH_TIMEOUT)
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()
        .map_err(|error| format!("Cannot build HTTP client for ACP Registry: {error}."))?;
    let mut response = client
        .get(&url)
        .send()
        .await
        .map_err(|error| format!("Cannot fetch ACP Registry: {}.", error.without_url()))?;
    if !response.status().is_success() {
        return Err(format!("ACP Registry returned HTTP {}.", response.status()));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("Cannot read ACP Registry: {}.", error.without_url()))?
    {
        if bytes.len().saturating_add(chunk.len()) > MAX_REGISTRY_FEED_BYTES {
            return Err("The ACP Registry index is too large.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes)
        .map_err(|error| format!("Cannot parse ACP Registry feed: {error}."))
}

/// Install a pinned ACP Registry entry into a private, agent- and version-specific directory
/// after explicit full-spec consent. Checks native execution constraints, verifies SHA-256, rejects
/// links that escape the installation (apart from a venv's native interpreter), and defaults to `--ignore-scripts` / `--only-binary=:all:`.
pub async fn install_registry_agent(
    state: &State,
    runtimes_root: &Path,
    repo: Option<&Path>,
    spec: RegistryInstallSpec,
) -> Result<CustomAgent, String> {
    if is_builtin_preset(spec.registry_id.as_str()) {
        return Err(format!(
            "{} is a built-in agent or its Chat adapter; set it up from that agent.",
            spec.registry_id
        ));
    }
    let (command, entrypoint_sha256) = install_pinned(state, runtimes_root, repo, &spec).await?;
    let agent = CustomAgent {
        id: spec.registry_id.clone(),
        name: spec.display_name.clone(),
        command,
        args: spec.args.clone(),
        env: spec.env_pairs.clone(),
        secret_env_keys: Vec::new(),
        registry: Some(spec),
        entrypoint_sha256: Some(entrypoint_sha256),
    };
    save_custom_agent(state, repo, agent, BTreeMap::new(), &[]).await
}

/// Install `spec` pinned into its own runtime directory: its entrypoint and that file's SHA-256.
async fn install_pinned(
    state: &State,
    runtimes_root: &Path,
    repo: Option<&Path>,
    spec: &RegistryInstallSpec,
) -> Result<(String, String), String> {
    if let Some(restriction) = platform::runtime_install_restriction() {
        return Err(restriction.into());
    }
    if spec.exact_version.trim().is_empty()
        || spec.exact_version.eq_ignore_ascii_case("latest")
        || !spec
            .exact_version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b'+'))
    {
        return Err(format!(
            "Registry installs require an exact pinned version (got {:?}).",
            spec.exact_version
        ));
    }
    // Native installers and venv launchers need a named final directory, separate
    // from the pinned record store.
    Storage::new(state, repo, Tokens::Agents)?;
    let runtimes_root = Storage::runtime_root(runtimes_root, repo)?;
    let target_dir = runtimes_root
        .join(spec.registry_id.as_str())
        .join(&spec.exact_version);
    platform::create_private_dir_all(&target_dir).map_err(|e| e.to_string())?;

    let entrypoint = match spec.distribution_kind {
        DistributionKind::Binary => install_pinned_binary(spec, &target_dir).await?,
        DistributionKind::Archive => {
            return Err(
                "Archive extraction requires a verified binary or npm/uvx package entrypoint; unpack manually or choose a Binary/Npx/Uvx distribution."
                    .into(),
            );
        }
        DistributionKind::Npx => install_pinned_npm(spec, &target_dir, repo).await?,
        DistributionKind::Uvx => install_pinned_uv(spec, &target_dir, repo).await?,
    };

    let distribution_kind = spec.distribution_kind;
    let (canonical_entry, entrypoint_sha256) = crate::task::blocking(move || {
        let canonical_target = platform::canonicalize(&target_dir).map_err(|e| e.to_string())?;
        verify_runtime_tree(&canonical_target, distribution_kind)?;
        let canonical_entry = platform::canonicalize(&entrypoint).map_err(|e| e.to_string())?;
        if !platform::is_within(&canonical_entry, &canonical_target) {
            return Err(
                "Installed ACP runtime entrypoint escaped its pinned runtime directory.".into(),
            );
        }
        let entrypoint_sha256 = Executable::open(&canonical_entry)
            .map_err(|error| {
                format!(
                    "Cannot read installed ACP entrypoint {}: {error}.",
                    platform::path_text(&canonical_entry)
                )
            })?
            .sha256();
        Ok::<_, String>((canonical_entry, entrypoint_sha256))
    })
    .await
    .map_err(|error| error.to_string())??;

    Ok((platform::path_text(&canonical_entry), entrypoint_sha256))
}

async fn install_pinned_binary(
    spec: &RegistryInstallSpec,
    target_dir: &Path,
) -> Result<PathBuf, String> {
    let url = url::Url::parse(&spec.package_or_url)
        .map_err(|_| format!("Invalid binary URL {:?}.", spec.package_or_url))?;
    if !matches!(url.scheme(), "https" | "http") {
        return Err("Registry binary downloads require an http(s) URL.".into());
    }
    let client = reqwest::Client::builder()
        .timeout(REGISTRY_FETCH_TIMEOUT)
        .build()
        .map_err(|error| format!("Cannot build HTTP client: {error}."))?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|error| format!("Cannot download Registry binary: {error}."))?;
    if !response.status().is_success() {
        return Err(format!(
            "Registry binary download failed with HTTP {}.",
            response.status()
        ));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| format!("Cannot read Registry binary bytes: {error}."))?;
    if bytes.len() > MAX_REGISTRY_ARTIFACT_BYTES {
        return Err("Registry binary exceeds the 256 MiB safety limit.".into());
    }
    let computed = hex_sha256(&bytes);
    match &spec.artifact_sha256 {
        Some(expected) if expected.eq_ignore_ascii_case(&computed) => {}
        Some(expected) => {
            return Err(format!(
                "SHA-256 mismatch for {}: expected {expected}, got {computed}.",
                spec.registry_id
            ));
        }
        None if spec.allow_unsigned_digest => {}
        None => {
            return Err(format!(
                "Unsigned Registry binary blocked by default. Re-confirm install with computed SHA-256 {computed}."
            ));
        }
    }
    let final_path = platform::install_executable(target_dir, spec.registry_id.as_str(), &bytes)
        .map_err(|e| format!("Cannot install {}: {e}.", spec.registry_id))?;
    Ok(final_path)
}

async fn install_pinned_npm(
    spec: &RegistryInstallSpec,
    target_dir: &Path,
    repo: Option<&Path>,
) -> Result<PathBuf, String> {
    let empty_cwd =
        crate::workspace::isolated_probe("acp-npm-", repo).map_err(|e| e.to_string())?;
    let mut args = vec![
        OsString::from("install"),
        OsString::from("--prefix"),
        target_dir.as_os_str().to_owned(),
        OsString::from("--no-audit"),
        OsString::from("--no-fund"),
        OsString::from("--save-exact"),
    ];
    if !spec.build_scripts_allowed {
        args.push(OsString::from("--ignore-scripts"));
    }
    args.push(OsString::from(format!(
        "{}@{}",
        spec.package_or_url, spec.exact_version
    )));
    let command = process::Install {
        tool: process::Installer::Npm,
        args,
        cwd: empty_cwd.path().to_path_buf(),
        workspace: repo.map(Path::to_owned),
        env: platform::environment::installer_env(),
        timeout: PACKAGE_INSTALL_TIMEOUT,
    };
    let output = process::install(command)
        .await
        .map_err(|error| format!("Pinned npm install failed: {error}."))?;
    if !output.status.success() {
        return Err(
            "Pinned npm install failed; check the package, version, and native npm settings."
                .into(),
        );
    }
    let bin_dir = target_dir.join("node_modules").join(".bin");
    if let Ok(resolved) =
        platform::program::resolve(&bin_dir.join(spec.registry_id.as_str()), &bin_dir)
    {
        Ok(resolved)
    } else {
        // Fall back to the first runnable entrypoint in node_modules/.bin via platform lookup.
        let handle = platform::open_directory(&bin_dir).map_err(|e| e.to_string())?;
        let entries = platform::read_dir(&handle).map_err(|e| e.to_string())?;
        let mut found = None;
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            if let Ok(resolved) =
                platform::program::resolve(&bin_dir.join(entry.file_name()), &bin_dir)
            {
                found = Some(resolved);
                break;
            }
        }
        found.ok_or_else(|| {
            "Pinned npm install produced no runnable binary in node_modules/.bin.".into()
        })
    }
}

async fn install_pinned_uv(
    spec: &RegistryInstallSpec,
    target_dir: &Path,
    repo: Option<&Path>,
) -> Result<PathBuf, String> {
    let empty_cwd = crate::workspace::isolated_probe("acp-uv-", repo).map_err(|e| e.to_string())?;
    let venv_dir = target_dir.join("venv");
    let create = process::Install {
        tool: process::Installer::Uv,
        args: vec![
            OsString::from("--no-config"),
            OsString::from("venv"),
            venv_dir.as_os_str().to_owned(),
        ],
        cwd: empty_cwd.path().to_path_buf(),
        workspace: repo.map(Path::to_owned),
        env: platform::environment::installer_env(),
        timeout: VENV_CREATE_TIMEOUT,
    };
    let created = process::install(create)
        .await
        .map_err(|error| format!("Cannot create pinned uv venv: {error}."))?;
    if !created.status.success() {
        return Err("Cannot create pinned uv venv; check the native uv installation.".into());
    }
    let mut args = vec![
        OsString::from("--no-config"),
        OsString::from("pip"),
        OsString::from("install"),
        OsString::from("--link-mode=copy"),
        OsString::from("--python"),
        venv_dir.as_os_str().to_owned(),
    ];
    if !spec.build_scripts_allowed {
        args.push(OsString::from("--only-binary=:all:"));
    }
    args.push(OsString::from(format!(
        "{}=={}",
        spec.package_or_url, spec.exact_version
    )));
    let install = process::Install {
        tool: process::Installer::Uv,
        args,
        cwd: empty_cwd.path().to_path_buf(),
        workspace: repo.map(Path::to_owned),
        env: platform::environment::installer_env(),
        timeout: PACKAGE_INSTALL_TIMEOUT,
    };
    let installed = process::install(install)
        .await
        .map_err(|error| format!("Pinned uv install failed: {error}."))?;
    if !installed.status.success() {
        return Err(
            "Pinned uv install failed; check the package, version, and native uv installation."
                .into(),
        );
    }
    let bin_dir = platform::venv_bin_dir(&venv_dir);
    platform::program::resolve(&bin_dir.join(spec.registry_id.as_str()), &bin_dir).map_err(|_| {
        "Pinned uv install produced no runnable entrypoint in the isolated venv.".into()
    })
}

/// Keep package-manager generated internal entry links, but refuse arbitrary links to
/// external runtimes. A Python venv's generated interpreter is checked and pinned at launch.
fn verify_runtime_tree(root: &Path, kind: DistributionKind) -> Result<(), String> {
    let venv_bin = platform::venv_bin_dir(&root.join("venv"));
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let handle = platform::open_verified_worktree(&dir).map_err(|e| e.to_string())?;
        for entry in platform::read_dir(&handle).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let child = dir.join(entry.file_name());
            match entry.file_type().map_err(|e| e.to_string())? {
                platform::FileKind::Directory => stack.push(child),
                platform::FileKind::File => {}
                platform::FileKind::Symlink
                    if matches!(kind, DistributionKind::Npx | DistributionKind::Uvx) =>
                {
                    let target = platform::canonicalize(&child).map_err(|e| e.to_string())?;
                    let venv_interpreter = matches!(kind, DistributionKind::Uvx)
                        && platform::paths_equal(&dir, &venv_bin)
                        && crate::launcher::is_python(&child)
                        && crate::launcher::is_python(&target)
                        && platform::open_executable(&target)
                            .and_then(|mut file| platform::image::native(&mut file))
                            .unwrap_or(false);
                    if !platform::is_within(&target, root) && !venv_interpreter {
                        return Err(format!(
                            "Refusing a link outside the pinned ACP runtime: {}.",
                            platform::path_text(&child)
                        ));
                    }
                }
                _ => {
                    return Err(format!(
                        "Refusing a link or special file inside the pinned ACP runtime: {}.",
                        platform::path_text(&child)
                    ));
                }
            }
        }
    }
    Ok(())
}

fn hex_sha256(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for &byte in digest.as_slice() {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn current_platform_key() -> &'static str {
    platform::registry_platform()
}

#[derive(Deserialize)]
struct RawRegistryFeed {
    #[serde(default)]
    agents: Vec<RawRegistryAgent>,
}

#[derive(Deserialize)]
struct RawRegistryAgent {
    id: String,
    name: String,
    version: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    distribution: RawDistribution,
}

#[derive(Default, Deserialize)]
struct RawDistribution {
    #[serde(default)]
    binary: BTreeMap<String, RawBinaryTarget>,
    #[serde(default)]
    npx: Option<RawPackageTarget>,
    #[serde(default)]
    uvx: Option<RawPackageTarget>,
}

#[derive(Deserialize)]
struct RawBinaryTarget {
    archive: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    sha256: Option<String>,
}

#[derive(Deserialize)]
struct RawPackageTarget {
    package: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

fn resolve_registry_spec(
    id: &AgentId,
    item: &RawRegistryAgent,
    platform_key: &str,
) -> Option<RegistryInstallSpec> {
    if let Some(bin) = item.distribution.binary.get(platform_key) {
        return Some(RegistryInstallSpec {
            registry_id: id.clone(),
            display_name: item.name.clone(),
            exact_version: item.version.clone(),
            platform: platform_key.to_owned(),
            distribution_kind: if bin.archive.ends_with(".tar.gz")
                || bin.archive.ends_with(".zip")
                || bin.archive.ends_with(".tgz")
            {
                DistributionKind::Archive
            } else {
                DistributionKind::Binary
            },
            package_or_url: bin.archive.clone(),
            args: bin.args.clone(),
            env_pairs: bin.env.clone(),
            build_scripts_allowed: false,
            artifact_sha256: bin.sha256.clone(),
            allow_unsigned_digest: false,
        });
    }
    if let Some(npx) = &item.distribution.npx {
        return Some(RegistryInstallSpec {
            registry_id: id.clone(),
            display_name: item.name.clone(),
            exact_version: item.version.clone(),
            platform: platform_key.to_owned(),
            distribution_kind: DistributionKind::Npx,
            package_or_url: npx.package.clone(),
            args: npx.args.clone(),
            env_pairs: npx.env.clone(),
            build_scripts_allowed: false,
            artifact_sha256: None,
            allow_unsigned_digest: false,
        });
    }
    if let Some(uvx) = &item.distribution.uvx {
        return Some(RegistryInstallSpec {
            registry_id: id.clone(),
            display_name: item.name.clone(),
            exact_version: item.version.clone(),
            platform: platform_key.to_owned(),
            distribution_kind: DistributionKind::Uvx,
            package_or_url: uvx.package.clone(),
            args: uvx.args.clone(),
            env_pairs: uvx.env.clone(),
            build_scripts_allowed: false,
            artifact_sha256: None,
            allow_unsigned_digest: false,
        });
    }
    None
}

/// Read the executable's launcher fingerprint with the chosen state's inventory.
pub fn compute_launcher_fingerprint(
    spec: &AgentSpec,
    worktree: &Path,
    state: &State,
) -> Result<LauncherFingerprint, LaunchError> {
    let sources = Sources::discover(Some(worktree))?;
    let inventory = state.launch_inventory(&sources)?;
    let redactor = inventory.stream_with(spec.known_secrets());
    Launcher::plan(
        spec,
        Arguments::Launch(&spec.args),
        worktree,
        &sources,
        &spec.managed_env(&inventory),
        false,
    )
    .map(|launcher| launcher.fingerprint)
    .map_err(|error| error.redacted(&redactor))
}

#[cfg(test)]
mod tests;
