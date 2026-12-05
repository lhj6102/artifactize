//! The Chat daemon as this app reaches it: through the Chat client seam only
//! (DS-CHAT-BY-CLIENT). The client starts the bundled daemon when none runs; the app reads no
//! Chat state of its own and keeps nothing a restart would need.
use super::{RunOrigin, plugin, run_link, session_key};
use crate::ids::SessionKey;
use artifactize_chat_client::{self as client, Follow, Reply, Request, SessionId};
use artifactize_core::types::RunId;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// How long a lost attachment waits before attaching again, as after a daemon restart.
const REATTACH: Duration = Duration::from_secs(1);

type Notify = Arc<dyn Fn(SessionKey) + Send + Sync>;

/// What a session row shows; a change to it is a change the Pane must read.
type Listed = BTreeMap<SessionId, String>;

pub(crate) struct Chat {
    client: Result<client::Client, String>,
    cli: Result<PathBuf, String>,
    /// The Verify state this app shows: its Runs are the ones Chat's MCP server starts.
    verify_state: PathBuf,
    plugin: tokio::sync::OnceCell<()>,
    /// Whether this app has used Chat: until it has, nothing here starts the daemon.
    used: AtomicBool,
    notify: OnceLock<Notify>,
    followed: Mutex<Option<(SessionId, tauri::async_runtime::JoinHandle<()>)>>,
    listed: tokio::sync::Mutex<Option<Listed>>,
    /// Which session a Run was started from, by the conversations as they were read.
    origins: Mutex<BTreeMap<RunId, (String, Option<RunOrigin>)>>,
}

impl Chat {
    /// Chat for the Verify state `state`: its own state beside it, or `chat_state` when the
    /// launch names one; its daemon and MCP server the ones this install brings.
    pub fn new(state: &Path, chat_state: Option<&Path>) -> Self {
        let runtimes = crate::runtimes::Runtimes::locate();
        let client = match chat_state {
            Some(chat_state) => Ok(client::Client::local(chat_state.to_owned())),
            None => client::Client::for_profile(state).map_err(|error| error.to_string()),
        }
        .and_then(|client| {
            // The daemon launches host tools, not programs in the desktop bundle.
            Ok(client.with_daemon(
                runtimes.daemon.clone()?,
                artifactize_tools::environment::user(),
            ))
        });
        Self {
            client,
            cli: runtimes.cli,
            verify_state: state.to_owned(),
            plugin: tokio::sync::OnceCell::new(),
            used: AtomicBool::new(false),
            notify: OnceLock::new(),
            followed: Mutex::default(),
            listed: tokio::sync::Mutex::default(),
            origins: Mutex::default(),
        }
    }

    /// Where a changed session is announced: once, when the app's window is set up.
    pub fn on_change(&self, notify: impl Fn(SessionKey) + Send + Sync + 'static) {
        let _ = self.notify.set(Arc::new(notify));
    }

    /// Whether this app has used Chat: what Chat alone knows is asked for from then on.
    pub fn in_use(&self) -> bool {
        self.used.load(Ordering::Acquire)
    }

    /// One request to a daemon that already runs, before this app has used Chat; `None` when
    /// none does. Looking something up never starts Chat for a person who has not used it.
    async fn look_up(&self, request: Request) -> Option<Reply> {
        if self.in_use() {
            return self.call(request).await.ok();
        }
        let client = self.client.as_ref().ok()?;
        client.call_if_running(request).await.ok().flatten()
    }

    pub fn verify_state(&self) -> &Path {
        &self.verify_state
    }

    /// One request to the daemon. Preparing or sending a turn needs the default plugin; existing sessions
    /// can still be read and their turns stopped if setup fails.
    pub async fn call(&self, request: Request) -> Result<Reply, String> {
        let client = self.client.as_ref().map_err(Clone::clone)?;
        self.used.store(true, Ordering::Release);
        if matches!(&request, Request::Send { .. } | Request::Prespawn { .. }) {
            self.plugin
                .get_or_try_init(|| self.configure(client))
                .await
                .map_err(|error| {
                    format!("Cannot configure the Artifactize plugin for Chat: {error}")
                })?;
        }
        client
            .call(request)
            .await
            .map_err(|error| error.to_string())
    }

    /// The client itself, for work that outlives one command, such as a sign-in.
    pub fn client(&self) -> Result<client::Client, String> {
        self.used.store(true, Ordering::Release);
        self.client.clone()
    }

    /// Configure the Artifactize MCP server and skills as Chat's plugin, the way any plugin
    /// is configured (DS-DEFAULT-PLUGIN).
    async fn configure(&self, client: &client::Client) -> Result<(), String> {
        let ours = plugin::artifactize(self.cli.as_ref()?, &self.verify_state)?;
        let Reply::Plugins(configured) = client
            .call(Request::Plugins)
            .await
            .map_err(|error| error.to_string())?
        else {
            return Err(unexpected());
        };
        if let Some(plugins) = plugin::merged(&configured, ours)
            && !matches!(
                client
                    .call(Request::ConfigurePlugins { plugins })
                    .await
                    .map_err(|error| error.to_string())?,
                Reply::Accepted
            )
        {
            return Err(unexpected());
        }
        Ok(())
    }

    /// Read the shown session and follow it. The attachment's replay also invalidates this
    /// read: a turn may have changed since the snapshot was taken (CC-ATTACH).
    pub async fn open(&self, id: SessionId) -> Result<client::View, String> {
        let Reply::View(view) = self.call(Request::Read { id: id.clone() }).await? else {
            return Err(unexpected());
        };
        self.follow(&id);
        Ok(*view)
    }

