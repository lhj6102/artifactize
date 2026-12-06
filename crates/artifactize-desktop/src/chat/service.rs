//! The Chat daemon as this app reaches it: through the Chat client seam only
//! (DS-CHAT-BY-CLIENT). The client starts the bundled daemon when none runs; the app reads no
//! Chat state of its own and keeps nothing a restart would need.
use super::{
    RunOrigin, plugin, run_link, session_key,
    signals::{Board, ChatAttention},
};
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
type Tell = Arc<dyn Fn(ChatAttention) + Send + Sync>;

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
    /// The sessions followed and what the bar's Chat count says of them.
    watch: Arc<Watch>,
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
            watch: Arc::default(),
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

    /// One request to the daemon. Opening an ACP session needs the default plugin; saved
    /// Chat transcripts can still be read and their turns stopped if setup fails.
    pub async fn call(&self, request: Request) -> Result<Reply, String> {
        let client = self.client.as_ref().map_err(Clone::clone)?;
        self.used.store(true, Ordering::Release);
        if matches!(
            &request,
            Request::Send { .. } | Request::Prespawn { .. } | Request::OpenAgentSession { .. }
        ) {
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

    /// Where the bar's Chat count and the turns that end or wait are told: once, when the
    /// app's window is set up (J-CHAT-ATTENTION).
    pub fn on_attention(&self, tell: impl Fn(ChatAttention) + Send + Sync + 'static) {
        let _ = self.watch.tell.set(Arc::new(tell));
    }

    /// Read the shown session and follow it. The attachment's replay also invalidates this
    /// read: a turn may have changed since the snapshot was taken (CC-ATTACH).
    pub async fn open(&self, id: SessionId) -> Result<client::View, String> {
        let Reply::View(view) = self.call(Request::Read { id: id.clone() }).await? else {
            return Err(unexpected());
        };
        self.observe(std::slice::from_ref(&view.session), false);
        self.follow(&id, true);
        Ok(*view)
    }

    /// Read the side chat the shown session's panel shows and follow it as the shown session is
    /// followed, beside it (J-CHAT-SIDE); `None` when the panel closes, which stops following
    /// it once its turn, if any, has ended.
    pub async fn open_side(&self, id: Option<SessionId>) -> Result<Option<client::View>, String> {
        let Some(id) = id else {
            self.watch.follows.lock().expect("Chat follow lock").side = None;
            return Ok(None);
        };
        let Reply::View(view) = self.call(Request::Read { id: id.clone() }).await? else {
            return Err(unexpected());
        };
        self.watch
            .follows
            .lock()
            .expect("Chat follow lock")
            .side
            .replace(id.clone());
        self.follow(&id, false);
        Ok(Some(*view))
    }

    /// Take in sessions as the daemon listed them (`whole` when unfiltered), tell what changed,
    /// and follow each session whose turn runs or waits, so that its end or its wait is known
    /// as it happens wherever the person is (J-CHAT-ATTENTION).
    pub fn observe(&self, sessions: &[client::Session], whole: bool) {
        let busy = self.watch.observe(sessions, whole);
        for id in busy {
            self.follow(&id, false);
        }
    }

    /// The session the person looks at: Chat shown with it open, or `None`. The count is told
    /// again, and returned, so a window that asks has it even before it listens.
    pub fn look(&self, looking: Option<SessionId>) -> ChatAttention {
        let told = {
            let mut board = self.watch.board.lock().expect("Chat board lock");
            board.look(looking);
            board
                .tell(Vec::new(), true)
                .expect("a count asked for again is told")
        };
        self.watch.tell(Some(told.clone()));
        told
    }

    /// The session was shown and its ended turn acknowledged.
    pub fn seen(&self, id: &SessionId) {
        let told = {
            let mut board = self.watch.board.lock().expect("Chat board lock");
            board.seen(id);
            board.tell(Vec::new(), false)
        };
        self.watch.tell(told);
    }

    /// Follow a session's changes through its attachment: the shown one (`shown`) for as long
    /// as it is shown, every change of it read again; another while its turn runs or waits,
    /// only its state. Showing another session keeps following one whose turn still runs.
    fn follow(&self, id: &SessionId, shown: bool) {
        let (Ok(client), Some(notify)) = (&self.client, self.notify.get()) else {
            return;
        };
        let mut follows = self.watch.follows.lock().expect("Chat follow lock");
        let previous = if shown && follows.shown.as_ref() != Some(id) {
            follows.shown.replace(id.clone())
        } else {
            None
        };
        let idle = |previous: &SessionId| {
            !self
                .watch
                .board
                .lock()
                .expect("Chat board lock")
                .busy(previous)
        };
        if let Some(previous) = previous
            && idle(&previous)
            && let Some(task) = follows.tasks.remove(&previous)
        {
            task.abort();
        }
        if follows.tasks.contains_key(id) {
            return;
        }
        let task = tauri::async_runtime::spawn(followed(
            self.watch.clone(),
            client.clone(),
            notify.clone(),
            id.clone(),
        ));
        follows.tasks.insert(id.clone(), task);
    }

    /// Stop following: the window is closing.
    pub fn close(&self) {
        let mut follows = self.watch.follows.lock().expect("Chat follow lock");
        follows.shown = None;
        for (_, task) in std::mem::take(&mut follows.tasks) {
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
        self.observe(&sessions, true);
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

/// The sessions followed and the board of their rows, shared with the tasks that follow them.
#[derive(Default)]
struct Watch {
    board: Mutex<Board>,
    follows: Mutex<Follows>,
    tell: OnceLock<Tell>,
}

/// The session shown, the side chat shown beside it, and a task for each session followed.
#[derive(Default)]
struct Follows {
    shown: Option<SessionId>,
    side: Option<SessionId>,
    tasks: BTreeMap<SessionId, tauri::async_runtime::JoinHandle<()>>,
}

impl Watch {
    /// Take in sessions, tell what changed and return the sessions whose turn runs or waits.
    fn observe<'a>(
        &self,
        sessions: impl IntoIterator<Item = &'a client::Session>,
        whole: bool,
    ) -> Vec<SessionId> {
        let (told, busy) = {
            let mut board = self.board.lock().expect("Chat board lock");
            let signals = board.observe(sessions, whole);
            (board.tell(signals, false), board.busy_sessions())
        };
        self.tell(told);
        busy
    }

    fn tell(&self, told: Option<ChatAttention>) {
        if let (Some(told), Some(tell)) = (told, self.tell.get()) {
            tell(told);
        }
    }

    /// Whether `id` is still to be followed; a session that is not stops being followed here,
    /// under the same lock that starts following, so a session is never left unfollowed.
    fn release(&self, id: &SessionId) -> bool {
        let mut follows = self.follows.lock().expect("Chat follow lock");
        let wanted = follows.shown.as_ref() == Some(id)
            || follows.side.as_ref() == Some(id)
            || self.board.lock().expect("Chat board lock").busy(id);
        if !wanted {
            follows.tasks.remove(id);
        }
        !wanted
    }

    fn shown(&self, id: &SessionId) -> bool {
        let follows = self.follows.lock().expect("Chat follow lock");
        follows.shown.as_ref() == Some(id) || follows.side.as_ref() == Some(id)
    }
}

/// Follow one session until it is neither shown nor busy, or removed. Its state goes to the
/// board; a change is announced for the shown session, and for another when its state changed.
async fn followed(watch: Arc<Watch>, client: client::Client, notify: Notify, id: SessionId) {
    let key = session_key(&id);
    loop {
        if let Ok(mut attached) = client.attach(id.clone()).await {
            while let Ok(change) = attached.next().await {
                let state = match &change {
                    Follow::Replay { view, .. } => Some(&view.session),
                    Follow::State { session, .. } => Some(session.as_ref()),
                    Follow::Change { .. } | Follow::Removed => None,
                };
                if let Some(session) = state {
                    watch.observe([session], false);
                }
                if state.is_some() || watch.shown(&id) {
                    notify(key.clone());
                }
                if matches!(change, Follow::Removed) {
                    watch
                        .follows
                        .lock()
                        .expect("Chat follow lock")
                        .tasks
                        .remove(&id);
                    return;
                }
                if watch.release(&id) {
                    return;
                }
            }
        }
        if watch.release(&id) {
            return;
        }
        tokio::time::sleep(REATTACH).await;
    }
}

pub(crate) fn unexpected() -> String {
    "The Chat daemon answered with an unexpected reply.".into()
}

#[cfg(test)]
mod tests;
