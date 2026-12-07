//! Local OS-authenticated RPC server. The lock encloses recovery, every state operation and
//! listener lifetime. SSH relays bytes to exactly this endpoint as the already authenticated user.
use crate::{
    agent,
    chat::{self, Chat},
    types::SessionId,
};
use artifactize_acp::{catalog, sign_in, trust};
use artifactize_chat_client as client;
use client::{
    Reply, Request,
    platform::{self as ipc, Caller, Stream},
    wire::{self, Hello, Welcome},
};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
    future::{Future, pending},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    sync::oneshot,
    task::JoinSet,
    time::{self, Instant, MissedTickBehavior},
};
use tokio_util::sync::CancellationToken;

mod conversation;
#[cfg(test)]
mod tests;

/// A local client must finish handshake before reserving an open connection for work.
const LOCAL_HELLO_LIMIT: Duration = Duration::from_secs(5);
/// Keep the daemon ready between nearby requests, but retire it when nobody needs it.
const IDLE_LIMIT: Duration = Duration::from_secs(3 * 60);
/// Detect an abandoned state directory independently of client and work activity.
const STATE_CHECK: Duration = Duration::from_secs(1);
/// Login prompts are disposable. They never reach conversation storage.
const LOGIN_SLOTS: usize = 4;

struct Daemon {
    chat: Chat,
    login: Mutex<BTreeMap<String, Login>>,
    shutdown: CancellationToken,
}
struct Login {
    state: client::settings::LoginState,
    paste: Option<oneshot::Sender<String>>,
    cancel: CancellationToken,
}

pub async fn serve(state: PathBuf) -> Result<(), String> {
    let inventory = crate::inventory(&state);
    let result = async {
        let stop = ipc::terminal::shutdown_listener().map_err(string)?;
        let profile = ipc::default_profile();
        let (daemon, listener) = Daemon::open(&state, profile.as_deref()).await?;
        let endpoint = ipc::path_text(listener.address());
        eprintln!(
            "Chat listening on {}",
            crate::inventory(daemon.chat.state()).scrub(&endpoint)
        );
        daemon.run(listener, IDLE_LIMIT, stop).await
    }
    .await;
    result.map_err(|error| inventory.scrub(&error))
}

pub async fn plugin_relay(state: &Path, token: String) -> Result<(), String> {
    crate::plugins::relay::stdio(state, token).await
}

pub async fn relay() -> Result<(), String> {
    let mut input = tokio::io::join(tokio::io::stdin(), tokio::io::stdout());
    let hello: Hello = wire::read(&mut input).await.map_err(string)?;
    // Retry locally before forwarding Welcome. Once SSH can send a request, the relay
    // just copies bytes to its admitted connection and never replays application data.
    let (mut daemon, welcome) = client::connect_account(hello).await.map_err(string)?;
    wire::write(&mut input, &welcome).await.map_err(string)?;
    if welcome.revision.is_none() {
        return Ok(());
    }
    tokio::io::copy_bidirectional(&mut input, &mut daemon)
        .await
        .map_err(string)?;
    Ok(())
}

impl Daemon {
    async fn open(
        state: &Path,
        profile: Option<&Path>,
    ) -> Result<(Arc<Self>, ipc::Listener), String> {
        let owner = Chat::take_owner(state, profile)?;
        crate::children::recover(&owner).map_err(string)?;
        let chat = Chat::at(owner.clone());
        chat.reconcile_interrupted().await?;
        let listener = owner.listen().map_err(string)?;
        crate::plugins::recover(&chat).map_err(string)?;
        Ok((
            Arc::new(Self {
                chat,
                login: Mutex::default(),
                shutdown: CancellationToken::new(),
            }),
            listener,
        ))
    }

