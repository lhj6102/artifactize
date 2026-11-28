#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::{
    auth,
    config::{Backend, Provider, read_workspace_config},
    llm, release, store, workspace,
};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorReport {
    pub ok: bool,
    #[serde(with = "crate::platform::path_serde")]
    pub state_dir: PathBuf,
    pub checks: Vec<Check>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CheckStatus {
    Pass,
    Warn,
    Fail,
}
impl CheckStatus {
    fn ready(self) -> bool {
        match self {
            Self::Pass | Self::Warn => true,
            Self::Fail => false,
        }
    }
}
impl std::fmt::Display for CheckStatus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Pass => "PASS",
            Self::Warn => "WARN",
            Self::Fail => "FAIL",
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Check {
    pub name: &'static str,
    pub status: CheckStatus,
    pub message: String,
    pub details: Details,
}

/// A readiness check's finite data domains; JSON is produced only by serialization.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum Details {
    None,
    Config {
        artifacts: usize,
        evals: usize,
    },
    State {
        writable: bool,
    },
    Schema {
        schema: Option<u32>,
    },
    UnsupportedSchema {
        schema: u32,
        supported: u32,
    },
    Limits {
        backends: std::collections::BTreeMap<Backend, u32>,
    },
    ApiKey {
        present: bool,
        #[serde(rename = "testEndpoint", skip_serializing_if = "Option::is_none")]
        test_endpoint: Option<llm::TestEndpoint>,
    },
    Providers {
        custom: std::collections::BTreeMap<
            crate::config::CustomBackendName,
            auth::providers::CustomView,
        >,
    },
    NoRemote {
        configured: bool,
    },
    Remote {
        configured: bool,
        url: url::Url,
        share: auth::remote::Share,
        #[serde(rename = "tokenSource")]
        token_source: auth::remote::TokenSource,
    },
    Sessions {
        enabled: bool,
        sessions: usize,
        bytes: u64,
        #[serde(rename = "maxBytes")]
        max_bytes: u64,
        #[serde(rename = "targetBytes")]
        target_bytes: u64,
        #[serde(with = "crate::platform::path_serde")]
        directory: PathBuf,
        #[serde(rename = "stateId")]
        state_id: Option<crate::types::StateId>,
    },
    Release {
        channel: release::Channel,
        running: semver::Version,
        #[serde(skip_serializing_if = "Option::is_none")]
        latest: Option<semver::Version>,
        #[serde(skip_serializing_if = "Option::is_none")]
        update: Option<release::Update>,
    },
    Codex {
        #[serde(flatten)]
        status: auth::codex::Status,
        #[serde(rename = "testEndpoint", skip_serializing_if = "Option::is_none")]
        test_endpoint: Option<llm::TestEndpoint>,
        #[serde(rename = "testAuthEndpoint", skip_serializing_if = "Option::is_none")]
        test_auth_endpoint: Option<llm::TestEndpoint>,
    },
    /// Claude Code's executable on `PATH`, or `null` without one.
    ClaudeAgent {
        #[serde(with = "crate::platform::path_serde::option")]
        program: Option<PathBuf>,
    },
    /// The installed desktop app, or `null` without one.
    Desktop {
        #[serde(with = "crate::platform::path_serde::option")]
        path: Option<PathBuf>,
    },
    /// Offline summary of configured ACP Chat agents found on PATH and saved workspace trust count.
    ChatAgents {
        available: Vec<crate::acp::AgentId>,
        custom: Vec<crate::acp::AgentId>,
        trusted_workspaces: usize,
    },
}

/// Where a person without the desktop app installs it.
const DESKTOP_INSTALL_PAGE: &str = "https://artifactize.dev/#start";

impl DoctorReport {
    fn add(&mut self, name: &'static str, status: CheckStatus, message: &str, details: Details) {
        self.ok &= status.ready();
        self.checks.push(Check {
            name,
            status,
            message: message.into(),
            details,
        });
    }
}

