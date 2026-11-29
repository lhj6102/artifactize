//! Local OS-authenticated RPC server. The lock encloses recovery, every state operation and
//! listener lifetime. SSH relays bytes to exactly this endpoint as the already authenticated user.
use crate::{
    agent,
    chat::{self, Chat},
    types::SessionId,
};
use artifactize_acp::{antigravity, catalog, trust};
use artifactize_chat_client as client;
use client::{
    Reply, Request,
    platform::{self as ipc, Caller, Stream},
    wire::{self, Hello, Welcome},
};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{io::AsyncReadExt, sync::oneshot, task::JoinSet};
use tokio_util::sync::CancellationToken;

mod conversation;

/// A local client must finish handshake before reserving an open connection for work.
const LOCAL_HELLO_LIMIT: Duration = Duration::from_secs(5);
/// Login prompts are disposable. They never reach conversation storage.
const LOGIN_SLOTS: usize = 4;

struct Daemon {
    chat: Chat,
    login: Mutex<BTreeMap<String, Login>>,
    shutdown: CancellationToken,
    logins: tokio_util::task::TaskTracker,
}
struct Login {
    state: client::settings::LoginState,
    paste: Option<oneshot::Sender<String>>,
    cancel: CancellationToken,
}

pub async fn serve(state: PathBuf) -> Result<(), String> {
    let inventory = crate::inventory(&state);
    serve_owned(&state)
        .await
        .map_err(|error| inventory.scrub(&error))
}

async fn serve_owned(state: &Path) -> Result<(), String> {
    let owner = Chat::take_owner(state)?;
    crate::children::recover(&owner).map_err(string)?;
    let chat = Chat::at(owner.clone());
    chat.reconcile_interrupted().await?;
    let daemon = Arc::new(Daemon {
        chat,
        login: Mutex::default(),
        shutdown: CancellationToken::new(),
        logins: tokio_util::task::TaskTracker::new(),
    });
    let stop = ipc::terminal::shutdown_listener().map_err(string)?;
    let mut listener = owner.listen().map_err(string)?;
    crate::plugins::recover(&daemon.chat).map_err(string)?;
    let endpoint = ipc::path_text(listener.address());
    eprintln!(
        "Chat listening on {}",
        crate::inventory(owner.state()).scrub(&endpoint)
    );
    let mut clients = JoinSet::new();
    tokio::pin!(stop);
    let result = loop {
        tokio::select! {
            result = &mut stop => break result.map_err(string),
            peer = listener.incoming() => match peer {
                Ok(pending) => {
                    let daemon = daemon.clone();
                    clients.spawn(async move {
                        let peer = tokio::select! {
                            peer = tokio::time::timeout(LOCAL_HELLO_LIMIT, pending.authenticate()) => peer,
                            _ = daemon.shutdown.cancelled() => return,
                        };
                        if let Ok(Ok((caller, stream))) = peer {
                            let _ = daemon.handle(&caller, stream).await;
                        }
                    });
                }
                Err(error) => break Err(string(error)),
            },
            Some(result) = clients.join_next() => { crate::task::joined(result).ok(); }
        }
    };
    daemon.shutdown.cancel();
    drop(listener);
    // Never abort admitted RPCs. A write may already be running on a SQLite worker.
    // Closing streams is safe only while waiting for input, or after the operation.
    while let Some(result) = clients.join_next().await {
        crate::task::joined(result).ok();
    }
    // No client owns a turn. Only process shutdown stops admission; drain owned turns/children
    // before the OS releases the state lock and a successor can begin recovery.
    daemon.logins.close();
    daemon.logins.wait().await;
    daemon.chat.close().await;
    daemon.chat.plugins_active.close();
    daemon.chat.plugins_active.wait().await;
    result
}

pub async fn plugin_relay(state: &Path, token: String) -> Result<(), String> {
    crate::plugins::relay::stdio(state, token).await
}

pub async fn relay() -> Result<(), String> {
    let mut daemon = client::connect_account().await.map_err(string)?;
    let mut input = tokio::io::join(tokio::io::stdin(), tokio::io::stdout());
    tokio::io::copy_bidirectional(&mut input, &mut daemon)
        .await
        .map_err(string)?;
    Ok(())
}

