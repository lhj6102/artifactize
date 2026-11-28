//! Typed, trust-checked ACP sessions.
use crate::{
    AgentId, ConfigChoice, ConfigOption, Inventory, Problem,
    catalog::{self, AgentSpec},
    platform,
    trust::{self, LauncherFingerprint, TrustRequirement, TrustScope},
    workspace as repository,
};
use artifactize_foundation::platform::{executable::Launch, process};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

use crate::redactor::StreamRedactor;
pub use crate::wire::{
    AUTH_LINK_MARKER, AppliedConfig, Connection, DIFF_BYTES, FINAL_ANSWER_BYTES,
    IncomingPermission, MAX_PENDING_PERMISSIONS, McpEnv, McpServer, OpenedSession,
    PERMISSION_DETAIL_BYTES, PermissionId, PromptFrame, SessionEvent, StopReason,
    TOOL_OUTPUT_BYTES, TURN_DISPLAY_EVENTS, TURN_PERSISTED_BYTES, bound_text,
    reconcile_non_mode_options,
};

/// Pre-checked ACP launch context verified BEFORE a Chat turn is accepted into JSONL.
pub struct VerifiedAcpLaunch {
    state: PathBuf,
    scope: TrustScope,
    spec: AgentSpec,
    fingerprint: LauncherFingerprint,
    runtime_fingerprint: String,
}

impl VerifiedAcpLaunch {
    /// Open both the worktree directory and the resolved executable once without following links,
    /// hash the executable bytes directly from its open handle, and re-verify Workspace Trust and
    /// directory identity immediately before spawning or reusing an ACP child in `worktree`
    /// (`C-TRUST-BEFORE-WORKTREE`). Returns `(verified_executable, verified_worktree)` so fresh
    /// spawns bind directly to both verified handles.
    fn open_and_reverify_before_exec(
        &self,
        worktree: &Path,
    ) -> Result<(std::fs::File, std::fs::File), Problem> {
        let verified_cwd = platform::open_verified_worktree(worktree).map_err(|error| {
            Problem::Failed(format!(
                "Cannot open ACP worktree {}: {error}.",
                platform::path_text(worktree)
            ))
        })?;
        let mut file = platform::open_verified_executable(&self.fingerprint.resolved_executable)
            .map_err(|error| {
                Problem::Failed(format!(
                    "Cannot open ACP executable {}: {error}.",
                    platform::path_text(&self.fingerprint.resolved_executable)
                ))
            })?;
        // Re-canonicalize the executable path AFTER opening and confirm the open handle matches
        // that exact canonical location, blocking ancestor-symlink swaps into the worktree
        // (`C-TRUST-BEFORE-WORKTREE`).
        let live_executable = platform::canonicalize(&self.fingerprint.resolved_executable)
            .map_err(|error| {
                Problem::Failed(format!(
                    "Cannot resolve ACP executable {}: {error}.",
                    platform::path_text(&self.fingerprint.resolved_executable)
                ))
            })?;
        if !platform::same_file(&file, &live_executable).unwrap_or(false) {
            return Err(Problem::Failed(format!(
                "ACP executable {} changed while verifying its location.",
                platform::path_text(&self.fingerprint.resolved_executable)
            )));
        }
        let current =
            LauncherFingerprint::compute_from_file(live_executable, &mut file, &self.spec.args)
                .map_err(Problem::Failed)?;
        if self.spec.reject_worktree_executable {
            trust::outside_worktree(&current.resolved_executable, worktree)
                .map_err(Problem::Failed)?;
        }
        // The scope is read again from the checkout the worktree holds now: another repository
        // put in its place is not covered by the consent given for the one prepared.
        let identity = repository::identify(worktree);
        if self.spec.reject_worktree_executable
            && let Some(root) = &identity.worktree_path
        {
            trust::outside_worktree(&current.resolved_executable, root).map_err(Problem::Failed)?;
        }
        let scope = TrustScope::for_worktree(worktree, &identity).map_err(Problem::Failed)?;
        if scope != self.scope {
            return Err(Problem::TrustRequired(Box::new(TrustRequirement {
                agent_id: self.spec.id.clone(),
                agent_name: self.spec.name.clone(),
                disclosure: scope.disclosure().to_owned(),
                scope,
                fingerprint: current,
                reason: format!(
                    "The worktree's checkout changed before {} started; confirm Workspace Trust for it.",
                    self.spec.name
                ),
            })));
        }
        match trust::check_trust(
            Some(&self.state),
            Some(worktree),
            &self.spec.id,
            &self.spec.name,
            &scope,
            &current,
        )
        .map_err(Problem::Failed)?
        {
            Ok(()) if current == self.fingerprint => {
                // Confirm the path still resolves to the exact directory handle opened before
                // computing `TrustScope`, so `fchdir(verified_cwd)` enters the exact verified dir.
                if !platform::same_directory(&verified_cwd, worktree).unwrap_or(false) {
                    return Err(Problem::TrustRequired(Box::new(TrustRequirement {
                        agent_id: self.spec.id.clone(),
                        agent_name: self.spec.name.clone(),
                        disclosure: scope.disclosure().to_owned(),
                        scope,
                        fingerprint: current,
                        reason: format!(
                            "The worktree directory changed before {} started; confirm Workspace Trust for it.",
                            self.spec.name
                        ),
                    })));
                }
                Ok((file, verified_cwd))
            }
            Ok(()) => Err(Problem::TrustRequired(Box::new(TrustRequirement {
                agent_id: self.spec.id.clone(),
                agent_name: self.spec.name.clone(),
                scope: self.scope.clone(),
                fingerprint: current,
                disclosure: self.scope.disclosure().to_owned(),
                reason: format!(
                    "{} executable changed between preparation and launch; re-confirm Workspace Trust.",
                    self.spec.name
                ),
            }))),
            Err(requirement) => Err(Problem::TrustRequired(Box::new(requirement))),
        }
    }
}

