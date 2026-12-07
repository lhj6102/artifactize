//! Self-contained native processes for the Chat API contracts.
use artifactize_chat_client::{
    AgentId, Attachment, Client, Follow, Reply, Request, Session, SessionId, Target, TurnState,
    View,
    platform::{Endpoint, Listener, Owner},
    settings::CustomAgent,
};
use serde_json::Value;
use std::{
    io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::process::{Child, Command};

#[path = "../../fixture/announcement.rs"]
mod announcement;
mod platform;
pub use platform::*;
pub mod provider;
#[path = "../../fixture/secrets.rs"]
mod secrets;
pub use secrets::{AGENT_SECRET, AMBIENT_SECRET, GEMINI_SECRET, PLUGIN_SECRET, spellings};
pub mod versions;

// Hang guard for one fixture operation, not for an entire test scenario.
pub const LIMIT: Duration = Duration::from_secs(25);
// A cold ACP turn can include initialize (15s), open (30s), configuration (10s)
// and their checked writes before it publishes anything. Bound a state transition,
// not the sum of independent turns, daemon restarts and fixture setup.
const CONVERSATION_WATCHDOG: Duration = Duration::from_secs(90);
// Poll only OS/filesystem observations without a portable change stream.
const READY_CHECK: Duration = Duration::from_millis(25);
const PEER_LEASE: &str = "CHAT_FIXTURE_PEER_LEASE";

fn peer_lease(root: &Path) -> PathBuf {
    root.join("peers-live")
}

#[track_caller]
pub fn scrubbed(text: &str) {
    assert!(
        !secrets::contains_managed(text),
        "CD-SCRUBBED: plain or escaped managed credential in public output"
    );
}

struct Binaries {
    daemon: PathBuf,
    cli: PathBuf,
}
fn binaries() -> &'static Binaries {
    static BINARIES: OnceLock<Binaries> = OnceLock::new();
    BINARIES.get_or_init(|| {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
        let mut build = std::process::Command::new(env!("CARGO"));
        build
            .args(["build", "--locked", "--manifest-path"])
            .arg(manifest)
            .args([
                "-p",
                "artifactize-chat",
                "-p",
                "artifactize-chat-cli",
                "--message-format=json-render-diagnostics",
            ]);
        #[cfg(windows)]
        build.args([
            "--features",
            "artifactize-chat/windows-contract-ssh-profile",
        ]);
        let output = build.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let mut daemon = None;
        let mut cli = None;
        for line in String::from_utf8(output.stdout).unwrap().lines() {
            let Ok(event) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if event["reason"] != "compiler-artifact" {
                continue;
            }
            let Some(binary) = event["executable"].as_str() else {
                continue;
            };
            match event["target"]["name"].as_str() {
                Some("artifactize-chat-daemon") => daemon = Some(binary.into()),
                Some("artifactize-chat") => cli = Some(binary.into()),
                _ => {}
            }
        }
        Binaries {
            daemon: daemon.expect("daemon binary"),
            cli: cli.expect("Chat CLI binary"),
        }
    })
}

pub fn daemon(state: &Path) -> Command {
    daemon_release(&binaries().daemon, state)
}