impl Daemon {
    async fn handle(self: Arc<Self>, caller: &Caller, mut stream: Stream) -> io::Result<()> {
        // All sessions in this directory belong to its OS owner. Authorize the
        // transport-issued principal before request parsing/dispatch, including Read,
        // Attach and Permission. Neither SSH nor the RPC payload supplies an account.
        self.chat.authorize(caller)?;
        let Some(mut request) = self.receive(&mut stream).await? else {
            return Ok(());
        };
        if request
            .workspace()
            .is_some_and(|workspace| !ipc::is_absolute(workspace))
        {
            return self
                .write(
                    &mut stream,
                    Reply::Failed("A workspace path must be absolute on the Chat host.".into()),
                )
                .await;
        }
        let request = match request {
            Request::Attach { id } => {
                let id = parse_id(&id).map_err(io::Error::other)?;
                return self.follow(stream, &id).await;
            }
            Request::Read { id } => {
                match self
                    .chat
                    .open_snapshot(&parse_id(&id).map_err(io::Error::other)?)
                    .await
                {
                    Ok((snapshot, cursor)) => {
                        let replay = view(snapshot).map_err(io::Error::other)?;
                        return conversation::write_pages(&self, &mut stream, replay, cursor).await;
                    }
                    Err(error) => return self.write(&mut stream, Reply::Failed(error)).await,
                }
            }
            Request::PluginPipe { token } => {
                return crate::plugins::relay::serve(stream, caller, &token, &self.shutdown).await;
            }
            request => request,
        };
        let reply = self.dispatch(request).await.unwrap_or_else(Reply::Failed);
        self.chat.changed.notify_waiters();
        self.write(&mut stream, reply).await
    }

    async fn receive(&self, stream: &mut Stream) -> io::Result<Option<Request>> {
        let exchange = async {
            let hello: Hello = wire::read(stream).await?;
            let revision = (hello.minimum..=hello.maximum)
                .contains(&wire::REVISION)
                .then_some(wire::REVISION);
            wire::write(
                stream,
                &Welcome {
                    minimum: wire::REVISION,
                    maximum: wire::REVISION,
                    revision,
                },
            )
            .await?;
            if revision.is_none() {
                return Ok(None);
            }
            wire::read(stream).await.map(Some)
        };
        tokio::select! {
            biased;
            _ = self.shutdown.cancelled() => Ok(None),
            result = tokio::time::timeout(LOCAL_HELLO_LIMIT, exchange) => result?,
        }
    }

    async fn write(
        &self,
        stream: &mut (impl tokio::io::AsyncWrite + Unpin),
        reply: Reply,
    ) -> io::Result<()> {
        let send = async {
            let inventory = crate::inventory(self.chat.state());
            if inventory.is_empty() {
                return wire::write(stream, &reply).await;
            }
            let mut message = serde_json::to_value(&reply).map_err(io::Error::other)?;
            inventory.scrub_json(&mut message);
            wire::write(stream, &message).await
        };
        tokio::select! {
            result = send => result,
            _ = self.shutdown.cancelled() => Err(io::ErrorKind::Interrupted.into()),
        }
    }