/// Verify executable resolution, direct SHA-256 hashing, and explicit Workspace Trust consent
/// before accepting a turn into JSONL or spawning an ACP process in `worktree`.
pub fn verify_launch(
    state: &Path,
    worktree: &Path,
    agent_id: &AgentId,
) -> Result<Result<VerifiedAcpLaunch, TrustRequirement>, String> {
    let identity = repository::identify(worktree);
    let spec = catalog::resolve_spec(agent_id, Some(state), Some(worktree))?;
    let resolved = trust::resolve_executable(
        &spec.program,
        Some(worktree),
        spec.reject_worktree_executable,
    )?;
    if spec.reject_worktree_executable
        && let Some(root) = &identity.worktree_path
    {
        trust::outside_worktree(&resolved, root)?;
    }
    let fingerprint = LauncherFingerprint::compute(&resolved, &spec.args)?;
    let scope = TrustScope::for_worktree(worktree, &identity)?;
    match trust::check_trust(
        Some(state),
        Some(worktree),
        &spec.id,
        &spec.name,
        &scope,
        &fingerprint,
    )? {
        Ok(()) => {
            // A warm child or a remote session started with other variables (a secret since
            // replaced, say) is not this launch's: their digest is part of the fingerprint.
            let runtime_fingerprint = fingerprint
                .runtime_fingerprint(catalog::auth_generation(), &spec.environment_digest());
            Ok(Ok(VerifiedAcpLaunch {
                state: state.to_path_buf(),
                scope,
                spec,
                fingerprint,
                runtime_fingerprint,
            }))
        }
        Err(requirement) => Ok(Err(requirement)),
    }
}

impl VerifiedAcpLaunch {
    pub fn agent(&self) -> &AgentId {
        &self.spec.id
    }
    pub fn name(&self) -> &str {
        &self.spec.name
    }
    pub fn install_hint(&self) -> &str {
        &self.spec.install_hint
    }
    pub fn supports_same_child_load(&self) -> bool {
        self.spec.supports_same_child_load
    }
    pub fn fingerprint(&self) -> &LauncherFingerprint {
        &self.fingerprint
    }
    pub fn runtime_fingerprint(&self) -> &str {
        &self.runtime_fingerprint
    }
    pub fn redactor(&self, inventory: &Inventory) -> StreamRedactor {
        inventory.stream_with(self.spec.known_secrets())
    }

    /// Confirm the same consent still covers the running executable and workspace.
    pub fn recheck(
        &self,
        worktree: &Path,
    ) -> Result<artifactize_foundation::platform::private::FileIdentity, Problem> {
        let (_, directory) = self.open_and_reverify_before_exec(worktree)?;
        platform::file_identity(&directory).map_err(|error| Problem::Failed(error.to_string()))
    }

