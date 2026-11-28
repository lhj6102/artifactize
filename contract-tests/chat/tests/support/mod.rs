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
const SECRET: &str = "CHAT-CONTRACT-e4d98bd0-secret";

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
        .env("OPENAI_API_KEY", SECRET)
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
        let root = tempfile::tempdir().unwrap();
        let worktree = root.path().join("worktree");
        std::fs::create_dir(&worktree).unwrap();
        let state = root.path().join("chat-private");
        let observations = root.path().join("mock-observations.jsonl");
        let mut daemon = daemon(&state);
        if let Some(endpoint) = provider {
            daemon
                .env("ARTIFACTIZE_GEMINI_BASE_URL", endpoint)
                .env("GEMINI_API_KEY", "gemini-contract-secret");
        }
        let mut child = daemon.spawn().unwrap();
        let client = Client::local(state.clone());
        await_daemon(&state, &mut child).await;
        Self {
            daemon: child,
            root,
            state,
            worktree,
            observations,
            client,
        }
    }
    pub async fn restart(&mut self) {
        self.daemon.kill().await.unwrap();
        self.daemon = daemon(&self.state).spawn().unwrap();
        await_daemon(&self.state, &mut self.daemon).await;
    }
    pub fn cli(&self) -> Command {
        let mut command = Command::new(&binaries().cli);
        command
            .arg("--state-dir")
            .arg(&self.state)
            .kill_on_drop(true);
        command
    }
    pub fn cli_remote(&self) -> Command {
        let mut command = Command::new(&binaries().cli);
        command
            .args(["--host", "ssh://fixture-user@fixture-host"])
            .env("CHAT_FIXTURE_DAEMON", &binaries().daemon)
            .env("ARTIFACTIZE_STATE_HOME", self.root.path().join("remote"))
            .env("PATH", prepend_to_path(self.root.path()))
            .kill_on_drop(true);
        command
    }
    pub fn observations(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.observations)
            .unwrap_or_default()
            .lines()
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
            env: [(
                "MOCK_OBSERVATIONS".into(),
                self.observations.to_str().unwrap().into(),
            )]
            .into(),
            registry: None,
            entrypoint_sha256: None,
            secret_env_keys: Vec::new(),
        };
        let saved = self
            .client
            .call(Request::AgentSave {
                agent: Box::new(agent),
                secrets: [("FIXTURE_EXPLICIT".into(), SECRET.into())].into(),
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
    }
}

pub async fn await_daemon(state: &Path, child: &mut Child) {
    let limit = tokio::time::Instant::now() + LIMIT;
    let endpoint = artifactize_chat_client::platform::Endpoint::for_state(state).unwrap();
    loop {
        if endpoint.connect().await.is_ok() {
            return;
        }
        if let Some(exit) = child.try_wait().unwrap() {
            use tokio::io::AsyncReadExt;
            let mut message = String::new();
            child
                .stderr
                .take()
                .unwrap()
                .read_to_string(&mut message)
                .await
                .unwrap();
            panic!("daemon could not publish its endpoint ({exit}): {message}");
        }
        assert!(
            tokio::time::Instant::now() < limit,
            "daemon endpoint readiness watchdog"
        );
        tokio::time::sleep(READY_CHECK).await;
    }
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
    tokio::time::timeout(LIMIT, attachment.next())
        .await
        .expect("follow watchdog")
        .expect("follow stream remains open")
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
    std::fs::copy(
        native_fixture(),
        dir.join(format!("ssh{}", std::env::consts::EXE_SUFFIX)),
    )?;
    Ok(())
}

pub fn automatic_cli(root: &Path, lease: &Path) -> Command {
    let suffix = std::env::consts::EXE_SUFFIX;
    let named = |name| root.join(format!("{name}{suffix}"));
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