/// The daemon `binary`, a release of it, serving `state` as the fixture serves its own.
pub fn daemon_release(binary: &Path, state: &Path) -> Command {
    let mut command = Command::new(binary);
    command
        .arg("__serve")
        .arg(state)
        .env("ARTIFACTIZE_STATE_HOME", fixture_profile(state))
        .env("OPENAI_API_KEY", AMBIENT_SECRET)
        .env("ANTHROPIC_API_KEY", PLUGIN_SECRET)
        .env("GEMINI_API_KEY", GEMINI_SECRET)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

// A runtime eval places its temporary directory inside the runner's Verify profile.
// Each test's Chat state must instead be disjoint from the profile its daemon sees.
fn fixture_profile(state: &Path) -> PathBuf {
    state.with_extension("fixture-verify-profile")
}

pub struct Fixture {
    pub daemon: Child,
    pub root: tempfile::TempDir,
    pub state: PathBuf,
    pub endpoint: PathBuf,
    pub log: PathBuf,
    pub worktree: PathBuf,
    pub observations: PathBuf,
    pub client: Client,
}
impl Fixture {
    /// Start the fixture before timing protocol operations: Cargo may build the shared
    /// production binaries on first use, and daemon readiness has its own watchdog.
    pub async fn start() -> Self {
        Self::start_for(None).await
    }
    pub async fn start_for(provider: Option<&str>) -> Self {
        Self::start_as(tempfile::tempdir().unwrap(), "verify", provider).await
    }
    pub async fn start_as(root: tempfile::TempDir, profile: &str, provider: Option<&str>) -> Self {
        Self::start_prepared(root, profile, |command, _, _| {
            if let Some(endpoint) = provider {
                command.env("ARTIFACTIZE_GEMINI_BASE_URL", endpoint);
            }
        })
        .await
    }
    pub async fn start_prepared(
        root: tempfile::TempDir,
        profile: &str,
        prepare: impl FnOnce(&mut Command, &Path, &Path),
    ) -> Self {
        let state = root.path().join(format!("{profile}.chat"));
        Self::start_at(root, state, prepare).await
    }
    pub async fn start_at(
        root: tempfile::TempDir,
        state: PathBuf,
        prepare: impl FnOnce(&mut Command, &Path, &Path),
    ) -> Self {
        let mut daemon = daemon(&state);
        prepare(&mut daemon, root.path(), &state);
        Self::start_command(root, state, daemon).await
    }
    /// The fixture served by another release of the daemon.
    pub async fn start_release(binary: &Path) -> Self {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("verify.chat");
        let daemon = daemon_release(binary, &state);
        Self::start_command(root, state, daemon).await
    }
    pub async fn start_with_store_audit(provider: &str) -> (Self, StoreAudit) {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("verify.chat");
        let mut daemon = daemon(&state);
        daemon.env("ARTIFACTIZE_GEMINI_BASE_URL", provider);
        let audit = StoreAudit::start(root.path(), &state);
        let fixture = Self::start_command(root, state, audit.wrap(daemon)).await;
        (fixture, audit)
    }
    async fn start_command(root: tempfile::TempDir, state: PathBuf, mut daemon: Command) -> Self {
        let worktree = root.path().join("worktree");
        std::fs::create_dir_all(&worktree).unwrap();
        let log = root.path().join("daemon.log");
        let observations = root.path().join("mock-observations.jsonl");
        let lease = peer_lease(root.path());
        std::fs::File::create(&lease).unwrap();
        daemon.env(PEER_LEASE, lease);
        let mut child = logged(&mut daemon, &log).spawn().unwrap();
        let endpoint = await_daemon(&log, &mut child).await;
        let client = Client::local(state.clone());
        Self {
            daemon: child,
            root,
            state,
            endpoint,
            log,
            worktree,
            observations,
            client,
        }
    }
    pub async fn assert_duplicate_refused(&self) {
        let _runtime = relocate_runtime(&self.endpoint);
        let owner = self.daemon.id().unwrap();
        assert_no_duplicate_endpoint(&self.endpoint, owner).await;
        let mut duplicate = daemon(&self.state);
        let audit = ListenerAudit::start(self.root.path());
        audit.observe_all(&mut duplicate);
        let log = self.root.path().join("duplicate.log");
        let mut child = logged(&mut duplicate, &log).spawn().unwrap();
        let status = tokio::time::timeout(LIMIT, child.wait())
            .await
            .expect("CD-SINGLE-OWNER: the second daemon did not refuse the state")
            .unwrap();
        let output = std::fs::read_to_string(log).unwrap();
        assert!(
            !status.success(),
            "CD-SINGLE-OWNER: the second daemon must refuse ownership: {status}: {output}"
        );
        audit.assert_never_listened("CD-SINGLE-OWNER: the second daemon opened a listener");
        assert_no_duplicate_endpoint(&self.endpoint, owner).await;
    }

    pub async fn restart(&mut self) {
        self.daemon.kill().await.unwrap();
        self.start_again().await;
    }
    pub async fn start_again(&mut self) {
        self.start_again_with(|_| {}).await;
    }
    pub async fn restart_with(&mut self, prepare: impl FnOnce(&mut Command)) {
        self.daemon.kill().await.unwrap();
        self.start_again_with(prepare).await;
    }
    pub async fn start_again_with(&mut self, prepare: impl FnOnce(&mut Command)) {
        self.assert_logs_scrubbed();
        let mut command = daemon(&self.state);
        command.env(PEER_LEASE, peer_lease(self.root.path()));
        prepare(&mut command);
        self.daemon = logged(&mut command, &self.log).spawn().unwrap();
        self.endpoint = await_daemon(&self.log, &mut self.daemon).await;
    }
    pub fn assert_logs_scrubbed(&self) {
        scrubbed(&std::fs::read_to_string(&self.log).unwrap());
    }
    pub fn cli(&self) -> Command {
        cli_at(&self.state)
    }
    pub async fn assert_cli_transcript_scrubbed(&self, id: &SessionId, answer: &str) {
        let logs = cli_stdout(
            self.cli()
                .args(["logs", id.as_str()])
                .output()
                .await
                .unwrap(),
        );
        assert!(
            logs.contains(answer),
            "CC-CLI: logs renders the settled answer"
        );

        let mut attached = self
            .cli()
            .args(["attach", id.as_str()])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stream = tokio::io::BufReader::new(attached.stdout.take().unwrap());
        wait_for_text(&mut stream, answer).await;
        attached.start_kill().unwrap();
        let output = attached.wait_with_output().await.unwrap();
        scrubbed(&String::from_utf8_lossy(&output.stderr));
    }
    pub fn cli_default(&self, profile: &Path) -> Command {
        let mut command = Command::new(&binaries().cli);
        command
            .env("ARTIFACTIZE_STATE_HOME", profile)
            .kill_on_drop(true);
        command
    }
    pub async fn completed_session(&self, prompt: &str) -> Session {
        let target = self.configure_agent().await;
        let session = self.session(Some(target)).await;
        self.post(&session.id, prompt).await;
        self.settled(&session.id, 1).await;
        session
    }
    pub async fn settled(&self, id: &SessionId, turn: usize) -> View {
        settled(&self.client, id, turn).await
    }
    pub async fn assert_live_clients_use_daemon(
        &self,
        id: &SessionId,
        prompt: &str,
        daemon_only: &SessionId,
        decoy: &Path,
    ) {
        // The client-selected path contains a valid but stale store. Relay only its native
        // endpoint to the real daemon, without moving anything the daemon has open.
        let saved = snapshot(decoy);
        let listener = Owner::take(decoy, None).unwrap().listen().unwrap();
        let endpoint = Endpoint::for_state(&self.state).unwrap();
        tokio::select! {
            error = relay_endpoint(listener, endpoint, None) => panic!("CD-OWN-STORE: decoy endpoint failed: {error:?}"),
            () = self.exercise_checkpoint_clients(id, prompt, daemon_only, decoy, &saved) => {}
        }
        assert_eq!(
            saved,
            snapshot(decoy),
            "CD-OWN-STORE: Create, Move and Send did not change the decoy store"
        );
    }

    async fn exercise_checkpoint_clients(
        &self,
        id: &SessionId,
        prompt: &str,
        daemon_only: &SessionId,
        decoy: &Path,
        _saved: &std::collections::BTreeMap<PathBuf, Vec<u8>>,
    ) {
        #[cfg(target_os = "linux")]
        let access: Vec<_> = _saved.keys().map(|path| observe_reads(path)).collect();
        let client = Client::local(decoy.to_owned());
        let reply = client
            .call(Request::Sessions {
                worktree: None,
                query: None,
                with_archived: false,
            })
            .await
            .unwrap();
        assert!(
            matches!(reply, Reply::Sessions(sessions) if sessions.iter().any(|session| &session.id == daemon_only)),
            "CD-OWN-STORE: session listing sees records absent from the checkpoint"
        );
        assert!(
            matches!(client.call(Request::Projects { launch: None }).await.unwrap(), Reply::Projects(projects) if projects.sessions.iter().any(|session| &session.id == daemon_only)),
            "CD-OWN-STORE: project listing sees records absent from the checkpoint"
        );
        assert!(
            matches!(client.call_if_running(Request::Read { id: id.clone() }).await.unwrap(), Some(Reply::View(view)) if view.turns.last().is_some_and(|turn| turn.user == prompt)),
            "CD-OWN-STORE: lookup without autostart sees the daemon-only turn"
        );
        assert!(
            matches!(client.call(Request::Read { id: id.clone() }).await.unwrap(), Reply::View(view) if view.turns.last().is_some_and(|turn| turn.user == prompt)),
            "CD-OWN-STORE: Read sees the daemon-only turn"
        );
        let mut attachment = client.attach(id.clone()).await.unwrap();
        assert!(
            matches!(next(&mut attachment).await, Follow::Replay { view, .. } if view.turns.last().is_some_and(|turn| turn.user == prompt)),
            "CD-OWN-STORE: Attach replays the daemon-only turn"
        );
        let listed = cli_stdout(cli_at(decoy).arg("ls").output().await.unwrap());
        assert!(
            listed.contains(daemon_only.as_str()),
            "CD-OWN-STORE: the CLI lists the daemon-only record"
        );
        let logged = cli_stdout(
            cli_at(decoy)
                .args(["logs", id.as_str()])
                .output()
                .await
                .unwrap(),
        );
        assert!(
            logged.contains(prompt),
            "CD-OWN-STORE: the CLI logs the daemon-only turn"
        );
        let mut child = cli_at(decoy)
            .args(["attach", id.as_str()])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = tokio::io::BufReader::new(child.stdout.take().unwrap());
        wait_for_text(&mut output, prompt).await;
        child.kill().await.unwrap();

        // Move and Send target a session present in both stores. Create must also reach the daemon.
        #[cfg(target_os = "linux")]
        let mutations: Vec<_> = _saved
            .keys()
            .flat_map(|path| [path.as_path(), path.parent().unwrap()])
            .chain([decoy])
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .map(observe_writes)
            .collect();
        let created = client
            .call(Request::Create {
                workspace: self.worktree.clone(),
                branch: None,
                target: None,
            })
            .await
            .unwrap();
        let Reply::Session(created) = created else {
            panic!("CD-OWN-STORE: Create returns the daemon's new session");
        };
        let workspace = self.root.path().join("audited-workspace");
        std::fs::create_dir(&workspace).unwrap();
        let moved = client
            .call(Request::Move {
                id: id.clone(),
                workspace: workspace.clone(),
            })
            .await
            .unwrap();
        assert!(
            matches!(moved, Reply::Session(session) if session.id == *id),
            "CD-OWN-STORE: Move returns the daemon's session"
        );
        let sent = "store audit second turn";
        cli_stdout(
            cli_at(decoy)
                .args(["send", id.as_str(), sent])
                .output()
                .await
                .unwrap(),
        );
        observed(&mut attachment, |event| {
            matches!(
                event,
                Follow::Change {
                    item: artifactize_chat_client::Item::TurnEnded { .. },
                    ..
                }
            )
        })
        .await;
        let view = self.settled(id, 3).await;
        let turn = view.turns.last().unwrap();
        assert_eq!(
            turn.user, sent,
            "CD-OWN-STORE: the daemon appended the CLI turn"
        );
        assert_eq!(
            turn.state,
            artifactize_chat_client::TurnState::Completed,
            "CD-OWN-STORE: the daemon completed the CLI turn"
        );
        assert!(
            matches!(self.client.call(Request::Sessions { worktree: None, query: None, with_archived: false }).await.unwrap(),
                Reply::Sessions(sessions)
                    if sessions.iter().any(|session| session.id == created.id)
                    && sessions.iter().any(|session| &session.id == id && session.worktree.canonicalize().unwrap() == workspace.canonicalize().unwrap())
            ),
            "CD-OWN-STORE: the daemon serves the new and moved records"
        );
        #[cfg(target_os = "linux")] // All platforms also compare the persistent store.
        {
            for watch in access {
                watch.assert_unread();
            }
            for watch in mutations {
                watch.assert_unchanged();
            }
        }
    }

    pub async fn assert_offline_clients_refuse(mut self, id: &SessionId, prompt: &str) {
        shutdown(&mut self.daemon).await;
        let saved = snapshot(&self.state);
        assert!(
            !saved.is_empty(),
            "CD-OWN-STORE: meaningful files remain after stopping Chat"
        );
        #[cfg(target_os = "linux")] // inotify observes native open/read attempts on Linux.
        let access: Vec<_> = saved.keys().map(|path| observe_reads(path)).collect();
        let offline =
            Client::local_with_daemon(self.state.clone(), self.root.path().join("missing-daemon"));
        assert!(
            offline
                .call(Request::Read { id: id.clone() })
                .await
                .is_err(),
            "CD-OWN-STORE: no offline library replay from valid state files"
        );
        let output = tokio::time::timeout(
            LIMIT,
            offline_cli(self.root.path(), &self.state)
                .args(["logs", id.as_str()])
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains(prompt),
            "CD-OWN-STORE: no offline CLI replay from valid state files"
        );
        #[cfg(target_os = "linux")] // Same behavioral contract runs above on macOS and Windows.
        for watch in access {
            watch.assert_unread();
        }
        assert_eq!(
            saved,
            snapshot(&self.state),
            "CD-OWN-STORE: no offline client changed state"
        );
    }
    pub fn observations(&self) -> Vec<Value> {
        Observations::read(&self.observations)
    }
    pub fn assert_plugin_workspace(&self, since: usize, workspace: &Path) {
        let expected = workspace.canonicalize().unwrap();
        let observed = self
            .observations()
            .into_iter()
            .skip(since)
            .filter(|row| row["role"] == "plugin-call")
            .map(|row| {
                Path::new(row["cwd"].as_str().unwrap())
                    .canonicalize()
                    .unwrap()
            })
            .collect::<Vec<_>>();
        assert!(
            !observed.is_empty() && observed.iter().all(|cwd| cwd == &expected),
            "CD-SESSION-WORKSPACE: every plugin call for this turn runs in {expected:?}; observed {observed:?}"
        );
    }
    pub async fn configure_agent(&self) -> Target {
        configure_agent_for(
            &self.client,
            self.root.path(),
            &self.observations,
            &self.worktree,
        )
        .await
    }
    pub async fn allow(&self, agent: &AgentId, workspace: &Path) {
        allow_workspace(&self.client, agent, workspace).await;
    }
    pub async fn find_session(&self, query: &str) -> Session {
        let Reply::Sessions(sessions) = self
            .client
            .call(Request::Sessions {
                worktree: None,
                query: Some(query.into()),
                with_archived: false,
            })
            .await
            .unwrap()
        else {
            panic!("session catalog");
        };
        assert_eq!(sessions.len(), 1);
        sessions.into_iter().next().unwrap()
    }
    pub async fn session(&self, target: Option<Target>) -> Session {
        let reply = self
            .client
            .call(Request::Create {
                workspace: self.worktree.clone(),
                branch: None,
                target,
            })
            .await
            .unwrap();
        let Reply::Session(session) = reply else {
            panic!("create session did not return its saved record")
        };
        *session
    }
    pub async fn post(&self, id: &SessionId, text: &str) {
        let sent = self
            .client
            .call(Request::Send {
                id: id.clone(),
                text: text.into(),
                target: None,
                attachments: Vec::new(),
            })
            .await
            .unwrap();
        assert!(matches!(sent, Reply::Accepted));
    }
}
/// Relay whole native connections without decoding any Chat messages. A version test also
/// watches the outgoing bytes for its own canary; it never speaks the private Chat wire.
#[derive(Clone, Default)]
pub struct ByteTrace(Arc<std::sync::Mutex<RelayBytes>>);

#[derive(Default)]
struct RelayBytes {
    from_client: Vec<u8>,
    to_daemon: Vec<u8>,
}

impl ByteTrace {
    pub fn contains(&self, canary: &str) -> bool {
        has_canary(&self.0.lock().unwrap().from_client, canary)
    }

    pub fn forwarded(&self, canary: &str) -> bool {
        has_canary(&self.0.lock().unwrap().to_daemon, canary)
    }
}

fn has_canary(bytes: &[u8], canary: &str) -> bool {
    bytes
        .windows(canary.len())
        .any(|bytes| bytes == canary.as_bytes())
}

pub async fn trace_relay(state: &Path, peer_state: &Path, test: impl AsyncFnOnce(ByteTrace)) {
    let listener = Owner::take(state, None).unwrap().listen().unwrap();
    let endpoint = Endpoint::for_state(peer_state).unwrap();
    let trace = ByteTrace::default();
    tokio::select! {
        error = relay_endpoint(listener, endpoint, Some(trace.clone())) => panic!("Chat fixture proxy: {error:?}"),
        () = test(trace) => {}
    }
}

async fn relay_endpoint(
    mut listener: Listener,
    endpoint: Endpoint,
    trace: Option<ByteTrace>,
) -> io::Result<()> {
    let endpoint = Arc::new(endpoint);
    let mut peers = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            peer = listener.incoming() => {
                let peer = peer?;
                let endpoint = Arc::clone(&endpoint);
                let trace = trace.clone();
                peers.spawn(async move {
                    let (_, mut client) = peer.authenticate().await?;
                    let mut daemon = tokio::time::timeout(LIMIT, async {
                        loop {
                            match endpoint.connect().await {
                                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                                    tokio::time::sleep(READY_CHECK).await;
                                }
                                result => break result,
                            }
                        }
                    }).await??;
                    // The clients may hang up, or be killed while attached. If a reply was
                    // truncated, the public client call itself will fail.
                    if let Some(trace) = trace {
                        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
                        let (mut client_read, mut client_write) = tokio::io::split(client);
                        let (mut daemon_read, mut daemon_write) = tokio::io::split(daemon);
                        let upstream = async {
                            // Count opaque bytes received from the client before the daemon can
                            // reject them. No assertion relies on the framing or revisions.
                            let mut buffer = [0; 8192];
                            loop {
                                let read = client_read.read(&mut buffer).await?;
                                if read == 0 { return daemon_write.shutdown().await; }
                                trace.0.lock().unwrap().from_client.extend_from_slice(&buffer[..read]);
                                daemon_write.write_all(&buffer[..read]).await?;
                                trace.0.lock().unwrap().to_daemon.extend_from_slice(&buffer[..read]);
                            }
                        };
                        let downstream = async {
                            tokio::io::copy(&mut daemon_read, &mut client_write).await?;
                            client_write.shutdown().await
                        };
                        let _ = tokio::try_join!(upstream, downstream);
                    } else {
                        let _ = tokio::io::copy_bidirectional(&mut client, &mut daemon).await;
                    }
                    Ok::<_, io::Error>(())
                });
            }
            Some(peer) = peers.join_next() => peer??,
        }
    }
}

