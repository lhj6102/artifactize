//! Typed, trust-checked ACP sessions.
use crate::{
    AgentId, ConfigChoice, ConfigOption, Inventory, LaunchError, Problem, State,
    catalog::{self, AgentSpec},
    launcher::{Arguments, Launcher, Sources},
    native::{self, CliIo},
    platform,
    process::{AdmittedStdin, LiveChild},
    task::blocking,
    trust::{self, LauncherFingerprint, TrustRequirement, TrustScope},
    workspace as repository,
};
use artifactize_foundation::platform::{
    executable::{Console, Launch},
    process,
};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};

mod bundled;
pub(crate) mod outbound;
pub use outbound::Rechecked;

use crate::redactor::StreamRedactor;
pub use crate::wire::{
    AUTH_LINK_MARKER, AgentCapabilities, AppliedConfig, CodexErrorDetail, CodexErrorInfo,
    Connection, DIFF_BYTES, ErrorData, FINAL_ANSWER_BYTES, IncomingPermission, IncomingQuestion,
    LINK_BYTES, ListedSession, MAX_PENDING_PERMISSIONS, MEDIA_BYTES, McpCapabilities, McpEnv,
    McpRemoteTransport, McpServer, OpenedSession, PERMISSION_DETAIL_BYTES, PROMPT_ATTACHMENTS,
    PROMPT_CONTEXT_BYTES, PROMPT_IMAGE_TYPES, PROMPT_MEDIA_BYTES, PermissionId, PromptFrame,
    QuestionAnswer, QuestionField, QuestionId, QuestionOption, RateLimit, ReplayedSession,
    RpcError, SessionEvent, SessionPage, SessionState, StateFollow, StopReason, TOOL_OUTPUT_BYTES,
    TURN_DISPLAY_EVENTS, TURN_PERSISTED_BYTES, bound_text, check_prompt_attachments,
    reconcile_non_mode_options, valid_question_answers,
};

/// An ACP agent launch with a checked executable and workspace consent. Both are checked again
/// before spawning or reusing an agent process.
#[derive(Clone)]
pub struct VerifiedAcpLaunch {
    state: State,
    scope: TrustScope,
    spec: AgentSpec,
    fingerprint: LauncherFingerprint,
    runtime_fingerprint: String,
}

/// All workspace-dependent launch inputs come from the same fresh Git inspection. The pinned
/// directory is opened before Git runs and checked again before any traffic uses the proof.
struct WorkspaceInputs {
    directory: std::fs::File,
    identity: repository::Identity,
    sources: Sources,
    inventory: Inventory,
}

impl VerifiedAcpLaunch {
    fn workspace_inputs(&self, worktree: &Path) -> Result<WorkspaceInputs, Problem> {
        let trace = platform::e2e_trace::Phase::begin("workspace inputs");
        let directory = platform::open_verified_worktree(worktree).map_err(|error| {
            Problem::Failed(format!(
                "Cannot open ACP worktree {}: {error}.",
                platform::path_text(worktree)
            ))
        })?;
        trace.mark("directory opened");
        let identity = repository::identify(worktree);
        trace.mark("Git identity read");
        let sources = Sources::new(Some(worktree), &identity)
            .map_err(|error| Problem::Failed(error.to_string()))?;
        let inventory = self
            .state
            .launch_inventory(&sources)
            .map_err(|error| launch_problem(error, &Inventory::default().stream()))?;
        trace.done();
        Ok(WorkspaceInputs {
            directory,
            identity,
            sources,
            inventory,
        })
    }

