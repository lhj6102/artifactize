//! Self-contained native processes for the Chat API contracts.
use artifactize_chat_client::{
    AgentId, Attachment, Client, Follow, Reply, Request, Session, SessionId, Target,
    settings::CustomAgent,
};
use serde_json::Value;
use std::{
    io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::OnceLock,
    time::Duration,
};
use tokio::process::{Child, Command};

mod platform;
pub use platform::*;
pub mod provider;

pub const LIMIT: Duration = Duration::from_secs(25);
const READY_CHECK: Duration = Duration::from_millis(25);
pub const AMBIENT_SECRET: &str = "contract-ungranted-b6c88a7f";
pub const AGENT_SECRET: &str = "contract-agent-only-af7832bd";
pub const GEMINI_SECRET: &str = "gemini-contract-secret";
pub const PLUGIN_SECRET: &str = "contract-plugin-only-b4bfda25";

pub fn scrubbed(text: &str) {
    assert!(
        [AMBIENT_SECRET, AGENT_SECRET, PLUGIN_SECRET, GEMINI_SECRET]
            .into_iter()
            .all(|secret| !text.contains(secret)),
        "CD-SCRUBBED: managed credential in public output"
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
        let output = std::process::Command::new(env!("CARGO"))
            .args(["build", "--locked", "--manifest-path"])
            .arg(manifest)
            .args([
                "-p",
                "artifactize-chat",
                "-p",
                "artifactize-chat-cli",
                "--message-format=json-render-diagnostics",
            ])
            .output()
            .unwrap();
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
    let mut command = Command::new(&binaries().daemon);
    command
        .arg("__serve")
        .arg(state)
        .env("OPENAI_API_KEY", AMBIENT_SECRET)
        .env("ANTHROPIC_API_KEY", PLUGIN_SECRET)
        .env("GEMINI_API_KEY", GEMINI_SECRET)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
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
        let worktree = root.path().join("worktree");
        std::fs::create_dir_all(&worktree).unwrap();
        let state = root.path().join(format!("{profile}.chat"));
        let log = root.path().join("daemon.log");
        let observations = root.path().join("mock-observations.jsonl");
        let mut daemon = daemon(&state);
        prepare(&mut daemon, root.path(), &state);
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
    pub async fn restart(&mut self) {
        self.daemon.kill().await.unwrap();
        self.start_again().await;
    }
    pub async fn start_again(&mut self) {
        self.assert_logs_scrubbed();
        self.daemon = logged(&mut daemon(&self.state), &self.log).spawn().unwrap();
        self.endpoint = await_daemon(&self.log, &mut self.daemon).await;
    }
    pub fn assert_logs_scrubbed(&self) {
        scrubbed(&std::fs::read_to_string(&self.log).unwrap());
    }
    pub fn cli(&self) -> Command {
        let mut command = Command::new(&binaries().cli);
        command
            .arg("--state-dir")
            .arg(&self.state)
            .kill_on_drop(true);
        command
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
        self.settled(&session.id).await;
        session
    }
    pub async fn settled(&self, id: &SessionId) -> artifactize_chat_client::View {
        tokio::time::timeout(LIMIT, async {
            loop {
                let Reply::View(view) = self
                    .client
                    .call(Request::Read { id: id.clone() })
                    .await
                    .unwrap()
                else {
                    panic!("read returned no conversation");
                };
                if !view.session.running {
                    return *view;
                }
                tokio::time::sleep(READY_CHECK).await;
            }
        })
        .await
        .expect("saved turn settlement watchdog")
    }
    pub async fn assert_live_clients_use_daemon(&self, id: &SessionId, decoy: &[u8]) {
        // Leave the live database handle untouched, but make its old name resolve to a
        // different, valid Chat catalog. Opening the name directly no longer gives the
        // correct answer, even on systems without an access-notification facility.
        let database = self.state.join("sessions.sqlite3");
        let moved = self.state.join("daemon-owned.sqlite3");
        std::fs::rename(&database, &moved).unwrap();
        seed_private_file(&database, decoy);
        #[cfg(target_os = "linux")] // Audit even discarded reads of the decoy on Linux.
        let access = observe_reads(&database);
        let reply = self
            .client
            .call(Request::Sessions {
                worktree: None,
                query: None,
            })
            .await
            .unwrap();
        assert!(
            matches!(reply, Reply::Sessions(sessions) if sessions.len() == 1 && &sessions[0].id == id),
            "CD-OWN-STORE: the live library client sees the daemon's catalog, not the valid disk decoy"
        );
        let actual = cli_json(self.cli().args(["--json", "ls"]).output().await.unwrap());
        assert_eq!(actual["data"].as_array().unwrap().len(), 1);
        assert_eq!(
            actual["data"][0]["id"],
            id.as_str(),
            "CD-OWN-STORE: CLI also sees the live authoritative catalog"
        );
        #[cfg(target_os = "linux")]
        access.assert_unread();
        assert_eq!(
            std::fs::read(&database).unwrap(),
            decoy,
            "no client updated the decoy records"
        );
        std::fs::remove_file(&database).unwrap();
        std::fs::rename(&moved, &database).unwrap();
    }

    pub async fn assert_offline_clients_refuse(mut self, id: &SessionId) {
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
            !output.status.success(),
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
    pub fn cli_remote(&self, remote_endpoint: &Path) -> Command {
        let mut command = Command::new(&binaries().cli);
        command
            .args(["--host", "ssh://fixture-user@fixture-host"])
            .env("CHAT_FIXTURE_SSH_PEER", remote_endpoint)
            .env("ARTIFACTIZE_STATE_HOME", self.root.path().join("verify"))
            .env("PATH", prepend_to_path(self.root.path()))
            .kill_on_drop(true);
        command
    }
    pub fn observations(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.observations)
            .unwrap_or_default()
            .split_inclusive('\n')
            .filter(|line| line.ends_with('\n'))
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
    pub async fn configure_agent(&self) -> Target {
        let id: AgentId = "fixture-agent".parse().unwrap();
        let agent = CustomAgent {
            id: id.clone(),
            name: "Fixture agent".into(),
            command: native_fixture().to_str().unwrap().into(),
            args: vec!["agent".into()],
            env: [
                (
                    "MOCK_OBSERVATIONS".into(),
                    self.observations.to_str().unwrap().into(),
                ),
                (
                    "MOCK_LEASE".into(),
                    self.root
                        .path()
                        .join("agent-alive")
                        .to_str()
                        .unwrap()
                        .into(),
                ),
                (
                    "MOCK_GATE".into(),
                    self.root
                        .path()
                        .join("release-agent")
                        .to_str()
                        .unwrap()
                        .into(),
                ),
            ]
            .into(),
            registry: None,
            entrypoint_sha256: None,
            secret_env_keys: Vec::new(),
        };
        let saved = self
            .client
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
        self.allow(&id, &self.worktree).await;
        Target::Acp {
            agent: id,
            config: Vec::new(),
        }
    }
    pub async fn allow(&self, agent: &AgentId, workspace: &Path) {
        let required = self
            .client
            .call(Request::TrustCheck {
                agent: agent.clone(),
                workspace: workspace.into(),
            })
            .await
            .unwrap();
        let Reply::TrustRequired(required) = required else {
            panic!("fixture must give workspace consent")
        };
        let reply = self
            .client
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
            })
            .await
            .unwrap();
        assert!(matches!(sent, Reply::Accepted));
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.daemon.start_kill();
        retire_endpoint(&self.endpoint);
    }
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
        .arg("--state-dir")
        .arg(state)
        .kill_on_drop(true);
    command
}