pub struct Observations;
impl Observations {
    pub fn read(path: &Path) -> Vec<Value> {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .split_inclusive('\n')
            .filter(|line| line.ends_with('\n'))
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

/// Wait for the specified one-based turn, not the idle state from before it was submitted.
pub async fn settled(client: &Client, id: &SessionId, turn: usize) -> View {
    wait_for_saved_view(
        client,
        id,
        |view| turn_settled(view, turn),
        |event| match event {
            Follow::State { session, .. } => !session.running,
            Follow::Change {
                turn: number,
                item: artifactize_chat_client::Item::TurnEnded { .. },
                ..
            } => *number == turn,
            _ => false,
        },
    )
    .await
}

pub fn turn_settled(view: &View, turn: usize) -> bool {
    !view.session.running
        && view.turns.len() == turn
        && view.turns.last().is_some_and(|turn| {
            !matches!(
                turn.state,
                TurnState::Running | TurnState::WaitingPermission
            )
        })
}

pub async fn wait_for_view(client: &Client, id: &SessionId, ready: impl Fn(&View) -> bool) -> View {
    wait_for_saved_view(client, id, ready, |event| {
        matches!(event, Follow::State { .. } | Follow::Change { .. })
    })
    .await
}

/// Follow's initial replay closes the gap between the first Read and subscribing.
/// Attach is only a wakeup; a separate Read still proves the exact persisted state.
async fn wait_for_saved_view(
    client: &Client,
    id: &SessionId,
    ready: impl Fn(&View) -> bool,
    changed: impl Fn(&Follow) -> bool,
) -> View {
    tokio::time::timeout(CONVERSATION_WATCHDOG, async {
        let read = || async {
            let Some(Reply::View(view)) = client
                .call_if_running(Request::Read { id: id.clone() })
                .await
                .unwrap()
            else {
                panic!("read returned no conversation");
            };
            *view
        };
        let view = read().await;
        if ready(&view) {
            return view;
        }
        let mut attachment = client.attach(id.clone()).await.unwrap();
        loop {
            let event = attachment
                .next()
                .await
                .expect("follow while waiting for saved state");
            let check = match &event {
                Follow::Replay { view, .. } => ready(view),
                Follow::Removed => panic!("conversation was removed while waiting for {id}"),
                _ => changed(&event),
            };
            if check {
                let view = read().await;
                if ready(&view) {
                    return view;
                }
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("saved conversation state watchdog for {id}"))
}

pub async fn configure_agent_for(
    client: &Client,
    root: &Path,
    observations: &Path,
    worktree: &Path,
) -> Target {
    use sha2::{Digest, Sha256};
    let executable = native_fixture();
    // All fresh profiles use the same read-only Cargo-built fixture. Product trust
    // and admission still fingerprint it independently at their normal boundaries.
    static DIGEST: OnceLock<String> = OnceLock::new();
    let digest = DIGEST.get_or_init(|| {
        Sha256::digest(std::fs::read(&executable).unwrap())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    });
    let id: AgentId = "fixture-agent".parse().unwrap();
    let agent = CustomAgent {
        id: id.clone(),
        name: "Fixture agent".into(),
        command: executable.to_str().unwrap().into(),
        args: vec!["agent".into()],
        env: [
            (
                "MOCK_OBSERVATIONS".into(),
                observations.to_str().unwrap().into(),
            ),
            (
                "MOCK_LEASE".into(),
                root.join("agent-alive").to_str().unwrap().into(),
            ),
            (
                "MOCK_GATE".into(),
                root.join("release-agent").to_str().unwrap().into(),
            ),
        ]
        .into(),
        registry: None,
        entrypoint_sha256: Some(digest.clone()),
        secret_env_keys: Vec::new(),
    };
    let saved = client
        .call(Request::AgentSave {
            agent: Box::new(agent),
            secrets: [("FIXTURE_EXPLICIT".into(), AGENT_SECRET.into())].into(),
            remove_secrets: Vec::new(),
        })
        .await
        .unwrap();
    assert!(
        matches!(saved, Reply::CustomAgent(_)),
        "configure ACP through the same client seam"
    );
    allow_workspace(client, &id, worktree).await;
    Target::Acp {
        agent: id,
        config: Vec::new(),
    }
}

async fn allow_workspace(client: &Client, agent: &AgentId, workspace: &Path) {
    let required = client
        .call(Request::TrustCheck {
            agent: agent.clone(),
            workspace: workspace.into(),
        })
        .await
        .unwrap();
    let required = match required {
        Reply::Trusted(_) => return,
        Reply::TrustRequired(required) => required,
        _ => panic!("fixture must give workspace consent"),
    };
    let reply = client
        .call(Request::TrustGrant {
            agent: agent.clone(),
            workspace: workspace.into(),
            scope: required.scope,
            fingerprint: required.fingerprint,
        })
        .await
        .unwrap();
    assert!(matches!(reply, Reply::Trusted(_)));
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Signal gated peers before deleting the fixture; on Windows a peer can pin its cwd.
        let _ = std::fs::remove_file(peer_lease(self.root.path()));
        kill_before_cleanup(&mut self.daemon);
        retire_endpoint(&self.endpoint);
        let _ = remove_fixture_directory(self.root.path());
    }
}

fn cli_at(state: &Path) -> Command {
    let mut command = Command::new(&binaries().cli);
    command
        .arg("--state-dir")
        .arg(state)
        .env("ARTIFACTIZE_STATE_HOME", fixture_profile(state))
        .kill_on_drop(true);
    command
}

fn offline_cli(root: &Path, state: &Path) -> Command {
    let bin = root.join("offline-bin");
    std::fs::create_dir(&bin).unwrap();
    let cli = bin.join(executable_name("artifactize-chat"));
    std::fs::copy(&binaries().cli, &cli).unwrap();
    std::fs::copy(
        native_fixture(),
        bin.join(executable_name("artifactize-chat-daemon")),
    )
    .unwrap();
    let mut command = Command::new(cli);
    command
        .env_remove("CHAT_FIXTURE_DAEMON")
        .env_remove("CHAT_FIXTURE_LEASE")
        .env("ARTIFACTIZE_STATE_HOME", fixture_profile(state))
        .arg("--state-dir")
        .arg(state)
        .kill_on_drop(true);
    command
}

pub fn logged<'a>(command: &'a mut Command, log: &Path) -> &'a mut Command {
    let file = std::fs::File::create(log).unwrap();
    command.stdout(file.try_clone().unwrap()).stderr(file)
}

pub async fn await_daemon(log: &Path, child: &mut Child) -> PathBuf {
    let limit = tokio::time::Instant::now() + LIMIT;
    loop {
        let output = std::fs::read_to_string(log).unwrap();
        if let Some(address) = announcement::announced_endpoint(&output) {
            return native_path(address);
        }
        if let Some(exit) = child.try_wait().unwrap() {
            panic!("daemon did not listen ({exit}): {output}");
        }
        assert!(
            tokio::time::Instant::now() < limit,
            "daemon readiness watchdog"
        );
        tokio::time::sleep(READY_CHECK).await;
    }
}

pub async fn wait_for<T>(mut observe: impl FnMut() -> Option<T>) -> T {
    wait_for_async(|| std::future::ready(observe())).await
}

pub async fn wait_for_async<T>(mut observe: impl AsyncFnMut() -> Option<T>) -> T {
    tokio::time::timeout(LIMIT, async {
        loop {
            if let Some(value) = observe().await {
                return value;
            }
            tokio::time::sleep(READY_CHECK).await;
        }
    })
    .await
    .expect("fixture observation watchdog")
}

pub async fn assert_cli_attach_and_send(cli: impl Fn() -> Command, id: &str, replayed: &str) {
    let mut attached = cli()
        .args(["attach", id])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut messages = tokio::io::BufReader::new(attached.stdout.take().unwrap());
    wait_for_text(&mut messages, replayed).await;
    let mut sender = cli();
    let send = sender.args(["send", id, "live cli fixture"]).output();
    // The sender need not return before the attached client sees the response.
    let (output, _) = tokio::join!(
        send,
        wait_for_text(&mut messages, "live CLI assistant marker")
    );
    cli_stdout(output.unwrap());
    attached.start_kill().unwrap();
    let output = attached.wait_with_output().await.unwrap();
    scrubbed(&String::from_utf8_lossy(&output.stderr));
}

pub fn cli_stdout(output: std::process::Output) -> String {
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    scrubbed(&stdout);
    scrubbed(&stderr);
    assert!(output.status.success(), "CLI failed: {stdout} {stderr}");
    stdout
}
/// Copy a stopped, test-owned store as an opaque checkpoint. Initialize the decoy's
/// own transport lease with native private permissions; copy the rest without format knowledge.
pub fn seed_checkpoint(source: &Path, destination: &Path) {
    drop(Owner::take(destination, None).unwrap());
    seed_store_contents(source, destination, |name| !destination.join(name).exists());
}

fn copy_store(source: &Path, destination: &Path) {
    seed_private_folder(destination);
    seed_store_contents(source, destination, |_| true);
}

pub fn seed_store_contents(
    source: &Path,
    destination: &Path,
    include: impl Fn(&std::ffi::OsStr) -> bool,
) {
    for entry in std::fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if !include(&name) {
            continue;
        }
        let target = destination.join(name);
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            copy_store(&entry.path(), &target);
        } else if kind.is_file() {
            seed_private_file(&target, &std::fs::read(entry.path()).unwrap());
        }
    }
}