    /// Rebuild the launch plan from that same inspection, keeping the workspace pinned.
    fn open_and_reverify_before_exec(
        &self,
        worktree: &Path,
        inputs: WorkspaceInputs,
        env: &std::collections::BTreeMap<OsString, OsString>,
        stage: bool,
        redact_with: &Inventory,
    ) -> Result<(Launcher, std::fs::File), Problem> {
        let trace = platform::e2e_trace::Phase::begin("workspace launch plan");
        let WorkspaceInputs {
            directory: verified_cwd,
            identity,
            sources,
            inventory,
        } = inputs;
        let active_spec = catalog::resolve_spec_with_sources(
            &self.spec.id,
            &self.state,
            Some(worktree),
            &sources,
        )
        .map_err(|error| launch_problem(error, &self.redactor(redact_with)))?;
        let redactor = redact_with.stream_with(
            self.spec
                .known_secrets()
                .into_iter()
                .chain(active_spec.known_secrets()),
        );
        let environment_digest = active_spec.environment_digest();
        // A reconfigured agent cannot use the old proof. Still validate the new declaration
        // with its own environment so an invalid source never produces a trust offer.
        let updated_env = if environment_digest != self.spec.environment_digest() {
            Some(active_spec.managed_env(&inventory))
        } else {
            None
        };
        trace.mark("catalogue resolved");
        let launcher = Launcher::plan(
            &active_spec,
            Arguments::Launch(&active_spec.args),
            worktree,
            &sources,
            updated_env.as_ref().unwrap_or(env),
            stage,
        )
        .map_err(|error| launch_problem(error, &redactor))?;
        trace.mark("launcher built");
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
        match trust::check_trust(
            &self.state,
            Some(worktree),
            &self.spec.id,
            &self.spec.name,
            &scope,
            current,
        )
        .map_err(Problem::Failed)?
        {
            Ok(()) if *current == self.fingerprint => {
                if current.runtime_fingerprint(catalog::auth_generation(), &environment_digest)
                    != self.runtime_fingerprint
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
                trace.done();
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

fn launch_problem(error: LaunchError, redactor: &StreamRedactor) -> Problem {
    match error.redacted(redactor) {
        LaunchError::RepositorySource(message) => Problem::LaunchRefused(message),
        LaunchError::Other(message) => Problem::Failed(message),
    }
}

/// Resolve and fingerprint the executable, then check explicit consent to run the ACP agent in
/// `worktree`. Missing or outdated consent returns a [`TrustRequirement`] without spawning.
/// A component from the workspace or its repository returns [`LaunchError::RepositorySource`].
pub fn verify_launch(
    state: &State,
    worktree: &Path,
    agent_id: &AgentId,
) -> Result<Result<VerifiedAcpLaunch, TrustRequirement>, LaunchError> {
    let identity = repository::identify(worktree);
    let sources = Sources::new(Some(worktree), &identity)?;
    let inventory = state.launch_inventory(&sources)?;
    let spec = catalog::resolve_spec_with_sources(agent_id, state, Some(worktree), &sources)
        .map_err(|error| error.redacted(&inventory.stream()))?;
    let environment = spec.managed_env(&inventory);
    let redactor = inventory.stream_with(spec.known_secrets());
    let fingerprint = Launcher::plan(
        &spec,
        Arguments::Launch(&spec.args),
        worktree,
        &sources,
        &environment,
        false,
    )
    .map_err(|error| error.redacted(&redactor))?
    .fingerprint;
    let scope = TrustScope::for_worktree(worktree, &identity)?;
    match trust::check_trust(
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
                state: state.clone(),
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

    /// Scrub a complete user-authored value, where a managed credential may have been
    /// pasted with JSON or URL escapes. The streaming redactor alone matches literal pieces.
    pub fn scrub_text(&self, inventory: &Inventory, text: &str) -> String {
        let secrets = self.spec.known_secrets();
        let mut all = inventory.clone();
        for secret in &secrets {
            all.include(secret.clone());
        }
        // The launch redactor also covers the agent's short explicitly granted values,
        // which the general-purpose inventory does not replace in ordinary prose.
        all.stream_with(secrets).redact_all(&all.scrub(text))
    }

    /// Check consent again and bind warm reuse to the originally admitted live image, directory,
    /// and launch. `false` means retire the child rather than send another ACP prompt to it.
    pub fn recheck_reuse(
        &self,
        worktree: &Path,
        process: &mut AgentProcess,
    ) -> Result<bool, Problem> {
        let inputs = self.workspace_inputs(worktree)?;
        let env = self.spec.managed_env(&inputs.inventory);
        let inventory = inputs.inventory.clone();
        let (_, directory) =
            self.open_and_reverify_before_exec(worktree, inputs, &env, false, &inventory)?;
        let workspace = platform::file_identity(&directory)
            .map_err(|error| Problem::Failed(error.to_string()))?;
        Ok(match &mut process.kind {
            ProcessKind::Direct(process) => process.reusable(self, workspace),
            ProcessKind::Bundled(process) => process.reusable(self, workspace),
        })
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
        register: impl Fn(process::ChildIdentity) -> std::io::Result<R> + Send + Sync + 'static,
    ) -> Result<(Connection, AgentProcess), Problem> {
        if let Some(kind) = native::Kind::of(&self.spec) {
            return bundled::start(self, worktree, inventory, kind, register).await;
        }
        let (io, process, redactor) = self.admit(worktree, inventory, None, register).await?;
        let connection = Connection::with_workspace_authority(
            &self.spec,
            io.stdout,
            io.stdin,
            redactor,
            process.authority.clone(),
        );
        Ok((
            connection,
            AgentProcess {
                kind: ProcessKind::Direct(Box::new(process)),
            },
        ))
    }

    /// Prepare and register the exact installed CLI (direct ACP or bundled native wire).
    async fn admit<R: Send + 'static>(
        &self,
        worktree: &Path,
        inventory: &Inventory,
        session: Option<(native::Invocation, platform::FileIdentity)>,
        register: impl FnOnce(process::ChildIdentity) -> std::io::Result<R>,
    ) -> Result<(CliIo, DirectProcess, StreamRedactor), Problem> {
        let trace = platform::e2e_trace::Phase::begin("workspace native launch");
        let spec = &self.spec;
        let mut inventory = inventory.clone();
        let launch = self.clone();
        let candidate = worktree.to_owned();
        let (mut launcher, directory, environment, redactor) = blocking(move || {
            let inputs = launch.workspace_inputs(&candidate)?;
            let environment = launch.spec.managed_env(&inputs.inventory);
            inventory.merge(inputs.inventory.clone());
            let redactor = launch.redactor(&inventory);
            let (launcher, directory) = launch
                .open_and_reverify_before_exec(&candidate, inputs, &environment, true, &inventory)
                .map_err(|problem| match problem {
                    Problem::Failed(message) => Problem::Failed(redactor.redact_all(&message)),
                    other => other,
                })?;
            Ok::<_, Problem>((launcher, directory, environment, redactor))
        })
        .await
        .map_err(|error| Problem::Failed(error.to_string()))??;
        trace.mark("plan ready");
        let workspace = platform::file_identity(&directory)
            .map_err(|error| Problem::Failed(error.to_string()))?;
        if session
            .as_ref()
            .is_some_and(|(_, expected)| *expected != workspace)
        {
            return Err(Problem::Failed(
                "ACP worktree changed before opening the bundled session.".into(),
            ));
        }
        let mut stages: Vec<_> = launcher.stage.take().into_iter().map(Arc::new).collect();
        if let Some((session, _)) = session {
            // Add only native session selectors and privately staged, host-generated configuration.
            if let Some(stage) = session.stage {
                launcher
                    .add_stage(&stage)
                    .map_err(|error| launch_problem(error, &redactor))?;
                stages.push(Arc::new(stage));
            }
            launcher.args.extend(session.args);
        }
        let launch = Launch {
            executable: launcher.executable,
            cwd: worktree,
            directory,
            args: &launcher.args,
            environment: &environment,
        };
        let (mut child, (live, registration)) = launch
            .spawn_native_registered(Console::Inherit, async |admission| {
                trace.mark("native child created");
                let registration = register(admission.identity)?;
                let live = LiveChild::identify(admission)?;
                for stage in &stages {
                    platform::script_stage::Stage::verify_async(stage).await?;
                }
                if trust::check_trust(
                    &self.state,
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
                trace.mark("registered and checked");
                Ok((live, registration))
            })
            .await
            .map_err(|error| {
                trace.io_error(&error);
                Problem::Failed(
                    redactor.redact_all(&format!("Cannot start {}: {error}.", spec.name)),
                )
            })?;
        trace.mark("spawn returned");
        live.validate(&mut child).await.map_err(|error| {
            trace.io_error(&error);
            Problem::Failed(redactor.redact_all(&format!("Cannot start {}: {error}.", spec.name)))
        })?;
        trace.done();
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
        let live = Arc::new(live);
        let stdin = AdmittedStdin::new(stdin, &live);
        let authority = Arc::new(WorkspaceAuthority {
            launch: self.clone(),
            worktree: worktree.to_owned(),
            workspace,
            environment,
            stages,
            live,
        });
        Ok((
            CliIo { stdin, stdout },
            DirectProcess {
                child,
                stderr,
                authority,
                _registration: Box::new(registration),
            },
            redactor,
        ))
    }
}

/// Authority bound to the actual child, not provided by a caller that might skip the
/// current consent check when it already owns a connected session.
pub(crate) struct WorkspaceAuthority {
    launch: VerifiedAcpLaunch,
    worktree: PathBuf,
    workspace: platform::FileIdentity,
    environment: std::collections::BTreeMap<OsString, OsString>,
    stages: Vec<Arc<platform::script_stage::Stage>>,
    live: Arc<LiveChild>,
}

impl WorkspaceAuthority {
    pub(crate) fn cwd(&self) -> &Path {
        &self.worktree
    }

    fn check_live(&self) -> std::io::Result<()> {
        for stage in &self.stages {
            stage.verify()?;
        }
        self.live.check()
    }

    pub(crate) fn check(&self, redactor: &StreamRedactor) -> Result<(), Problem> {
        let inputs = self.launch.workspace_inputs(&self.worktree)?;
        let inventory = inputs.inventory.clone();
        let (_, directory) = self
            .launch
            .open_and_reverify_before_exec(
                &self.worktree,
                inputs,
                &self.environment,
                false,
                &inventory,
            )
            .map_err(|problem| match problem {
                Problem::Failed(message) => Problem::Failed(redactor.redact_all(&message)),
                other => other,
            })?;
        if platform::file_identity(&directory).ok() != Some(self.workspace) {
            return Err(Problem::Failed(
                "ACP worktree no longer matches its admitted process.".into(),
            ));
        }
        self.check_live()
            .map_err(|error| Problem::Failed(redactor.redact_all(&error.to_string())))
    }
}

/// Owns an agent process tree and its sanitized, bounded diagnostic stream.
pub struct AgentProcess {
    kind: ProcessKind,
}

enum ProcessKind {
    Direct(Box<DirectProcess>),
    Bundled(bundled::Process),
}

struct DirectProcess {
    child: process::Child,
    stderr: tokio::task::JoinHandle<String>,
    _registration: Box<dyn Send>,
    authority: Arc<WorkspaceAuthority>,
}

impl DirectProcess {
    fn reusable(&mut self, launch: &VerifiedAcpLaunch, workspace: platform::FileIdentity) -> bool {
        let admitted = &self.authority;
        admitted.launch.spec.id == launch.spec.id
            && admitted.launch.scope == launch.scope
            && admitted.launch.runtime_fingerprint == launch.runtime_fingerprint
            && admitted.workspace == workspace
            && matches!(self.child.try_wait_leader(), Ok(None))
            && admitted.check_live().is_ok()
    }

    async fn terminate(mut self) -> String {
        let trace = platform::e2e_trace::Phase::begin("stop workspace child");
        let _ = process::terminate(&mut self.child).await;
        trace.mark("child stopped; draining stderr");
        let stderr = self.stderr.await.expect("ACP stderr reader task");
        trace.done();
        stderr
    }
}

impl AgentProcess {
    pub async fn terminate(self) -> String {
        match self.kind {
            ProcessKind::Direct(process) => process.terminate().await,
            ProcessKind::Bundled(process) => process.terminate().await,
        }
    }
}
/// Redact and bound agent-advertised option text before exposing it to a caller.
pub fn redact_options(options: &[ConfigOption], redactor: &StreamRedactor) -> Vec<ConfigOption> {
    let safe = |text: &str| bound_text(&redactor.redact_all(text), PERMISSION_DETAIL_BYTES).0;
    options
        .iter()
        .filter(|option| safe(&option.id) == option.id)
        .map(|option| ConfigOption {
            id: option.id.clone(),
            name: safe(&option.name),
            description: option.description.as_deref().map(safe),
            category: option.category,
            kind: option.kind,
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
                    group: choice.group.as_deref().map(safe),
                })
                .collect(),
        })
        .collect()
}
