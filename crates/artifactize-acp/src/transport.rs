//! Typed, trust-checked ACP sessions.
use crate::{
    AgentId, ConfigChoice, ConfigOption, Inventory, PinnedState, Problem, State,
    catalog::{self, AgentSpec},
    launcher::{Arguments, Launcher},
    platform,
    trust::{self, LauncherFingerprint, TrustRequirement, TrustScope},
    workspace as repository,
};
use artifactize_foundation::platform::{executable::Launch, process};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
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
#[derive(Clone)]
pub struct VerifiedAcpLaunch {
    state: PathBuf,
    pinned: Option<PinnedState>,
    scope: TrustScope,
    spec: AgentSpec,
    fingerprint: LauncherFingerprint,
    runtime_fingerprint: String,
}

impl VerifiedAcpLaunch {
    fn state(&self) -> State<'_> {
        self.pinned
            .as_ref()
            .map_or(State::Path(Some(&self.state)), State::Pinned)
    }

    /// Rebuild the native or script launch plan without following a substituted working directory.
    /// A fresh launch carries the staged code and both verified handles to native admission.
    fn open_and_reverify_before_exec(
        &self,
        worktree: &Path,
        env: &std::collections::BTreeMap<OsString, OsString>,
        stage: bool,
        inventory: &Inventory,
    ) -> Result<(Launcher, std::fs::File), Problem> {
        let verified_cwd = platform::open_verified_worktree(worktree).map_err(|error| {
            Problem::Failed(format!(
                "Cannot open ACP worktree {}: {error}.",
                platform::path_text(worktree)
            ))
        })?;
        let identity = repository::identify(worktree);
        let active_spec = catalog::resolve_spec_in(&self.spec.id, self.state(), Some(worktree))
            .map_err(Problem::Failed)?;
        let redactor = inventory.stream_with(
            self.spec
                .known_secrets()
                .into_iter()
                .chain(active_spec.known_secrets()),
        );
        let launcher = Launcher::plan(
            &active_spec,
            Arguments::Launch(&active_spec.args),
            worktree,
            Some(worktree),
            env,
            stage,
        )
        .map_err(|message| Problem::Failed(redactor.redact_all(&message)))?;
        let current = &launcher.fingerprint;
        let scope = TrustScope::for_worktree(worktree, &identity).map_err(Problem::Failed)?;
        if scope != self.scope {
            return Err(Problem::TrustRequired(Box::new(TrustRequirement {
                agent_id: self.spec.id.clone(),
                agent_name: self.spec.name.clone(),
                disclosure: scope.disclosure().to_owned(),
                scope,
                fingerprint: current.clone(),
                reason: format!(
                    "The worktree's checkout changed before {} started; confirm Workspace Trust for it.",
                    self.spec.name
                ),
            })));
        }
        match trust::check_trust_in(
            self.state(),
            Some(worktree),
            &self.spec.id,
            &self.spec.name,
            &scope,
            current,
        )
        .map_err(Problem::Failed)?
        {
            Ok(()) if *current == self.fingerprint => {
                if current.runtime_fingerprint(
                    catalog::auth_generation(),
                    &active_spec.environment_digest(),
                ) != self.runtime_fingerprint
                {
                    return Err(Problem::Failed(
                        "ACP configuration or sign-in changed. Prepare a new agent launch.".into(),
                    ));
                }
                // Confirm the path still resolves to the exact directory handle opened before
                // computing `TrustScope`, so `fchdir(verified_cwd)` enters the exact verified dir.
                if !platform::same_directory(&verified_cwd, worktree).unwrap_or(false) {
                    return Err(Problem::TrustRequired(Box::new(TrustRequirement {
                        agent_id: self.spec.id.clone(),
                        agent_name: self.spec.name.clone(),
                        disclosure: scope.disclosure().to_owned(),
                        scope,
                        fingerprint: current.clone(),
                        reason: format!(
                            "The worktree directory changed before {} started; confirm Workspace Trust for it.",
                            self.spec.name
                        ),
                    })));
                }
                Ok((launcher, verified_cwd))
            }
            Ok(()) => Err(Problem::TrustRequired(Box::new(TrustRequirement {
                agent_id: self.spec.id.clone(),
                agent_name: self.spec.name.clone(),
                scope: self.scope.clone(),
                fingerprint: current.clone(),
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
    verify_launch_in(State::Path(Some(state)), worktree, agent_id)
}

pub fn verify_launch_in(
    state: State<'_>,
    worktree: &Path,
    agent_id: &AgentId,
) -> Result<Result<VerifiedAcpLaunch, TrustRequirement>, String> {
    let identity = repository::identify(worktree);
    let spec = catalog::resolve_spec_in(agent_id, state, Some(worktree))?;
    let environment = spec.build_env(true);
    let redactor = catalog::inventory(state.path()).stream_with(spec.known_secrets());
    let fingerprint = Launcher::plan(
        &spec,
        Arguments::Launch(&spec.args),
        worktree,
        Some(worktree),
        &environment,
        false,
    )
    .map_err(|message| redactor.redact_all(&message))?
    .fingerprint;
    let scope = TrustScope::for_worktree(worktree, &identity)?;
    match trust::check_trust_in(
        state,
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
                state: state
                    .path()
                    .ok_or("ACP launch requires a state path")?
                    .to_path_buf(),
                pinned: match state {
                    State::Pinned(state) => Some(state.clone()),
                    State::Path(_) => None,
                },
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
    pub fn scope(&self) -> &TrustScope {
        &self.scope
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

    /// Check consent again and bind warm reuse to the originally admitted live image, directory,
    /// and launch. `false` means retire the child rather than send another ACP prompt to it.
    pub fn recheck_reuse(
        &self,
        worktree: &Path,
        process: &mut AgentProcess,
    ) -> Result<bool, Problem> {
        let env = self.spec.build_env(true);
        let inventory = catalog::inventory(self.state().path());
        let (_, directory) =
            self.open_and_reverify_before_exec(worktree, &env, false, &inventory)?;
        let workspace = platform::file_identity(&directory)
            .map_err(|error| Problem::Failed(error.to_string()))?;
        Ok(process.agent == self.spec.id
            && process.scope == self.scope
            && process.runtime_fingerprint == self.runtime_fingerprint
            && process.workspace == workspace
            && process.authority.verify_script().is_ok()
            && process.image.matches(process.owner, &mut process.child))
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
        let spec = &self.spec;
        let mut inventory = inventory.clone();
        inventory.merge(catalog::inventory(self.state().path()));
        let mut environment = spec.build_env(true);
        environment.retain(|key, value| {
            !inventory.contains(&value.to_string_lossy()) || spec.explicit_env(key)
        });
        let redactor = inventory.stream_with(spec.known_secrets());
        let (launcher, directory) = self
            .open_and_reverify_before_exec(worktree, &environment, true, &inventory)
            .map_err(|problem| match problem {
                Problem::Failed(message) => Problem::Failed(redactor.redact_all(&message)),
                other => other,
            })?;
        let workspace = platform::file_identity(&directory)
            .map_err(|error| Problem::Failed(error.to_string()))?;
        let stage = launcher.stage.map(Arc::new);
        let script = stage.as_deref();
        let launch = Launch {
            path: &launcher.path,
            file: launcher.image,
            sha256: &launcher.image_hash,
            cwd: worktree,
            directory,
            args: &launcher.args,
            environment: &environment,
        };
        let ((mut child, registration, image, owner), lease) = launch
            .spawn_with(|command| async move {
                let image =
                    platform::image::Image::for_command(Path::new(command.as_std().get_program()))?;
                let (gate, spawning) = process::spawn_gated(command)?;
                let gate = gate.identify().await?;
                let owner = process::child_identity(gate.pid())?;
                let registration = register(owner)?;
                if let Some(script) = script {
                    script.verify()?;
                }
                if trust::check_trust_in(
                    self.state(),
                    Some(worktree),
                    &spec.id,
                    &spec.name,
                    &self.scope,
                    &self.fingerprint,
                )
                .map_err(std::io::Error::other)?
                .is_err()
                {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "ACP Workspace Trust changed before admission",
                    ));
                }
                gate.admit()?;
                let mut child = spawning.await.map_err(std::io::Error::other)??;
                if !image.matches(owner, &mut child) {
                    let _ = process::terminate(&mut child).await;
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "ACP process did not start with the verified executable image",
                    ));
                }
                Ok((child, registration, image, owner))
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
            bound_text(
                &sanitize.redact_all(&platform::output_text(&bytes)),
                catalog::PROBE_STDERR_LIMIT,
            )
            .0
        });
        let image = Arc::new(image);
        let mut connection =
            Connection::with_redactor(&spec.name, &spec.install_hint, stdout, stdin, redactor);
        let authority = Arc::new(PromptAuthority {
            launch: self.clone(),
            worktree: worktree.to_owned(),
            workspace,
            environment,
            stage,
        });
        connection.bind_process(owner, image.clone(), authority.clone());
        Ok((
            connection,
            AgentProcess {
                child,
                stderr,
                agent: spec.id.clone(),
                scope: self.scope.clone(),
                runtime_fingerprint: self.runtime_fingerprint.clone(),
                workspace,
                image,
                owner,
                _lease: lease,
                authority,
                _registration: Box::new(registration),
            },
        ))
    }
}

/// Authority bound to the actual child, not provided by a caller that might skip the
/// current consent check when it already owns a connected session.
pub(crate) struct PromptAuthority {
    launch: VerifiedAcpLaunch,
    worktree: PathBuf,
    workspace: platform::FileIdentity,
    environment: std::collections::BTreeMap<OsString, OsString>,
    stage: Option<Arc<platform::script_stage::Stage>>,
}

impl PromptAuthority {
    fn verify_script(&self) -> std::io::Result<()> {
        self.stage.as_ref().map_or(Ok(()), |stage| stage.verify())
    }

    pub(crate) fn check(&self, redactor: &StreamRedactor) -> Result<(), Problem> {
        let inventory = catalog::inventory(self.launch.state().path());
        let (_, directory) = self
            .launch
            .open_and_reverify_before_exec(&self.worktree, &self.environment, false, &inventory)
            .map_err(|problem| match problem {
                Problem::Failed(message) => Problem::Failed(redactor.redact_all(&message)),
                other => other,
            })?;
        if platform::file_identity(&directory).ok() != Some(self.workspace) {
            return Err(Problem::Failed(
                "ACP worktree no longer matches its admitted process.".into(),
            ));
        }
        self.verify_script()
            .map_err(|error| Problem::Failed(redactor.redact_all(&error.to_string())))
    }
}

/// Owns an agent process tree and its sanitized, bounded diagnostic stream.
pub struct AgentProcess {
    child: process::Child,
    stderr: tokio::task::JoinHandle<String>,
    agent: AgentId,
    scope: TrustScope,
    runtime_fingerprint: String,
    workspace: platform::FileIdentity,
    image: Arc<platform::image::Image>,
    owner: process::ChildIdentity,
    _lease: artifactize_foundation::platform::executable::Lease,
    _registration: Box<dyn Send>,
    authority: Arc<PromptAuthority>,
}

impl AgentProcess {
    pub async fn terminate(mut self) -> String {
        let _ = process::terminate(&mut self.child).await;
        self.stderr.await.expect("ACP stderr reader task")
    }
}
/// The agent's options as the Chat view and the transcript may hold them: every name, value and
/// description it sent redacted.
pub fn redact_options(options: &[ConfigOption], redactor: &StreamRedactor) -> Vec<ConfigOption> {
    let safe = |text: &str| bound_text(&redactor.redact_all(text), PERMISSION_DETAIL_BYTES).0;
    options
        .iter()
        .filter(|option| safe(&option.id) == option.id)
        .map(|option| ConfigOption {
            id: option.id.clone(),
            name: safe(&option.name),
            category: option.category,
            current_value: safe(&option.current_value),
            choices: option
                .choices
                .iter()
                .filter(|choice| safe(&choice.value) == choice.value)
                .map(|choice| ConfigChoice {
                    value: choice.value.clone(),
                    name: safe(&choice.name),
                    description: choice.description.as_deref().map(safe),
                    bypass_warning: choice.bypass_warning,
                })
                .collect(),
        })
        .collect()
}