    fn follow(&self, id: &SessionId) {
        let (Ok(client), Some(notify)) = (&self.client, self.notify.get()) else {
            return;
        };
        let mut followed = self.followed.lock().expect("Chat follow lock");
        if followed.as_ref().is_some_and(|(shown, _)| shown == id) {
            return;
        }
        if let Some((_, previous)) = followed.take() {
            previous.abort();
        }
        let (client, notify, shown) = (client.clone(), notify.clone(), id.clone());
        let task = tauri::async_runtime::spawn(async move {
            let id = shown;
            let key = session_key(&id);
            loop {
                if let Ok(mut attached) = client.attach(id.clone()).await {
                    while let Ok(change) = attached.next().await {
                        notify(key.clone());
                        if matches!(change, Follow::Removed) {
                            return;
                        }
                    }
                }
                tokio::time::sleep(REATTACH).await;
            }
        });
        *followed = Some((id.clone(), task));
    }

    /// Stop following: the window is closing.
    pub fn close(&self) {
        if let Some((_, task)) = self.followed.lock().expect("Chat follow lock").take() {
            task.abort();
        }
    }

    /// The sessions whose row changed since the last call, once this app has used Chat: a turn
    /// another client started or that ended while its session was not shown (J-LIVE).
    pub async fn changed_sessions(&self) -> Vec<SessionKey> {
        if !self.used.load(Ordering::Acquire) {
            return Vec::new();
        }
        let Ok(Reply::Sessions(sessions)) = self
            .call(Request::Sessions {
                worktree: None,
                query: None,
                with_archived: true,
            })
            .await
        else {
            return Vec::new();
        };
        let now: Listed = sessions
            .iter()
            .map(|session| {
                let row = serde_json::to_string(session).unwrap_or_default();
                (session.id.clone(), row)
            })
            .collect();
        let mut listed = self.listed.lock().await;
        let Some(before) = listed.replace(now.clone()) else {
            return Vec::new();
        };
        before
            .keys()
            .chain(now.keys())
            .filter(|id| before.get(*id) != now.get(*id))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .map(session_key)
            .collect()
    }

    /// Stop every running turn as the app quits (J-QUIT). Before this app used Chat, and when
    /// the daemon cannot be reached, there is nothing it could stop.
    pub async fn stop_all(&self) -> Result<(), String> {
        let Ok(client) = &self.client else {
            return Ok(());
        };
        if !self.used.load(Ordering::Acquire) {
            return Ok(());
        }
        match client.call_if_running(Request::StopAll).await {
            Ok(_) => Ok(()),
            Err(client::Error::Refused(error)) => Err(error),
            Err(error) => {
                eprintln!("Could not reach Chat to stop its turns: {error}");
                Ok(())
            }
        }
    }

    /// The session whose conversation refers to `run`, even if the session has since moved
    /// to another checkout or been archived (J-RUN-ORIGIN), under the name it has now; none
    /// once that session is removed. Chat is asked only when it runs.
    pub async fn run_origin(&self, run: &RunId) -> Option<RunOrigin> {
        let Some(Reply::Sessions(mut sessions)) = self
            .look_up(Request::Sessions {
                worktree: None,
                query: None,
                with_archived: true,
            })
            .await
        else {
            return self.known_origin(run);
        };
        sessions.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
        let stamp = sessions
            .iter()
            .map(|session| format!("{}@{}", session.id, session.updated_at))
            .collect::<Vec<_>>()
            .join(",");
        let known = self.origins.lock().expect("Run origins").get(run).cloned();
        match known {
            Some((_, Some(RunOrigin::Chat { session_id, .. }))) => {
                // A renamed session keeps its Runs under its new name; a removed one is looked
                // for again, and is not found.
                if let Some(origin) = sessions
                    .iter()
                    .find(|session| session_key(&session.id) == session_id)
                    .map(|session| RunOrigin::Chat {
                        session_id,
                        title: session.title.clone(),
                    })
                {
                    self.origins
                        .lock()
                        .expect("Run origins")
                        .insert(run.clone(), (stamp, Some(origin.clone())));
                    return Some(origin);
                }
            }
            Some((_, Some(origin))) => return Some(origin),
            Some((seen, None)) if seen == stamp => return None,
            _ => {}
        }
        let mut origin = None;
        for session in sessions {
            let Some(Reply::View(view)) = self.look_up(Request::Read { id: session.id }).await
            else {
                continue;
            };
            let refers = view
                .turns
                .iter()
                .flat_map(|turn| &turn.blocks)
                .any(|block| run_link::runs(block).contains(run));
            if refers {
                origin = Some(RunOrigin::Chat {
                    session_id: session_key(&view.session.id),
                    title: view.session.title,
                });
                break;
            }
        }
        self.origins
            .lock()
            .expect("Run origins")
            .insert(run.clone(), (stamp, origin.clone()));
        origin
    }

    /// The origin last found for `run`, without asking the daemon.
    pub fn known_origin(&self, run: &RunId) -> Option<RunOrigin> {
        self.origins
            .lock()
            .expect("Run origins")
            .get(run)
            .and_then(|(_, origin)| origin.clone())
    }
}

pub(crate) fn unexpected() -> String {
    "The Chat daemon answered with an unexpected reply.".into()
}

#[cfg(test)]
mod tests;