pub fn snapshot(directory: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut files = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(directory).unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            files.extend(snapshot(&entry.path()));
        } else if kind.is_file() {
            files.insert(entry.path(), std::fs::read(entry.path()).unwrap());
        }
    }
    files
}

pub fn native_fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_chat-contract-fixture"))
}
pub fn prepend_to_path(dir: &Path) -> std::ffi::OsString {
    let from = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(std::iter::once(dir.to_owned()).chain(std::env::split_paths(&from)))
        .unwrap()
}

/// Wait for the CLI attached to a turn to finish rendering it and exit.
pub async fn turn_output(child: Child) -> String {
    cli_stdout(
        tokio::time::timeout(CONVERSATION_WATCHDOG, child.wait_with_output())
            .await
            .expect("CLI turn output watchdog")
            .unwrap(),
    )
}

pub async fn next(attachment: &mut Attachment) -> Follow {
    observed(attachment, |_| true).await
}

pub async fn observed(
    attachment: &mut Attachment,
    mut expected: impl FnMut(&Follow) -> bool,
) -> Follow {
    tokio::time::timeout(CONVERSATION_WATCHDOG, async {
        loop {
            let event = attachment.next().await.expect("follow stream remains open");
            scrubbed(&serde_json::to_string(&event).unwrap());
            if expected(&event) {
                return event;
            }
        }
    })
    .await
    .expect("expected follow event watchdog")
}