    async fn dispatch(self: &Arc<Self>, request: Request) -> Result<Reply, String> {
        let chat = &self.chat;
        let state = chat.acp_state();
        let optional_place =
            |place: Option<client::Place>| place.map(cast::<_, crate::branches::Place>).transpose();
        let optional_target =
            |target: Option<client::Target>| target.map(cast::<_, chat::ChatTarget>).transpose();
        Ok(match request {
            Request::Projects { launch } => {
                let listed = chat.branches(launch.as_deref()).await?;
                Reply::Projects(client::BranchListing {
                    branches: cast(listed.branches)?,
                    sessions: sessions(listed.sessions)?,
                })
            }
            Request::Sessions { worktree, query } => Reply::Sessions(sessions(
                chat.list(worktree.as_deref(), query.as_deref()).await?,
            )?),
            Request::Create {
                workspace,
                branch,
                target,
            } => Reply::Session(Box::new(session(
                chat.create_for_branch(
                    &workspace,
                    optional_place(branch)?.as_ref(),
                    optional_target(target)?,
                )
                .await?,
            )?)),
            Request::Move { id, workspace } => Reply::Session(Box::new(session(
                chat.set_worktree(&parse_id(&id)?, &workspace, Some(workspace.as_path()))
                    .await
                    .map_err(string)?,
            )?)),
            Request::Remove { id } => Reply::Flag(chat.remove(&parse_id(&id)?).await?),
            Request::Choose { id, target } => Reply::Session(Box::new(session(
                chat.set_target(&parse_id(&id)?, cast(target)?).await?,
            )?)),
            Request::DefaultTarget { workspace, branch } => Reply::DefaultTarget(cast(
                chat.default_target_for(&workspace, optional_place(branch)?.as_ref())
                    .await?,
            )?),
            Request::SetView { id, view } => Reply::Session(Box::new(session(
                chat.set_view(&parse_id(&id)?, cast(view)?).await?,
            )?)),
            Request::MarkSeen { id } => {
                chat.mark_seen(&parse_id(&id)?).await?;
                Reply::Accepted
            }
            Request::Latest { branch } => Reply::Latest(
                chat.latest_for_navigation(&cast(branch)?)
                    .await?
                    .map(session)
                    .transpose()?
                    .map(Box::new),
            ),
            Request::UnavailableCheckout { workspace } => Reply::Latest(
                chat.latest_for_unavailable_checkout(&workspace)
                    .await?
                    .map(session)
                    .transpose()?
                    .map(Box::new),
            ),
            Request::Workspace { branch } => {
                Reply::Workspace(chat.current_worktree(&cast(branch)?).await?)
            }
            Request::Read { .. } | Request::Attach { .. } => {
                unreachable!("replay owns its RPC stream")
            }
            Request::Send { id, text, target } => match chat
                .send(&parse_id(&id)?, text, optional_target(target)?)
                .await
            {
                Ok(()) => Reply::Accepted,
                Err(chat::SendError::TrustRequired(requirement)) => {
                    Reply::TrustRequired(cast(requirement)?)
                }
                Err(error) => return Err(error.to_string()),
            },
            Request::Stop { id } => Reply::Flag(chat.stop(&parse_id(&id)?).await?),
            Request::StopAll => {
                chat.stop_running().await.map_err(|error| match error {
                    chat::StopRunningError::Unreadable(error) => error,
                    chat::StopRunningError::Turns(errors) => errors.join("; "),
                })?;
                Reply::Accepted
            }
            Request::Permission {
                id,
                request,
                choice,
            } => Reply::Flag(
                chat.respond_permission(&parse_id(&id)?, &request, &choice)
                    .await?,
            ),
            Request::Catalog => Reply::AgentCatalog(cast(catalog::list_catalog(state, None)?)?),
            Request::Probe { agent, refresh } => Reply::AgentAvailability(cast(
                catalog::probe_agent(&cast(agent)?, state, None, refresh).await,
            )?),
            Request::AgentSave {
                agent,
                secrets,
                remove_secrets,
            } => {
                let secrets = secrets
                    .into_iter()
                    .map(|(key, value)| {
                        catalog::SecretEnvValue::parse(&value).map(|value| (key, value))
                    })
                    .collect::<Result<_, _>>()?;
                Reply::CustomAgent(cast(
                    catalog::save_custom_agent(state, None, cast(agent)?, secrets, &remove_secrets)
                        .await?,
                )?)
            }
            Request::AgentRemove { agent } => {
                Reply::Flag(catalog::remove_custom_agent(state, None, &cast(agent)?).await?)
            }
            Request::Registry => Reply::Registry(cast(catalog::discover_registry().await?)?),
            Request::Install { spec } => {
                let mut runtimes = chat.state().as_os_str().to_owned();
                runtimes.push(".runtimes");
                Reply::CustomAgent(cast(
                    catalog::install_registry_agent(state, Path::new(&runtimes), None, cast(spec)?)
                        .await?,
                )?)
            }
            Request::TrustList => Reply::TrustList(cast(chat.list_trust()?)?),
            Request::TrustCheck { agent, workspace } => {
                let id = cast(agent)?;
                let state = chat.acp_state().clone();
                match crate::task::blocking(move || {
                    artifactize_acp::transport::verify_launch(&state, &workspace, &id)
                })
                .await??
                {
                    Ok(_) => Reply::Flag(true),
                    Err(required) => Reply::TrustRequired(Box::new(cast(required)?)),
                }
            }
            Request::TrustGrant {
                agent,
                workspace,
                scope,
                fingerprint,
            } => Reply::Trusted(cast(
                chat.trust_workspace(
                    &workspace,
                    &cast(agent)?,
                    &cast(scope)?,
                    &cast(fingerprint)?,
                )
                .await?,
            )?),
            Request::TrustRevoke { agent, scope } => Reply::Flag(
                chat.revoke_trust(&cast(agent)?, &cast::<_, trust::TrustScope>(scope)?)
                    .await?,
            ),
            Request::AntigravityStatus => Reply::Antigravity(antigravity_status(
                antigravity::status(&crate::inventory(chat.state())).await,
            )),
            Request::AntigravityLogout => {
                let inventory = crate::inventory(chat.state());
                antigravity::logout(&inventory).await?;
                Reply::Antigravity(antigravity_status(antigravity::status(&inventory).await))
            }
            Request::AntigravityLoginStart => Reply::String(self.login_start()?),
            Request::AntigravityLoginState { id } => {
                Reply::Login(self.with_login(&id, |login| login.state.clone())?)
            }
            Request::AntigravityLoginPaste { id, code } => {
                Reply::Flag(self.with_login(&id, |login| {
                    login
                        .paste
                        .take()
                        .is_some_and(|paste| paste.send(code).is_ok())
                })?)
            }
            Request::AntigravityLoginCancel { id } => {
                self.with_login(&id, |login| login.cancel.cancel())?;
                Reply::Accepted
            }
            Request::PluginPipe { .. } => unreachable!("MCP plugin pipe owns its stream"),
            Request::Plugins => Reply::Plugins(crate::plugins::load(chat.owner())?),
            Request::ConfigurePlugins { plugins } => {
                crate::plugins::save(chat.owner(), &plugins)?;
                Reply::Accepted
            }
        })
    }