    async fn run(
        self: Arc<Self>,
        mut listener: ipc::Listener,
        idle_limit: Duration,
        stop: impl Future<Output = io::Result<()>>,
    ) -> Result<(), String> {
        let mut clients = JoinSet::new();
        let mut state_check = time::interval(STATE_CHECK);
        state_check.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut deadline = None;
        tokio::pin!(stop);
        let result = loop {
            let busy = !clients.is_empty() || !self.chat.work.is_empty();
            if busy {
                deadline = None;
            } else {
                // New work can originate only in an admitted client or a tracked job.
                deadline.get_or_insert_with(|| Instant::now() + idle_limit);
            }
            let idle = async {
                match deadline {
                    Some(at) => time::sleep_until(at).await,
                    None => pending().await,
                }
            };
            tokio::select! {
                biased;
                result = &mut stop => break result.map_err(string),
                _ = state_check.tick() => {
                    if !self.chat.owner().state_is_present() {
                        break Ok(());
                    }
                }
                Some(result) = clients.join_next() => { crate::task::joined(result).ok(); }
                peer = listener.incoming() => match peer {
                    Ok(pending) => {
                        let daemon = self.clone();
                        clients.spawn(async move {
                            let peer = tokio::select! {
                                peer = time::timeout(LOCAL_HELLO_LIMIT, pending.authenticate()) => peer,
                                _ = daemon.shutdown.cancelled() => return,
                            };
                            if let Ok(Ok((caller, stream))) = peer {
                                let _ = daemon.handle(&caller, stream).await;
                            }
                        });
                    }
                    Err(error) => break Err(string(error)),
                },
                _ = self.chat.work.wait(), if clients.is_empty() && busy => {}
                // A ready listener wins over expiry. A client racing the final poll may
                // lose its transport, but cannot have received Welcome or sent a request.
                _ = idle => break Ok(()),
            }
        };
        artifactize_acp::platform::e2e_trace::flush_failed_fixture();
        self.shutdown.cancel();
        drop(listener);
        // Never abort admitted RPCs. A write may already be running on a SQLite worker.
        // Close admission, settle work and release the DB before a successor can recover.
        while let Some(result) = clients.join_next().await {
            crate::task::joined(result).ok();
        }
        result.and(self.chat.close().await)
    }