pub fn real_ssh_relay(root: &Path, canary: &Path) -> Command {
    let install = root.join("relay");
    std::fs::create_dir_all(&install).unwrap();
    let relay = install.join(executable_name("ssh-relay"));
    std::fs::copy(&binaries().daemon, &relay).unwrap();
    // An account probe must not bootstrap a real user's store. This owned fixture executable
    // only records a launch request if the account endpoint is not already reachable.
    std::fs::copy(
        native_fixture(),
        install.join(executable_name("artifactize-chat-daemon")),
    )
    .unwrap();
    let mut command = Command::new(relay);
    command
        .env("CHAT_FIXTURE_BOOTSTRAP", canary)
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
        if let Some(address) = output
            .lines()
            .find_map(|line| line.strip_prefix("Chat listening on "))
        {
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
    tokio::time::timeout(LIMIT, async {
        loop {
            if let Some(value) = observe() {
                return value;
            }
            tokio::time::sleep(READY_CHECK).await;
        }
    })
    .await
    .expect("fixture observation watchdog")
}

pub fn cli_stdout(output: std::process::Output) -> String {
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    scrubbed(&stdout);
    scrubbed(&stderr);
    assert!(output.status.success(), "CLI failed: {stdout} {stderr}");
    stdout
}
pub fn cli_json(output: std::process::Output) -> Value {
    serde_json::from_str(&cli_stdout(output)).unwrap()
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

pub fn installed_mcp(root: &Path) -> PathBuf {
    let bin = root.join("mcp-install");
    std::fs::create_dir(&bin).unwrap();
    std::fs::write(
        bin.join("mcp-adjacent-resource"),
        "resource next to the installed executable",
    )
    .unwrap();
    let command = bin.join(executable_name("installed-mcp"));
    std::fs::copy(native_fixture(), &command).unwrap();
    command
}

pub fn native_fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_chat-contract-fixture"))
}
pub fn prepend_to_path(dir: &Path) -> std::ffi::OsString {
    let from = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(std::iter::once(dir.to_owned()).chain(std::env::split_paths(&from)))
        .unwrap()
}

pub async fn next(attachment: &mut Attachment) -> Follow {
    let event = tokio::time::timeout(LIMIT, attachment.next())
        .await
        .expect("follow watchdog")
        .expect("follow stream remains open");
    scrubbed(&serde_json::to_string(&event).unwrap());
    event
}
pub async fn live_turn(
    attachment: &mut Attachment,
    expected: artifactize_chat_client::TurnState,
) -> Vec<Value> {
    use artifactize_chat_client::Item;
    let mut items = Vec::new();
    let mut ended = false;
    let mut idle = false;
    while !ended || !idle {
        let event = next(attachment).await;
        let serial = serde_json::to_value(&event).unwrap();
        scrubbed(&serial.to_string());
        match event {
            Follow::Change { item, .. } => {
                if let Item::TurnEnded { state } = &item {
                    assert_eq!(&expected, state);
                    ended = true;
                }
                items.push(serial["item"].clone());
            }
            Follow::State { session, .. } if !session.running => idle = true,
            Follow::Replay { .. } => panic!("CC-ATTACH: a second replay interrupted live changes"),
            _ => {}
        }
    }
    items
}

pub async fn observed(
    attachment: &mut Attachment,
    mut expected: impl FnMut(&Follow) -> bool,
) -> Follow {
    loop {
        let event = next(attachment).await;
        if expected(&event) {
            return event;
        }
    }
}

pub fn install_ssh(dir: &Path) -> io::Result<()> {
    std::fs::copy(native_fixture(), dir.join(executable_name("ssh")))?;
    Ok(())
}

pub fn automatic_cli(root: &Path, lease: &Path) -> Command {
    let named = |name| root.join(executable_name(name));
    let cli = named("artifactize-chat");
    std::fs::copy(&binaries().cli, &cli).unwrap();
    std::fs::copy(native_fixture(), named("artifactize-chat-daemon")).unwrap();
    let mut command = Command::new(cli);
    command
        .env("CHAT_FIXTURE_DAEMON", &binaries().daemon)
        .env("CHAT_FIXTURE_LEASE", lease)
        .kill_on_drop(true);
    command
}
