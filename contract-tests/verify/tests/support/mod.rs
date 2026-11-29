mod client;
pub(crate) mod platform;
pub(crate) mod provider;
pub(crate) mod wire;

use artifactize_core::agent::session::{End, Event, Kind};
pub(crate) use client::Host;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

/// Long enough for a loaded CI machine; progress checks below use observable state, not timing.
pub(crate) const WATCHDOG: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(25);

/// A CLI regression must fail rather than leave the test waiting for a gated Run.
pub(crate) fn checked_output(command: &mut Command) -> Output {
    let mut stdout = tempfile::tempfile().expect("own CLI stdout capture");
    let mut stderr = tempfile::tempfile().expect("own CLI stderr capture");
    let child = command
        .stdin(Stdio::null())
        .stdout(stdout.try_clone().unwrap())
        .stderr(stderr.try_clone().unwrap())
        .spawn()
        .unwrap_or_else(|error| panic!("launch {command:?}: {error}"));
    let mut child = ChildGuard(child);
    let deadline = Instant::now() + WATCHDOG;
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "CLI watchdog expired: {command:?}"
        );
        std::thread::sleep(POLL);
    };
    use std::io::{Read, Seek};
    let capture = |file: &mut fs::File| {
        let mut bytes = Vec::new();
        file.rewind().unwrap();
        file.read_to_end(&mut bytes).unwrap();
        bytes
    };
    Output {
        status,
        stdout: capture(&mut stdout),
        stderr: capture(&mut stderr),
    }
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(crate) fn binary() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        // Cargo's binary-path variable only names the contract package's own fixture binary.
        // Build the production binary explicitly and read Cargo's executable receipt.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let output = Command::new(env!("CARGO"))
            .current_dir(root)
            .args([
                "build",
                "--locked",
                "--quiet",
                "-p",
                "artifactize",
                "--bin",
                "artifactize",
                "--message-format=json-render-diagnostics",
            ])
            .stderr(Stdio::inherit())
            .output()
            .expect("invoke Cargo for the production CLI");
        assert!(
            output.status.success(),
            "CLI-SUBMIT / MCP-STANDARD: fixture builds the production artifactize binary"
        );
        output
            .stdout
            .split(|byte| *byte == b'\n')
            .filter_map(|line| {
                let message: Value = serde_json::from_slice(line).ok()?;
                (message["reason"] == "compiler-artifact"
                    && message["target"]["name"] == "artifactize")
                    .then(|| message["executable"].as_str().map(PathBuf::from))?
            })
            .next()
            .expect("Cargo reports the production CLI's executable path")
    })
}

pub(crate) struct Project {
    _root: tempfile::TempDir,
    pub repo: PathBuf,
    pub state: PathBuf,
}

impl Project {
    pub fn new() -> Self {
        let _root = tempfile::tempdir().expect("own a disposable project and state");
        let directory = fs::canonicalize(_root.path()).expect("canonical fixture workspace");
        let repo = Self::create_repo(&directory, "repo");
        let state = directory.join("state");
        Self { _root, repo, state }
    }

    pub fn sibling(&self, name: &str) -> PathBuf {
        Self::create_repo(self.repo.parent().expect("fixture owns the parent"), name)
    }

    fn create_repo(parent: &Path, name: &str) -> PathBuf {
        let repo = parent.join(name);
        fs::create_dir_all(repo.join(".artifactize")).unwrap();
        fs::write(repo.join("content.txt"), "original fingerprint input").unwrap();
        repo
    }

    pub fn declare(&self, text: &str) {
        Self::declare_in(&self.repo, text);
    }

    pub fn declare_in(repo: &Path, text: &str) {
        fs::write(repo.join(".artifactize/project.artf"), text).unwrap();
    }

    pub fn executable(&self) -> &Path {
        binary()
    }

    pub fn command_for_state(&self, cwd: &Path, state: &Path) -> Command {
        let mut command = Command::new(self.executable());
        command
            .current_dir(cwd)
            .arg("--state-dir")
            .arg(state)
            .env("ARTIFACTIZE_REMOTE", "off");
        command
    }

    pub fn command_in(&self, cwd: &Path, repo: Option<&Path>) -> Command {
        let mut command = self.command_for_state(cwd, &self.state);
        if let Some(repo) = repo {
            command.arg("--repo").arg(repo);
        }
        command
    }

    pub fn command(&self) -> Command {
        self.command_in(&self.repo, Some(&self.repo))
    }

    pub fn run(&self, args: &[&str]) -> Output {
        checked_output(self.command().args(args))
    }

    pub fn json(&self, clause: &str, args: &[&str]) -> Value {
        let output = self.run(args);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{clause}: {args:?}: {output:?}"
        );
        json_output(&output)
    }

    pub fn gate(&self) {
        self.declare(&artifact("app", &runtime("check", "gate")));
    }

    pub fn release(&self) {
        fs::write(self.repo.join("release"), "release").unwrap();
    }

    pub async fn ready(&self) {
        until(|| async {
            fs::read_to_string(self.repo.join("ready"))
                .as_deref()
                .is_ok_and(|s| s == "ready")
                .then_some(())
        })
        .await;
    }

    pub fn context(&self) -> artifactize_core::runs::Context {
        artifactize_core::runs::Context::new(&self.repo, Some(&self.state), self.executable())
            .expect("bind the public library interface to the fixture")
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        // Release our commands even if the CLI under test is broken. If the workspace
        // disappears before a child sees the release, the fixture exits independently.
        if let Ok(entries) = fs::read_dir(self._root.path()) {
            for repo in entries
                .flatten()
                .filter(|entry| entry.path().join(".artifactize").is_dir())
            {
                let _ = fs::write(repo.path().join("release"), "release");
            }
        }
    }
}