pub const SSH_CASE: &str = "CHAT_CONTRACT_SSH_CASE";
pub const SSH_HOST: &str = "ssh://fixture-user@fixture-host";
pub const SSH_ALT_HOST: &str = "ssh://fixture-other@fixture-host";

/// Gates reached by the child after the named real Chat observations, not heartbeats.
#[derive(Clone, Copy)]
pub enum SshStage {
    MatchedSessions,
    IsolatedAccount,
    AttachedViews,
    SettledPermission,
    StoppedPermission,
    RemovedSession,
    RanCli,
    MatchedCliLogs,
}

const SSH_PROGRESS: &str = "SSH fixture completed: ";

impl SshStage {
    const ALL: [Self; 8] = [
        Self::MatchedSessions,
        Self::IsolatedAccount,
        Self::AttachedViews,
        Self::SettledPermission,
        Self::StoppedPermission,
        Self::RemovedSession,
        Self::RanCli,
        Self::MatchedCliLogs,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::MatchedSessions => "local and remote sessions matched",
            Self::IsolatedAccount => "alternate account isolated",
            Self::AttachedViews => "attached both views",
            Self::SettledPermission => "accepted permission settled",
            Self::StoppedPermission => "stopped permission settled",
            Self::RemovedSession => "removed session from both views",
            Self::RanCli => "new CLI session reached the remote account",
            Self::MatchedCliLogs => "CLI attach and logs matched",
        }
    }

    pub fn report(self) {
        println!("{SSH_PROGRESS}{}", self.label());
    }
}