    fn login_start(self: &Arc<Self>) -> Result<String, String> {
        use client::settings::LoginState;
        let mut slots = self.login.lock().expect("Chat sign-in slots");
        slots.retain(|_, slot| {
            !matches!(
                slot.state,
                LoginState::Completed | LoginState::Failed { .. }
            )
        });
        if slots.len() >= LOGIN_SLOTS {
            return Err("Too many pending sign-ins.".into());
        }
        let id = agent::uuid()?;
        let (paste, pasted) = oneshot::channel();
        let cancel = self.shutdown.child_token();
        slots.insert(
            id.clone(),
            Login {
                state: LoginState::Waiting,
                paste: Some(paste),
                cancel: cancel.clone(),
            },
        );
        let connection = self.clone();
        let task_id = id.clone();
        self.logins.spawn(async move {
            let inventory = crate::inventory(connection.chat.state());
            let result = tokio::select! {
                result = antigravity::login_with(pasted, &inventory, |prompt| {
                    let _ = connection.with_login(&task_id, |login| login.state = LoginState::Prompt { url: prompt.url.to_string() });
                }) => result,
                _ = cancel.cancelled() => Err("Sign-in was cancelled.".into()),
            };
            let _ = connection.with_login(&task_id, |login| {
                login.paste = None;
                login.state = match result {
                    Ok(()) => LoginState::Completed,
                    Err(message) => LoginState::Failed { message },
                };
            });
        });
        Ok(id)
    }

    fn with_login<T>(
        &self,
        id: &str,
        use_login: impl FnOnce(&mut Login) -> T,
    ) -> Result<T, String> {
        self.login
            .lock()
            .expect("Chat sign-in slots")
            .get_mut(id)
            .map(use_login)
            .ok_or_else(|| "No pending sign-in with that id.".into())
    }

    async fn follow(&self, stream: Stream, id: &SessionId) -> io::Result<()> {
        let (mut input, mut output) = tokio::io::split(stream);
        let mut closed = [0u8; 1];
        let observe = conversation::follow(self, &mut output, id);
        tokio::pin!(observe);
        tokio::select! { result = &mut observe => result, _ = input.read(&mut closed) => Ok(()), _ = self.shutdown.cancelled() => Ok(()) }
    }
}

fn antigravity_status(status: antigravity::Status) -> client::settings::AntigravityStatus {
    use client::settings::AntigravityState as State;
    let state = match status.state {
        antigravity::State::Missing => State::Missing,
        antigravity::State::TooOld { error } => State::TooOld { error },
        antigravity::State::SignedOut => State::SignedOut,
        antigravity::State::SignedIn { account } => State::SignedIn { account },
        antigravity::State::Quota { error } => State::Quota { error },
        antigravity::State::RateLimited { error } => State::RateLimited { error },
        antigravity::State::Failed { error } => State::Failed { error },
    };
    client::settings::AntigravityStatus {
        path: status.path,
        version: status.version,
        required_version: status.required_version,
        state,
    }
}

fn string(error: impl std::fmt::Display) -> String {
    error.to_string()
}
fn parse_id(id: &client::SessionId) -> Result<SessionId, String> {
    id.as_str().parse()
}
fn cast<T: Serialize, U: DeserializeOwned>(value: T) -> Result<U, String> {
    serde_json::from_value(serde_json::to_value(value).map_err(string)?).map_err(string)
}
fn sessions(saved: Vec<chat::Session>) -> Result<Vec<client::Session>, String> {
    saved.into_iter().map(session).collect()
}
fn session(saved: chat::Session) -> Result<client::Session, String> {
    Ok(client::Session {
        id: saved.id.as_str().parse()?,
        branch: cast(saved.branch())?,
        label: cast(saved.label())?,
        outcome: cast(saved.outcome())?,
        unseen: saved.unseen(),
        title: saved.title,
        worktree: saved.worktree,
        repository: cast(saved.repository)?,
        target: cast(saved.target)?,
        view: cast(saved.view)?,
        created_at: saved.created_at.to_string(),
        updated_at: saved.updated_at.to_string(),
        running: saved.running,
        waiting_permission: saved.waiting_permission,
        unavailable: saved.unavailable,
    })
}
fn view(saved: chat::View) -> Result<client::View, String> {
    Ok(client::View {
        session: session(saved.session)?,
        turns: cast(saved.turns)?,
        live_config_options: cast(saved.live_config_options)?,
        handoff_from: saved.handoff_from,
    })
}