pub(crate) fn json_output(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "invalid CLI JSON: {error}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

pub(crate) fn verify_session_events<'a>(session: &'a Value, surface: &str) -> &'a [Value] {
    let events = session["events"]
        .as_array()
        .filter(|events| !events.is_empty())
        .unwrap_or_else(|| panic!("VE-OWN-RECORDS: {surface} must expose saved review events"));
    for (index, record) in events.iter().enumerate() {
        require_verify_record(record).unwrap_or_else(|error| {
            panic!(
                "VE-OWN-RECORDS: {surface} record {index} is not a Verify event: {error}: {record}"
            )
        });
    }
    events
}

fn require_verify_record(record: &Value) -> Result<(), String> {
    let event: Event = serde_json::from_value(record.clone()).map_err(|error| error.to_string())?;
    // The reader preserves legacy fields in headers and verdicts. Fresh reviews
    // of these fixtures have only the current Verify fields.
    match &event.kind {
        Kind::Review(header) if !header.extra.is_empty() => {
            return Err(format!(
                "undeclared header fields: {:?}",
                header.extra.keys()
            ));
        }
        Kind::End(End::Completed(result)) if !result.earlier.is_empty() => {
            return Err(format!(
                "undeclared verdict fields: {:?}",
                result.earlier.keys()
            ));
        }
        _ => {}
    }
    // Parsing alone can ignore fields. Require the complete wire shape, while leaving
    // provider parameters, tool values, and prose as payloads rather than event records.
    let canonical = serde_json::to_value(event).map_err(|error| error.to_string())?;
    if &canonical != record {
        return Err(format!("expected the Verify wire shape {canonical}"));
    }
    Ok(())
}

#[test]
fn verify_record_shape_rejects_generic_chat_messages() {
    use serde_json::json;

    let verify = json!({
        "kind": "message", "turn": 1,
        "message": {"role": "assistant", "id": "msg_fixture", "content": [{"type": "text", "text": "fixture"}]}
    });
    require_verify_record(&verify).expect("VE-OWN-RECORDS: a native Verify message is accepted");
    let foreign = json!({"kind": "message", "role": "assistant", "content": "fixture"});
    assert!(
        require_verify_record(&foreign).is_err(),
        "VE-OWN-RECORDS: a generic Chat message is not a Verify message"
    );
    let mut mixed = verify;
    mixed["role"] = foreign["role"].clone();
    mixed["content"] = foreign["content"].clone();
    assert!(
        require_verify_record(&mixed).is_err(),
        "VE-OWN-RECORDS: a valid Verify envelope cannot carry foreign record fields"
    );
}

pub(crate) async fn until<T>(mut read: impl AsyncFnMut() -> Option<T>) -> T {
    tokio::time::timeout(WATCHDOG, async {
        loop {
            if let Some(result) = read().await {
                return result;
            }
            tokio::time::sleep(POLL).await;
        }
    })
    .await
    .expect("controlled fixture reached the expected visible state")
}

pub(crate) fn runtime(id: &str, action: &str) -> String {
    let path = artifactize_core::platform::path_text(Path::new(env!(
        "CARGO_BIN_EXE_verify-contract-fixture"
    )));
    let path = Value::String(path);
    format!("eval {id} : runtime(command = {path}, args = [\"{action}\"]) = {{ title = \"{id}\" }}")
}

pub(crate) fn artifact(id: &str, body: &str) -> String {
    format!("artf {id} : files = {{ path = \"content.txt\"\n{body}\n}}\n")
}

pub(crate) fn declare_outcomes(project: &Project) {
    let positive = artifact("green", &runtime("check", "pass"));
    let negative = artifact("red", &runtime("check", "red"));
    let absent = artifactize_core::platform::path_text(
        &project.repo.join("fixture-not-installed").join("program"),
    );
    let error = artifact(
        "error",
        &format!(
            "eval check : runtime(command = {}, args = []) = {{ title = \"Cannot start\" }}",
            Value::String(absent)
        ),
    );
    let incomplete = artifact(
        "incomplete",
        &runtime("check", "pass").replace(
            "title = \"check\"",
            "title = \"Dependency deferred\"\n deps = [yellow]",
        ),
    );
    let human = artifact(
        "yellow",
        "eval sign : human = { title = \"Person signs off\"\n instruction = \"Read the contract input.\" }",
    );
    project.declare(&format!("{positive}{negative}{error}{incomplete}{human}"));
    project.json(
        "CLI-OUTCOME / MCP-SIGNOFFS",
        &["limits", "--signoff-idle-grace", "0", "--json"],
    );
}
