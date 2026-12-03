//! Bind an embedded ACP bridge to the same launch proof as an external ACP agent.

use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use tokio::task::JoinHandle;

use super::{
    AgentProcess, Connection, DirectProcess, Inventory, Problem, ProcessKind, StreamRedactor,
    VerifiedAcpLaunch, blocking, outbound, platform, process,
};
use crate::{
    launcher::Sources,
    native::{self, Invocation, Kind, Link},
    platform::codex_daemon,
};

pub(crate) struct Authority {
    launch: VerifiedAcpLaunch,
    cwd: PathBuf,
    workspace: platform::FileIdentity,
    environment: BTreeMap<OsString, OsString>,
    active: Mutex<Slot>,
}

#[derive(Default)]
enum Slot {
    #[default]
    Vacant,
    Active(Box<DirectProcess>),
    Shared(codex_daemon::Peer),
    Closed,
}

impl Authority {
    pub(super) fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub(super) fn check(
        &self,
        redactor: &StreamRedactor,
        require_live: bool,
    ) -> Result<(), Problem> {
        let inventory = self.launch.state.inventory();
        let (_, directory) = self
            .launch
            .open_and_reverify_before_exec(&self.cwd, &self.environment, false, &inventory)
            .map_err(|problem| match problem {
                Problem::Failed(message) => Problem::Failed(redactor.redact_all(&message)),
                other => other,
            })?;
        self.require_directory(&directory)?;
        match &*self.active.lock().expect("bundled child lock") {
            Slot::Active(process) if require_live => process
                .authority
                .check_live()
                .map_err(|error| Problem::Failed(redactor.redact_all(&error.to_string())))?,
            Slot::Shared(peer) if require_live => peer
                .check()
                .map_err(|error| Problem::Failed(error.to_string()))?,
            Slot::Closed => {
                return Err(Problem::Failed(
                    "The bundled ACP bridge has stopped.".into(),
                ));
            }
            _ => {}
        }
        Ok(())
    }

    fn require_directory(&self, directory: &std::fs::File) -> Result<(), Problem> {
        if platform::file_identity(directory).ok() != Some(self.workspace) {
            return Err(Problem::Failed(
                "ACP worktree no longer matches its admitted process.".into(),
            ));
        }
        Ok(())
    }

    fn take_child(&self) -> Result<Option<Box<DirectProcess>>, String> {
        let mut active = self.active.lock().expect("bundled child lock");
        if matches!(*active, Slot::Closed) {
            return Err("The bundled ACP bridge has stopped.".into());
        }
        Ok(match std::mem::take(&mut *active) {
            Slot::Active(process) => Some(process),
            _ => None,
        })
    }

    fn close(&self) -> Option<Box<DirectProcess>> {
        let mut active = self.active.lock().expect("bundled child lock");
        match std::mem::replace(&mut *active, Slot::Closed) {
            Slot::Active(child) => Some(child),
            _ => None,
        }
    }

    fn install(&self, slot: Slot) -> Result<(), String> {
        let mut active = self.active.lock().expect("bundled child lock");
        if matches!(*active, Slot::Closed) {
            return Err("The bundled ACP bridge has stopped.".into());
        }
        *active = slot;
        Ok(())
    }

    async fn connect_codex(self: Arc<Self>, inventory: &Inventory) -> Result<Link, String> {
        let (endpoint, digests) = blocking({
            let this = self.clone();
            let inventory = inventory.clone();
            move || {
                let (launcher, directory) = this
                    .launch
                    .open_and_reverify_before_exec(&this.cwd, &this.environment, false, &inventory)
                    .map_err(|error| error.to_string())?;
                this.require_directory(&directory)
                    .map_err(|error| error.to_string())?;
                let digest = launcher.executable.sha256();
                let digests = if digest == this.launch.fingerprint.executable_sha256 {
                    vec![digest]
                } else {
                    launcher.codex_images
                };
                if digests.is_empty() {
                    return Err(
                        "The admitted launcher has no verified native Codex image.".to_owned()
                    );
                }
                let endpoint = codex_daemon::endpoint(&this.environment)
                    .ok_or("No local Codex daemon socket.")?;
                let sources =
                    Sources::discover(Some(&this.cwd)).map_err(|error| error.to_string())?;
                sources
                    .check(&endpoint)
                    .map_err(|error| error.to_string())?;
                let parent = endpoint
                    .parent()
                    .ok_or("No local Codex daemon socket directory.")?;
                sources.resolve(parent).map_err(|error| error.to_string())?;
                Ok((endpoint, digests))
            }
        })
        .await
        .map_err(|error| error.to_string())??;
        let (socket, peer) = codex_daemon::connect(&endpoint, digests)
            .await
            .map_err(|error| error.to_string())?;
        self.install(Slot::Shared(peer))?;
        Ok(Link::Shared(socket))
    }
}