/// Local readiness, and whether a newer release is out. Missing optional backends and an
/// older release are warnings, not failed reviews.
pub async fn doctor(state: Option<&Path>, repo: Option<&Path>) -> Result<DoctorReport, String> {
    let state = store::state_dir(state)?;
    let mut report = DoctorReport {
        ok: true,
        state_dir: state.clone(),
        checks: Vec::new(),
    };
    let config = repo.map(read_workspace_config).transpose();
    if repo.is_some() {
        match &config {
            Ok(Some(config)) => report.add(
                "config",
                CheckStatus::Pass,
                "Folder configuration is valid.",
                Details::Config {
                    artifacts: config.artifacts.len(),
                    evals: config.evals.len(),
                },
            ),
            Err(error) => report.add(
                "config",
                CheckStatus::Fail,
                &error.to_string(),
                Details::None,
            ),
            _ => unreachable!(),
        }
    }
    let writable = (|| {
        let state = workspace::canonical_target(&state)?;
        if let Some(repo) = repo {
            let repo = workspace::canonical_target(repo)?;
            let repo = if repo.is_file() {
                repo.parent().unwrap()
            } else {
                &repo
            };
            workspace::outside_workspace(repo, &state)?;
        } else {
            workspace::outside_artifact_workspaces(&state)?;
        }
        crate::platform::paths::probe_writable(&state)
    })();
    match writable {
        Ok(()) => report.add(
            "state",
            CheckStatus::Pass,
            "State directory is writable or can be created.",
            Details::State { writable: true },
        ),
        Err(error) => report.add(
            "state",
            CheckStatus::Fail,
            &error.to_string(),
            Details::State { writable: false },
        ),
    }
    // Existing-state preflight upgrades supported schemas without creating an absent database.
    let current = store::STATE_SCHEMA_VERSION;
    match store::state_schema(&state) {
        Ok(None) => report.add(
            "schema",
            CheckStatus::Pass,
            "No state database yet.",
            Details::Schema { schema: None },
        ),
        Ok(Some(0)) => report.add(
            "schema",
            CheckStatus::Pass,
            "The state database is not initialized yet.",
            Details::Schema { schema: Some(0) },
        ),
        Ok(Some(found)) if found == current => report.add(
            "schema",
            CheckStatus::Pass,
            &format!("State database schema {current}."),
            Details::Schema {
                schema: Some(current),
            },
        ),
        Ok(Some(found)) => report.add(
            "schema",
            CheckStatus::Fail,
            &store::schema_error(found),
            Details::UnsupportedSchema {
                schema: found,
                supported: current,
            },
        ),
        Err(error) => report.add("schema", CheckStatus::Fail, &error, Details::None),
    }
    match crate::limits::Limits::read(&state) {
        Ok(limits) if limits.backends().is_empty() => report.add(
            "limits",
            CheckStatus::Pass,
            "No backend capacity limits (limits.json).",
            Details::Limits {
                backends: Default::default(),
            },
        ),
        Ok(limits) => report.add(
            "limits",
            CheckStatus::Pass,
            &format!(
                "Backend capacity on this machine: {}.",
                limits
                    .backends()
                    .iter()
                    .map(|(backend, slots)| format!("{backend} {slots}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Details::Limits {
                backends: limits.backends().clone(),
            },
        ),
        Err(error) => report.add("limits", CheckStatus::Fail, &error, Details::None),
    }
    let (status, message, details) = sessions(&state);
    report.add("sessions", status, &message, details);
    let providers = auth::providers::list(Some(&state), repo);
    let keys = match &providers {
        Ok(providers) => providers.keys.clone(),
        Err(_) => Vec::new(),
    };
    for status in keys {
        let backend = status.provider();
        let (name, variable, source) = (backend.as_str(), status.variable(), status.source());
        let present = source != auth::providers::KeySource::Absent;
        let key = match source {
            auth::providers::KeySource::Saved => format!(
                "{variable} is absent; a saved {name} key is present (not validated with the provider)"
            ),
            _ => format!(
                "{variable} is {} (not validated with the provider)",
                if present { "present" } else { "absent" }
            ),
        };
        match llm::test_endpoint(backend.into()) {
            Ok(None) => report.add(
                name,
                if present {
                    CheckStatus::Pass
                } else {
                    CheckStatus::Warn
                },
                &format!("{key}."),
                Details::ApiKey { present, test_endpoint: None },
            ),
            // A test endpoint is never a production setup, so it always warns.
            Ok(Some(endpoint)) => report.add(
                name,
                CheckStatus::Warn,
                &format!(
                    "{key}; {} sends this backend's requests to the local test endpoint {endpoint}.",
                    llm::base_url_variable(backend.into()).unwrap_or_default()
                ),
                Details::ApiKey { present, test_endpoint: Some(endpoint) },
            ),
            Err(error) => report.add(
                name,
                CheckStatus::Fail,
                &error,
                Details::ApiKey {
                    present,
                    test_endpoint: None,
                },
            ),
        }
    }
    match providers {
        // Like Codex: nothing is stored there yet, so the refusal is advice.
        Ok(auth::providers::Providers {
            refused: Some(refusal),
            custom,
            ..
        }) => report.add(
            "providers",
            CheckStatus::Warn,
            &refusal,
            Details::Providers { custom },
        ),
        Ok(providers) if providers.custom.is_empty() => report.add(
            "providers",
            CheckStatus::Pass,
            "No custom providers are set up.",
            Details::Providers {
                custom: providers.custom,
            },
        ),
        Ok(providers) => report.add(
            "providers",
            CheckStatus::Pass,
            &format!(
                "Custom providers on this machine: {}.",
                providers
                    .custom
                    .iter()
                    .map(|(name, custom)| match custom {
                        auth::providers::CustomView::Alias { provider } => {
                            format!("{name} (alias of {provider})")
                        }
                        auth::providers::CustomView::Endpoint { url, .. } => {
                            format!("{name} ({})", url.as_str())
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Details::Providers {
                custom: providers.custom,
            },
        ),
        Err(error) => report.add("providers", CheckStatus::Fail, &error, Details::None),
    }
    let (status, message, details) = codex(&state, repo);
    report.add("codex", status, &message, details);
    // Offline: only where `claude` is; its login and version are checked when a review or a
    // model listing starts it.
    match crate::platform::program::resolve(
        std::path::Path::new(llm::claude_agent::command::PROGRAM),
        &crate::platform::temporary_directory(),
    ) {
        Ok(program) => report.add(
            "claude-agent",
            CheckStatus::Pass,
            &format!(
                "Claude Code is on PATH: {}; it signs in on its own (`claude auth status`).",
                crate::platform::path_text(&program)
            ),
            Details::ClaudeAgent {
                program: Some(program),
            },
        ),
        Err(_) => report.add(
            "claude-agent",
            CheckStatus::Warn,
            "Claude Code (`claude`) is not on PATH; the claude-agent backend needs it, signed in with `claude auth login`.",
            Details::ClaudeAgent { program: None },
        ),
    }
    // Offline: only check which configured ACP Chat agents resolve on PATH; never spawn them.
    match crate::acp::catalog::list_catalog(Some(&state), repo) {
        Ok(entries) => {
            let probe_root = crate::platform::temporary_directory();
            let mut available = Vec::new();
            let mut custom = Vec::new();
            for entry in entries {
                if entry.tier != crate::acp::catalog::AgentTier::Preset {
                    custom.push(entry.id.clone());
                }
                if let Ok(program) = crate::platform::program_path(&entry.command)
                    && crate::platform::program::resolve(&program, &probe_root).is_ok()
                {
                    available.push(entry.id);
                }
            }
            let trusted_workspaces = crate::acp::trust::list_trust(Some(&state), repo)
                .map(|rows| rows.len())
                .unwrap_or(0);
            let message = if available.is_empty() {
                "No ACP Chat agent CLI found on PATH; Chat can still use direct HTTP providers or install an ACP agent via `artifactize chat-agent`.".into()
            } else {
                let names = available
                    .iter()
                    .map(crate::acp::AgentId::as_str)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "ACP Chat agents on PATH: {names} ({trusted_workspaces} trusted workspace scope(s))."
                )
            };
            report.add(
                "chat-agents",
                CheckStatus::Pass,
                &message,
                Details::ChatAgents {
                    available,
                    custom,
                    trusted_workspaces,
                },
            );
        }
        Err(error) => report.add("chat-agents", CheckStatus::Warn, &error, Details::None),
    }
    // Offline: configuration and token storage only; `remote status` checks reachability.
    match auth::remote::remote(Some(&state), repo) {
        Ok(None) => report.add(
            "remote",
            CheckStatus::Pass,
            "No remote review store is configured.",
            Details::NoRemote { configured: false },
        ),
        Ok(Some(remote)) => {
            let details = Details::Remote {
                configured: true,
                url: remote.url().clone(),
                share: remote.share,
                token_source: remote.token_source(),
            };
            if remote.token_source() == auth::remote::TokenSource::None {
                report.add(
                    "remote",
                    CheckStatus::Warn,
                    "No remote token; run `artifactize remote login URL` or set ARTIFACTIZE_REMOTE_TOKEN.",
                    details,
                );
            } else {
                report.add(
                    "remote",
                    CheckStatus::Pass,
                    "Remote review store is configured; `remote status` checks reachability.",
                    details,
                );
            }
        }
        Err(error) => report.add("remote", CheckStatus::Fail, &error, Details::None),
    }
    // The commands work without the app, so a missing app only warns.
    match crate::platform::desktop_app::installed() {
        Some(path) => report.add(
            "desktop",
            CheckStatus::Pass,
            &format!(
                "The desktop app is installed: {}.",
                crate::platform::path_text(&path)
            ),
            Details::Desktop { path: Some(path) },
        ),
        None => report.add(
            "desktop",
            CheckStatus::Warn,
            &format!("The desktop app is not installed; install it from {DESKTOP_INSTALL_PAGE}."),
            Details::Desktop { path: None },
        ),
    }
    let (status, message, details) = release_check(release::check(&state).await);
    report.add("release", status, &message, details);
    Ok(report)
}

/// Whether a newer release is out and how to update to it. Never a hard error: an older
/// copy still works, and a failed lookup is asked again later.
fn release_check(checked: release::Status) -> (CheckStatus, String, Details) {
    use release::{Outcome, Unchecked, Update};
    let release::Status {
        running,
        channel,
        outcome,
    } = checked;
    let (status, message, latest, update) = match outcome {
        Outcome::Unchecked(Unchecked::Store) => (
            CheckStatus::Pass,
            format!("The Microsoft Store keeps artifactize {running} up to date."),
            None,
            None,
        ),
        Outcome::Unchecked(Unchecked::Off) => (
            CheckStatus::Pass,
            format!(
                "{} is set; releases are not looked up.",
                release::OFF_VARIABLE
            ),
            None,
            None,
        ),
        Outcome::Unchecked(Unchecked::Development) => (
            CheckStatus::Pass,
            format!("artifactize {running} is a development build; releases are not looked up."),
            None,
            None,
        ),
        Outcome::Latest(latest) => (
            CheckStatus::Pass,
            format!("artifactize {running} is up to date; the latest release is {latest}."),
            Some(latest),
            None,
        ),
        Outcome::Newer { latest, update } => {
            let how = match &update {
                Update::Command { command } => format!("run `{command}`"),
                Update::Download { url, command: None } => format!("download and install {url}"),
                Update::Download {
                    url,
                    command: Some(command),
                } => format!("download {url}, then run `{command}`"),
                Update::Page { url } => format!("see {url}"),
            };
            (
                CheckStatus::Warn,
                format!("artifactize {latest} is out (this is {running}); to update, {how}."),
                Some(latest),
                Some(update),
            )
        }
        Outcome::Failed(error) => (
            CheckStatus::Warn,
            format!("Cannot look up the latest release: {error}"),
            None,
            None,
        ),
    };
    (
        status,
        message,
        Details::Release {
            channel,
            running,
            latest,
            update,
        },
    )
}

/// The saved Agent conversations: whether new ones are saved, the store's size against its
/// bounds, and the state id their references name.
fn sessions(state: &Path) -> (CheckStatus, String, Details) {
    let bounds = match crate::limits::Limits::read(state) {
        Ok(limits) => limits.agent_sessions(),
        Err(_) => {
            return (
                CheckStatus::Fail,
                "limits.json is invalid; see limits.".into(),
                Details::None,
            );
        }
    };
    let usage = match crate::agent::session::usage(state) {
        Ok(usage) => usage,
        Err(error) => return (CheckStatus::Fail, error, Details::None),
    };
    // A database the schema check refuses has no id to report here.
    let state_id = store::read_state_id(state).ok().flatten();
    // Session storage uses binary mebibytes (2^20 bytes), not decimal megabytes.
    const BYTES_PER_MIB: u64 = 1_048_576;
    let mib = |bytes: u64| format!("{:.1} MiB", bytes as f64 / BYTES_PER_MIB as f64);
    let message = format!(
        "{} Agent session{} take {} of {}; a collection brings them down to {}.{}",
        usage.sessions,
        if usage.sessions == 1 { "" } else { "s" },
        mib(usage.bytes),
        mib(bounds.max_bytes()),
        mib(bounds.target_bytes()),
        if bounds.enabled() {
            ""
        } else {
            " Saving is off (limits.json agentSessions.enabled)."
        }
    );
    let details = Details::Sessions {
        enabled: bounds.enabled(),
        sessions: usage.sessions,
        bytes: usage.bytes,
        max_bytes: bounds.max_bytes(),
        target_bytes: bounds.target_bytes(),
        directory: crate::agent::session::directory(state),
        state_id,
    };
    (CheckStatus::Pass, message, details)
}

/// The Codex sign-in, read offline: no lock, refresh or network, and an auth file is
/// only read.
fn codex(state: &Path, repo: Option<&Path>) -> (CheckStatus, String, Details) {
    let endpoints = llm::test_endpoint(Provider::Codex).and_then(|base| {
        Ok((
            base,
            llm::variable_endpoint(auth::codex::AUTH_URL_VARIABLE)?,
        ))
    });
    let ((base, sign_in), status) = match (endpoints, auth::codex::status(Some(state), repo)) {
        (Err(error), _) | (_, Err(error)) => return (CheckStatus::Fail, error, Details::None),
        (Ok(endpoints), Ok(status)) => (endpoints, status),
    };
    use auth::codex::{FileExpiry, Status, StoredExpiry};
    let (mut level, mut message) = match &status {
        Status::Refused { reason } => (CheckStatus::Warn, reason.clone()),
        Status::Absent => (
            CheckStatus::Warn,
            "No Codex sign-in; run `artifactize login codex` or set ARTIFACTIZE_CODEX_AUTH_FILE."
                .to_owned(),
        ),
        Status::File {
            path,
            expiry: FileExpiry::Usable { .. },
        } => (
            CheckStatus::Pass,
            format!(
                "ARTIFACTIZE_CODEX_AUTH_FILE is read, never refreshed: {}.",
                crate::platform::path_text(path)
            ),
        ),
        Status::File {
            path,
            expiry: FileExpiry::Expired,
        } => (
            CheckStatus::Warn,
            format!(
                "The Codex access token in {} has expired; sign in with Codex again.",
                crate::platform::path_text(path)
            ),
        ),
        Status::Stored {
            expiry: StoredExpiry::Usable { .. },
        } => (
            CheckStatus::Pass,
            "Codex sign-in is present; no provider validation or refresh was attempted.".to_owned(),
        ),
        Status::Stored {
            expiry: StoredExpiry::Expired { .. },
        } => (
            CheckStatus::Pass,
            "Codex sign-in is present; its access token has expired and is refreshed on next use."
                .to_owned(),
        ),
    };
    for (variable, endpoint) in [
        (
            llm::base_url_variable(Provider::Codex).expect("Codex has a test endpoint"),
            &base,
        ),
        (auth::codex::AUTH_URL_VARIABLE, &sign_in),
    ] {
        if let Some(endpoint) = endpoint {
            level = CheckStatus::Warn;
            message.push_str(&format!(
                " {variable} points at the local test endpoint {endpoint}."
            ));
        }
    }
    let details = Details::Codex {
        status,
        test_endpoint: base,
        test_auth_endpoint: sign_in,
    };
    (level, message, details)
}