pub async fn in_ssh_environment(test: &str) {
    let transport = tempfile::tempdir().unwrap();
    let root = transport.path();
    std::fs::copy(native_fixture(), root.join(executable_name("ssh"))).unwrap();
    install_remote_account(root, &binaries().daemon);
    let local = Fixture::start().await;
    let listeners = ListenerAudit::start(root);
    let remote = Fixture::start_at(
        tempfile::tempdir().unwrap(),
        ssh_account_state(&root.join("fixture-user")),
        |command, _, _| listeners.observe(command),
    )
    .await;
    let alternate = Fixture::start_at(
        tempfile::tempdir().unwrap(),
        ssh_account_state(&root.join("fixture-other")),
        |command, _, _| listeners.observe(command),
    )
    .await;
    let other = alternate
        .completed_session("alternate SSH account only")
        .await;
    let decoy = local.completed_session("caller account only").await;
    let session = remote.completed_session("authenticated account only").await;
    let moved = remote.root.path().join("moved");
    std::fs::create_dir(&moved).unwrap();
    remote
        .allow(&"fixture-agent".parse().unwrap(), &moved)
        .await;
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", test, "--nocapture"])
        .env(SSH_CASE, "1")
        .env("CHAT_FIXTURE_SSH_CLI", &binaries().cli)
        .env("CHAT_FIXTURE_SSH_ROOT", root)
        .env("CHAT_FIXTURE_SSH_ALT_SESSION", other.id.as_str())
        .env("CHAT_FIXTURE_SSH_STATE", &remote.state)
        .env("CHAT_FIXTURE_SSH_SESSION", session.id.as_str())
        .env("CHAT_FIXTURE_LOCAL_SESSION", decoy.id.as_str())
        .env("CHAT_FIXTURE_SSH_WORKSPACE", &remote.worktree)
        .env("CHAT_FIXTURE_SSH_MOVED", moved)
        .env(
            "CHAT_FIXTURE_SSH_PID",
            remote.daemon.id().unwrap().to_string(),
        )
        .env("PATH", prepend_to_path(root))
        .kill_on_drop(true);
    poison_relay_environment(&mut command, local.root.path());
    use tokio::io::{AsyncBufReadExt, BufReader};
    // An entire SSH suite performs many standalone CLI/relay starts and real ACP turns.
    // Use the existing watchdog on its exact milestones, not its aggregate runtime.
    let mut child = command
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    for stage in SshStage::ALL.map(SshStage::label) {
        let reached = tokio::time::timeout(LIMIT, async {
            while let Some(line) = lines.next_line().await.unwrap() {
                if let Some(observed) = line.strip_prefix(SSH_PROGRESS) {
                    assert_eq!(observed, stage, "unexpected SSH fixture milestone");
                    return true;
                }
            }
            false
        })
        .await
        .unwrap_or_else(|_| panic!("SSH fixture stopped progressing before {stage}"));
        assert!(reached, "SSH fixture exited before {stage}");
    }
    let status = tokio::time::timeout(LIMIT, child.wait())
        .await
        .expect("SSH fixture did not exit after its last checkpoint")
        .unwrap();
    assert!(status.success(), "SSH fixture failed: {status}");
    for fixture in [&remote, &alternate] {
        assert_no_network_listener(fixture.daemon.id().unwrap());
    }
    listeners.assert_never_listened("CD-SSH: the daemon opened a network listener");
}