    async fn handle(self: Arc<Self>, caller: &Caller, mut stream: Stream) -> io::Result<()> {
        // All sessions in this directory belong to its OS owner. Authorize the
        // transport-issued principal before request parsing/dispatch, including Read,
        // Attach and Permission. Neither SSH nor the RPC payload supplies an account.
        self.chat.authorize(caller)?;
        let Some((revision, mut request)) = self.receive(&mut stream).await? else {
            return Ok(());
        };
        if revision < request.required_revision() {
            return self
                .write(
                    &mut stream,
                    Reply::Failed("Update the Chat client to send that request.".into()),
                )
                .await;
        }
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
                return self.follow(stream, &id, revision).await;
            }
            Request::Read { id } => {
                match self
                    .chat
                    .open_snapshot(&parse_id(&id).map_err(io::Error::other)?)
                    .await
                {
                    Ok((snapshot, cursor)) => {
                        let replay = view(snapshot).map_err(io::Error::other)?;
                        return conversation::write_pages(
                            &self,
                            &mut stream,
                            replay,
                            cursor,
                            revision,
                        )
                        .await;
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

    async fn receive(&self, stream: &mut Stream) -> io::Result<Option<(u16, Request)>> {
        let exchange = async {
            let hello: Hello = wire::read(stream).await?;
            let revision = wire::agreed(hello.minimum, hello.maximum);
            wire::write(
                stream,
                &Welcome {
                    minimum: wire::MINIMUM_REVISION,
                    maximum: wire::REVISION,
                    revision,
                },
            )
            .await?;
            let Some(revision) = revision else {
                return Ok(None);
            };
            let request = wire::read(stream).await?;
            Ok(Some((revision, request)))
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
            Request::OpenProject { folder } => {
                Reply::Project(cast(chat.open_project(&folder).await?)?)
            }
            Request::Sessions {
                worktree,
                query,
                with_archived,
            } => Reply::Sessions(sessions(
                chat.list(worktree.as_deref(), query.as_deref(), with_archived)
                    .await?,
            )?),
            Request::AgentSessions { workspace } => {
                Reply::AgentSessions(chat.agent_sessions(&workspace).await?)
            }
            Request::OpenAgentSession {
                workspace,
                agent,
                id,
            } => {
                match chat
                    .open_agent_session(&workspace, &cast(agent)?, &parse_id(&id)?)
                    .await
                {
                    Ok(saved) => Reply::Session(Box::new(session(saved)?)),
                    Err(artifactize_acp::Problem::TrustRequired(requirement)) => {
                        Reply::TrustRequired(Box::new(cast(requirement)?))
                    }
                    Err(error) => return Err(error.to_string()),
                }
            }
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
            Request::CreateDefault { workspace, branch } => Reply::Session(Box::new(session(
                chat.create_default(&workspace, optional_place(branch)?.as_ref())
                    .await?,
            )?)),
            Request::Prespawn { id } => {
                chat.prespawn(&parse_id(&id)?);
                Reply::Accepted
            }
            Request::Move { id, workspace } => Reply::Session(Box::new(session(
                chat.set_worktree(&parse_id(&id)?, &workspace, Some(workspace.as_path()))
                    .await
                    .map_err(string)?,
            )?)),
            Request::Remove { id } => Reply::Flag(chat.remove(&parse_id(&id)?).await?),
            Request::Rename { id, name } => Reply::Session(Box::new(session(
                chat.rename(&parse_id(&id)?, name.as_deref()).await?,
            )?)),
            Request::CreateSide { id } => {
                Reply::Session(Box::new(session(chat.create_side(&parse_id(&id)?).await?)?))
            }
            Request::SideChats { id } => {
                Reply::Sessions(sessions(chat.side_chats(&parse_id(&id)?).await?)?)
            }
            Request::Shelve { id, shelf } => Reply::Session(Box::new(session(
                chat.shelve(&parse_id(&id)?, cast(shelf)?).await?,
            )?)),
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
            Request::Send {
                id,
                text,
                target,
                attachments,
            } => match chat
                .send(&parse_id(&id)?, text, attachments, optional_target(target)?)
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
            Request::AnswerQuestion {
                id,
                request,
                answers,
            } => Reply::Flag(chat.answer_question(&parse_id(&id)?, &request, answers)?),
            Request::Catalog => Reply::AgentCatalog(cast(catalog::list_catalog(state, None)?)?),
            Request::CachedAgentCatalogues => {
                Reply::AgentCatalogues(cast(chat.agent_catalogues().await?)?)
            }
            Request::McpSettings { plugin, project } => {
                Reply::McpSettings(chat.receipts().mcp_settings(plugin, project).await?)
            }
            Request::McpAdd { server } => {
                Reply::McpServer(chat.receipts().save_mcp(None, server).await?)
            }
            Request::McpEdit { name, server } => {
                Reply::McpServer(chat.receipts().save_mcp(Some(name), server).await?)
            }
            Request::McpRemove { name } => Reply::Flag(chat.receipts().remove_mcp(name).await?),
            Request::McpSetEnabled { name, enabled } => {
                Reply::McpServer(chat.receipts().enable_mcp(name, enabled).await?)
            }
            Request::McpSetPluginEnabled {
                name,
                project,
                enabled,
            } => {
                chat.receipts()
                    .enable_mcp_plugin(name, project, enabled)
                    .await?;
                Reply::Accepted
            }
            Request::Probe { agent, refresh } => Reply::AgentAvailability(cast(
                chat.probe_agent(&cast(agent)?, None, refresh).await,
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
            Request::Install { spec } => Reply::CustomAgent(cast(
                catalog::install_registry_agent(state, &runtimes(chat), None, cast(spec)?).await?,
            )?),
            Request::TrustList => Reply::TrustList(cast(chat.list_trust()?)?),
            Request::TrustCheck { agent, workspace } => {
                let id = cast(agent)?;
                let state = chat.acp_state().clone();
                match crate::task::blocking(move || {
                    artifactize_acp::transport::verify_launch(&state, &workspace, &id)
                        .map_err(|error| error.to_string())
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
            Request::UpdateAgent { agent, repo } => Reply::AgentVersion(
                chat.update_agent(&cast(agent)?, repo.as_deref(), &self.shutdown)
                    .await?,
            ),
            Request::SignInStatus { agent, repo } => {
                let agent = cast(agent)?;
                let _access = chat.agent_read(&agent).await;
                Reply::SignIn(sign_in_status(
                    sign_in::status(
                        &agent,
                        state,
                        repo.as_deref(),
                        &crate::inventory(chat.state()),
                    )
                    .await,
                ))
            }
            Request::SignOut { agent, repo } => {
                let inventory = crate::inventory(chat.state());
                let agent = cast(agent)?;
                let _access = chat.agent_read(&agent).await;
                sign_in::logout(&agent, state, repo.as_deref(), &inventory).await?;
                Reply::SignIn(sign_in_status(
                    sign_in::status(&agent, state, repo.as_deref(), &inventory).await,
                ))
            }
            Request::SignInStart {
                agent,
                repo,
                method,
            } => Reply::String(self.login_start(cast(agent)?, repo, method)?),
            Request::SignInState { id } => {
                Reply::Login(self.with_login(&id, |login| login.state.clone())?)
            }
            Request::SignInPaste { id, code } => Reply::Flag(self.with_login(&id, |login| {
                login
                    .paste
                    .take()
                    .is_some_and(|paste| paste.send(code).is_ok())
            })?),
            Request::SignInCancel { id } => {
                self.with_login(&id, |login| login.cancel.cancel())?;
                Reply::Accepted
            }
            Request::PluginPipe { .. } => unreachable!("MCP plugin pipe owns its stream"),
            Request::Plugins => Reply::Plugins(crate::plugins::load(chat.owner())?),
            Request::Usage => {
                let names: std::collections::BTreeMap<String, String> =
                    catalog::list_catalog(state, None)?
                        .into_iter()
                        .map(|entry| (entry.id.as_str().to_owned(), entry.name))
                        .collect();
                Reply::Usage(Box::new(
                    chat.usage(|agent| {
                        names
                            .get(agent)
                            .cloned()
                            .unwrap_or_else(|| agent.to_owned())
                    })
                    .await?,
                ))
            }
            Request::SessionUsage { id } => {
                Reply::SessionUsage(Box::new(chat.session_usage(&parse_id(&id)?).await?))
            }
            Request::ConfigurePlugins { plugins } => {
                crate::plugins::save(chat.owner(), &plugins)?;
                Reply::Accepted
            }
        })
    }

    fn login_start(
        self: &Arc<Self>,
        agent: artifactize_acp::AgentId,
        repo: Option<std::path::PathBuf>,
        method: Option<String>,
    ) -> Result<String, String> {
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
        self.chat.work.spawn(async move {
            let inventory = crate::inventory(connection.chat.state());
            let result = tokio::select! {
                result = async {
                    let _access = connection.chat.agent_read(&agent).await;
                    match &method {
                        // The agent signs itself in over ACP and opens what it needs itself.
                        Some(method) => sign_in::authenticate(&agent, method, connection.chat.acp_state(), repo.as_deref(), &inventory, cancel.clone()).await,
                        None => sign_in::login_with(&agent, repo.as_deref(), pasted, &inventory, |prompt| {
                            let _ = connection.with_login(&task_id, |login| login.state = LoginState::Prompt { url: prompt.url.to_string(), by_hand: prompt.by_hand });
                        }).await,
                    }
                } => result,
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

    async fn follow(&self, stream: Stream, id: &SessionId, revision: u16) -> io::Result<()> {
        let (mut input, mut output) = tokio::io::split(stream);
        let mut closed = [0u8; 1];
        let observe = conversation::follow(self, &mut output, id, revision);
        tokio::pin!(observe);
        tokio::select! { result = &mut observe => result, _ = input.read(&mut closed) => Ok(()), _ = self.shutdown.cancelled() => Ok(()) }
    }
}

/// Where a pinned Registry agent install goes: beside the Chat state.
fn runtimes(chat: &Chat) -> std::path::PathBuf {
    let mut runtimes = chat.state().as_os_str().to_owned();
    runtimes.push(".runtimes");
    runtimes.into()
}

fn sign_in_status(status: sign_in::Status) -> client::settings::SignInStatus {
    use client::settings::SignInState as State;
    let state = match status.state {
        sign_in::State::Missing => State::Missing,
        sign_in::State::TooOld { error } => State::TooOld { error },
        sign_in::State::SignedOut => State::SignedOut,
        sign_in::State::SignedIn { account } => State::SignedIn { account },
        sign_in::State::Quota { error } => State::Quota { error },
        sign_in::State::RateLimited { error } => State::RateLimited { error },
        sign_in::State::Failed { error } => State::Failed { error },
    };
    client::settings::SignInStatus {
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
    let mcp = saved.acp_binding.as_ref()
        .filter(|binding| binding.worktree == saved.worktree && matches!(&saved.target, Some(chat::ChatTarget::Acp { agent, .. }) if agent == &binding.agent_id))
        .and_then(|binding| binding.mcp.clone());
    Ok(client::Session {
        id: saved.id.as_str().parse()?,
        branch: cast(saved.branch())?,
        label: cast(saved.label())?,
        outcome: cast(saved.outcome())?,
        unseen: saved.unseen(),
        title: saved.shown_title().to_owned(),
        name: saved.name,
        shelf: cast(saved.shelf)?,
        worktree: saved.worktree,
        repository: cast(saved.repository)?,
        target: cast(saved.target)?,
        view: cast(saved.view)?,
        created_at: saved.created_at.to_string(),
        updated_at: saved.updated_at.to_string(),
        running: saved.running,
        waiting_permission: saved.waiting_permission,
        unavailable: saved.unavailable,
        mcp,
        side_of: saved
            .side_of
            .map(|main| main.as_str().parse())
            .transpose()?,
    })
}
fn view(saved: chat::View) -> Result<client::View, String> {
    let agent = cast(&saved.session.agent_state)?;
    Ok(client::View {
        session: session(saved.session)?,
        turns: cast(saved.turns)?,
        live_config_options: cast(saved.live_config_options)?,
        agent,
        handoff_from: saved.handoff_from,
    })
}
