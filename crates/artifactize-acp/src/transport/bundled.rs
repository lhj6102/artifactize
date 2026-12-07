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
    native::{self, Invocation, Kind, Link},
    platform::owned_codex,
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
        let inputs = self.launch.workspace_inputs(&self.cwd)?;
        let inventory = inputs.inventory.clone();
        let (_, directory, _) = self
            .launch
            .open_and_reverify_before_exec(&self.cwd, inputs, &self.environment, false, &inventory)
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
    let (authority, inventory, redactor) = blocking({
        let launch = launch.clone();
        let cwd = cwd.to_owned();
        let mut inventory = inventory.clone();
        move || {
            let inputs = launch.workspace_inputs(&cwd)?;
            let environment = launch.spec.managed_env(&inputs.inventory);
            inventory.merge(inputs.inventory.clone());
            let redactor = launch.redactor(&inventory);
            let (_, directory, _) = launch.open_and_reverify_before_exec(
                &cwd,
                inputs,
                &environment,
                false,
                &inventory,
            )?;
            let workspace = platform::file_identity(&directory)
                .map_err(|error| Problem::Failed(error.to_string()))?;
            let authority = Arc::new(Authority {
                launch,
                cwd,
                workspace,
                environment,
                active: Mutex::default(),
            });
            Ok::<_, Problem>((authority, inventory, redactor))
        }
    })
    .await
    .map_err(|error| Problem::Failed(error.to_string()))??;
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
                if kind == Kind::Codex
                    && let Some(endpoint) = owned_codex::Endpoint::create(&authority.cwd)
                    && let Some(address) = endpoint.listen_arg()
                {
                    let mut bootstrap = kind.invocation(None)?;
                    bootstrap.args.extend(["--listen".into(), address]);
                    match authority
                        .launch
                        .admit(
                            &authority.cwd,
                            &inventory,
                            Some((bootstrap, authority.workspace)),
                            |owner| register(owner),
                        )
                        .await
                    {
                        Ok((io, process, _)) => {
                            match endpoint.connect(process.authority.live.clone(), io).await {
                                Ok(socket) => {
                                    authority.install(Slot::Active(Box::new(process)))?;
                                    return Ok(Link::OwnedSocket(socket));
                                }
                                Err(_) => {
                                    let _ = process.terminate().await;
                                }
                            }
                        }
                        Err(Problem::Failed(_)) => {} // Older Codex versions may reject --listen.
                        Err(problem) => return Err(native::Error::from(problem)),
                    }
                }
                let (io, process, _) = authority
                    .launch
                    .admit(
                        &authority.cwd,
                        &inventory,
                        Some((invocation, authority.workspace)),
                        |owner| register(owner),
                    )
                    .await
                    .map_err(native::Error::from)?;
                authority.install(Slot::Active(Box::new(process)))?;
                Ok(Link::Stdio(io))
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