pub(super) struct Process {
    authority: Arc<Authority>,
    task: JoinHandle<()>,
}

impl Process {
    pub(super) fn reusable(
        &self,
        launch: &VerifiedAcpLaunch,
        workspace: platform::FileIdentity,
    ) -> bool {
        if self.task.is_finished() {
            return false;
        }
        match &mut *self.authority.active.lock().expect("bundled child lock") {
            Slot::Active(process) => process.reusable(launch, workspace),
            Slot::Shared(peer) => {
                workspace == self.authority.workspace
                    && self.authority.launch.runtime_fingerprint() == launch.runtime_fingerprint()
                    && peer.check().is_ok()
            }
            _ => false,
        }
    }

    pub(super) async fn terminate(mut self) -> String {
        self.task.abort();
        let _ = (&mut self.task).await;
        match self.authority.close() {
            Some(child) => child.terminate().await,
            None => String::new(),
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.task.abort();
        // Dropping the admitted native owner also stops its process tree.
        drop(self.authority.close());
    }
}

pub(super) async fn start<R: Send + 'static>(
    launch: &VerifiedAcpLaunch,
    cwd: &Path,
    inventory: &Inventory,
    kind: Kind,
    register: impl Fn(process::ChildIdentity) -> std::io::Result<R> + Send + Sync + 'static,
) -> Result<(Connection, AgentProcess), Problem> {
    let mut inventory = inventory.clone();
    inventory.merge(launch.state.inventory());
    let redactor = launch.redactor(&inventory);
    let authority = blocking({
        let launch = launch.clone();
        let cwd = cwd.to_owned();
        let inventory = inventory.clone();
        move || {
            let environment = launch.spec.managed_env(&inventory);
            let (_, directory) =
                launch.open_and_reverify_before_exec(&cwd, &environment, false, &inventory)?;
            let workspace = platform::file_identity(&directory)
                .map_err(|error| Problem::Failed(error.to_string()))?;
            Ok::<_, Problem>(Arc::new(Authority {
                launch,
                cwd,
                workspace,
                environment,
                active: Mutex::default(),
            }))
        }
    })
    .await
    .map_err(|error| Problem::Failed(redactor.redact_all(&error.to_string())))??;
    let open_authority = authority.clone();
    let register = Arc::new(register);
    let (stdout, stdin, task) = native::start(
        kind,
        cwd.to_owned(),
        move |invocation: Invocation| {
            let authority = open_authority.clone();
            let inventory = inventory.clone();
            let register = register.clone();
            async move {
                if let Some(process) = authority.take_child()? {
                    let _ = process.terminate().await;
                }
                if invocation.shared_codex {
                    return authority.connect_codex(&inventory).await;
                }
                let (io, process, _) = authority
                    .launch
                    .admit(
                        &authority.cwd,
                        &inventory,
                        &invocation.args,
                        Some(authority.workspace),
                        |owner| register(owner),
                    )
                    .await
                    .map_err(|problem| artifactize_provider::llm::Failure::from(problem).message)?;
                authority.install(Slot::Active(Box::new(process)))?;
                Ok(Link::Cli(io))
            }
        },
        None,
    );
    let connection = Connection::new(
        &launch.spec,
        stdout,
        redactor,
        outbound::Authority::Bundled(authority.clone()),
        stdin,
    );
    Ok((
        connection,
        AgentProcess {
            kind: ProcessKind::Bundled(Process { authority, task }),
        },
    ))
}