    /// Start the verified executable, with the workspace and executable handles pinned.
    pub async fn spawn(
        &self,
        worktree: &Path,
        inventory: &Inventory,
    ) -> Result<(Connection, AgentProcess), Problem> {
        self.spawn_registered(worktree, inventory, |_| Ok(())).await
    }

    /// Admit the verified child only after its owner records the native identity. The lease
    /// stays attached until the child has been stopped, including when the owner drops it.
    pub async fn spawn_registered<R: Send + 'static>(
        &self,
        worktree: &Path,
        inventory: &Inventory,
        register: impl FnOnce(process::ChildIdentity) -> std::io::Result<R>,
    ) -> Result<(Connection, AgentProcess), Problem> {
        let (file, directory) = self.open_and_reverify_before_exec(worktree)?;
        let spec = &self.spec;
        let args: Vec<OsString> = spec.args.iter().map(Into::into).collect();
        let mut environment = spec.build_env(true);
        environment.retain(|key, value| {
            !inventory.contains(&value.to_string_lossy()) || spec.explicit_env(key)
        });
        let redactor = inventory.stream_with(spec.known_secrets());
        let launch = Launch {
            path: &self.fingerprint.resolved_executable,
            file,
            sha256: &self.fingerprint.executable_sha256,
            cwd: worktree,
            directory,
            args: &args,
            environment: &environment,
        };
        let ((mut child, registration), image) = launch
            .spawn_with(|command| async move {
                let (gate, spawning) = process::spawn_gated(command)?;
                let gate = gate.identify().await?;
                let registration = register(process::child_identity(gate.pid())?)?;
                gate.admit()?;
                let child = spawning.await.map_err(std::io::Error::other)??;
                Ok((child, registration))
            })
            .await
            .map_err(|error| {
                Problem::Failed(
                    redactor.redact_all(&format!("Cannot start {}: {error}.", spec.name)),
                )
            })?;
        let stdout = child.stdout().take().expect("ACP stdout is piped");
        let stdin = child.stdin().take().expect("ACP stdin is piped");
        let mut stderr = child.stderr().take().expect("ACP stderr is piped");
        let sanitize = redactor.clone();
        let stderr = tokio::spawn(async move {
            let bytes = catalog::read_bounded_stderr(&mut stderr).await;
            sanitize.redact_all(&platform::output_text(&bytes))
        });
        let connection = Connection::with_redactor(
            &spec.name,
            &spec.install_hint,
            stdout,
            stdin,
            spec.hide_always_options,
            redactor,
        );
        Ok((
            connection,
            AgentProcess {
                child,
                stderr,
                _image: image,
                _registration: Box::new(registration),
            },
        ))
    }
}

/// Owns an agent process tree and its sanitized, bounded diagnostic stream.
pub struct AgentProcess {
    child: process::Child,
    stderr: tokio::task::JoinHandle<String>,
    _image: artifactize_foundation::platform::executable::Lease,
    _registration: Box<dyn Send>,
}

impl AgentProcess {
    pub async fn terminate(mut self) -> String {
        let _ = process::terminate(&mut self.child).await;
        self.stderr.await.unwrap_or_default()
    }

    pub fn is_live(&mut self) -> bool {
        matches!(self.child.try_wait_leader(), Ok(None))
    }
}
/// The agent's options as the Chat view and the transcript may hold them: every name, value and
/// description it sent redacted.
pub fn redact_options(options: &[ConfigOption], redactor: &StreamRedactor) -> Vec<ConfigOption> {
    options
        .iter()
        .map(|option| ConfigOption {
            id: redactor.redact_all(&option.id),
            name: redactor.redact_all(&option.name),
            category: option.category,
            current_value: redactor.redact_all(&option.current_value),
            choices: option
                .choices
                .iter()
                .map(|choice| ConfigChoice {
                    value: redactor.redact_all(&choice.value),
                    name: redactor.redact_all(&choice.name),
                    description: choice
                        .description
                        .as_deref()
                        .map(|text| redactor.redact_all(text)),
                    bypass_warning: choice.bypass_warning,
                })
                .collect(),
        })
        .collect()
}