pub fn ssh_cli() -> Command {
    let mut command = Command::new(std::env::var_os("CHAT_FIXTURE_SSH_CLI").unwrap());
    command.args(["--host", SSH_HOST]).kill_on_drop(true);
    command
}

pub fn automatic_cli<'a>(
    root: &Path,
    lease: &'a Path,
) -> (impl Fn() -> Command + use<'a>, PathBuf) {
    let named = |name| root.join(executable_name(name));
    let cli = named("artifactize-chat");
    std::fs::copy(&binaries().cli, &cli).unwrap();
    std::fs::copy(native_fixture(), named("artifactize-chat-daemon")).unwrap();
    let profile = fixture_profile(lease);
    let state = artifactize_chat_client::platform::state_beside(&profile).unwrap();
    (
        move || {
            let mut command = Command::new(&cli);
            command
                .env("ARTIFACTIZE_STATE_HOME", &profile)
                .env("CHAT_FIXTURE_DAEMON", &binaries().daemon)
                .env("CHAT_FIXTURE_LEASE", lease)
                .kill_on_drop(true);
            command
        },
        state,
    )
}

/// A link points at an owned loopback listener, so dereferencing it has an observable effect.
pub struct LinkProbe {
    listener: std::net::TcpListener,
    pub uri: String,
}
impl LinkProbe {
    pub fn start() -> Self {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let uri = format!(
            "http://{}/Opaque/%2f?Label=YES#Here",
            listener.local_addr().unwrap()
        );
        Self { listener, uri }
    }

    pub fn assert_untouched(&self) {
        assert!(
            matches!(self.listener.accept(), Err(error) if error.kind() == io::ErrorKind::WouldBlock),
            "CD-LINKS-OPAQUE: no component tried to dereference the URL"
        );
    }
}

pub async fn wait_for_text(
    stream: &mut tokio::io::BufReader<tokio::process::ChildStdout>,
    expected: &str,
) -> String {
    use tokio::io::AsyncBufReadExt;
    tokio::time::timeout(LIMIT, async {
        let mut seen = String::new();
        while !seen.contains(expected) {
            assert_ne!(
                stream.read_line(&mut seen).await.unwrap(),
                0,
                "CC-CLI: missing {expected:?} in {seen:?}"
            );
        }
        seen
    })
    .await
    .expect("CLI stream watchdog")
}
