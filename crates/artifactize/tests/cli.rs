#[path = "support/run.rs"]
mod owned_run;
use owned_run::Watcher;

use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    time::Duration,
};

use serde_json::{Value, json};

#[path = "../../artifactize-core/tests/support/mod.rs"]
mod support;
use support::runs::RecordOutput;

struct Fixture {
    _root: owned_run::Root,
    repo: PathBuf,
    state: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        Self::from_root(support::os::tempdir())
    }

    fn from_root(root: tempfile::TempDir) -> Self {
        let root = owned_run::Root::from(root);
        let repo = root.path().join("repo");
        root.track(&root.path().join("state"), &repo);
        let runtime = |command: &str| json!({"kind": "runtime", "command": command, "args": []});
        for (name, profile) in [
            ("green", runtime(&support::os::true_program())),
            ("red", runtime(&support::os::false_program())),
            ("broken", runtime("artifactize-missing-program")),
            ("human", json!({"kind": "human"})),
        ] {
            let mut declaration = json!({
                "name": name,
                "fingerprint":false,
                "evals": [
                    {
                        "id": "check",
                        "title": name,
                        "profile": profile,
                        "payload": {"instruction": "Check."},
                    },
                ],
            });
            if name == "green" {
                declaration["fingerprint"] =
                    json!({"script":{"command": support::os::printf_program(), "args": ["v1"]}});
            }
            fs::create_dir_all(repo.join(name)).unwrap();
            support::declaration::write(
                &(repo),
                repo.join(name).join("index.artf"),
                declaration.to_string(),
            )
            .unwrap();
        }
        Self {
            state: root.path().join("state"),
            repo,
            _root: root,
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(support::os::cli());
        command
            // The declarations name `true`, `false` and `printf` for PATH to find.
            .env("PATH", support::os::path())
            .env("ARTIFACTIZE_REMOTE", "off")
            .env_remove("ARTIFACTIZE_REMOTE_TOKEN")
            .env_remove("ARTIFACTIZE_REMOTE_SHARE")
            .arg("--repo")
            .arg(&self.repo)
            .arg("--state-dir")
            .arg(&self.state);
        support::os::sign_in_as(&mut command, "alice");
        command
    }

    fn submit_human(&self) -> String {
        // Observe the submit-only command output, not the saved audit.
        let output = support::os::run(self.command().args(["verify", "human", "--json"]));
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        parse(&output)["run"].as_str().unwrap().to_owned()
    }

    fn json(&self, args: &[&str], code: i32) -> Value {
        let output = self
            .command()
            .args(args)
            .arg("--json")
            .record_output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
        parse(&output)
    }
}

#[test]
fn malformed_identity_usage_errors_precede_state_access_and_missing_keys_keep_their_codes() {
    let fixture = Fixture::new();
    for args in [
        vec!["run", "show", "../escape"],
        vec!["request", "list", "--run", ".."],
        vec!["request", "show", "a/b"],
        vec!["request", "claim", "a/b"],
        vec!["request", "unclaim", "a/b"],
        vec!["request", "tool", "a/b", "inspect"],
        vec!["request", "submit", "a/b", "--verdict", "GREEN"],
        vec!["review", "a/b"],
        vec!["cache", "show", "missing"],
        vec!["cache", "rm", "missing"],
        vec!["server", "rm", "missing"],
    ] {
        let json = fixture.json(&args, 2);
        assert!(
            json["error"].as_str().unwrap().contains("Invalid"),
            "{args:?}: {json}"
        );
        let output = fixture.command().args(&args).record_output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("invalid value")
                && stderr.contains("Invalid")
                && stderr.contains("--help"),
            "{args:?}: {stderr}"
        );
        assert!(
            !fixture.state.exists(),
            "malformed identity created state: {args:?}"
        );
    }
    let key = "f".repeat(64);
    assert_eq!(fixture.json(&["cache", "show", &key], 4), Value::Null);
    assert_eq!(
        fixture.json(&["cache", "show", &key, "--history"], 4),
        json!([])
    );
    assert_eq!(
        fixture.json(&["cache", "rm", &key], 0),
        json!({"removed":false})
    );
    assert!(!fixture.state.exists());
}

#[test]
fn remote_login_rejects_bad_inputs_without_echoing_credentials() {
    let fixture = Fixture::new();
    let url = "https://user:do-not-echo@example.test/";
    let json = fixture.json(&["remote", "login", url], 2);
    let error = json["error"].as_str().unwrap();
    assert!(error.contains("must not contain credentials"), "{error}");
    assert!(!error.contains("do-not-echo"), "{error}");

    let output = fixture
        .command()
        .args(["remote", "login", url])
        .record_output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("must not contain credentials"), "{stderr}");
    assert!(!stderr.contains("do-not-echo"), "{stderr}");

    let mut child = Watcher::new(support::os::start(
        fixture
            .command()
            .args(["remote", "login", "https://example.test", "--json"])
            .stdin(std::process::Stdio::piped()),
    ));
    use std::io::Write;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"do-not-echo invalid-token\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let json = parse(&output);
    let error = json["error"].as_str().unwrap();
    assert!(
        error.contains("printable ASCII characters without spaces"),
        "{error}"
    );
    assert!(!error.contains("do-not-echo"), "{error}");
    assert!(output.stderr.is_empty());
    assert!(!fixture.state.exists());
}

fn parse(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"))
}

async fn waiting_run(fixture: &Fixture, id: &str) -> artifactize_core::types::RequestId {
    use artifactize_core::types::{RequestStatus, RunStatus};

    const WATCHDOG: Duration = Duration::from_secs(30);
    owned_run::subscribed(&fixture.state, async |changes| {
        tokio::time::timeout(support::os::patience(WATCHDOG), async {
            loop {
                let run = artifactize_core::store::read_run(&fixture.state, id)
                    .await
                    .unwrap();
                if run.run.status() == RunStatus::WaitingHuman
                    && let Some(request) = run.requests.iter().find(|request| {
                        request.eval_id == "human/check"
                            && request.status() == RequestStatus::Deferred
                    })
                {
                    return request.id.clone();
                }
                changes.next_reconciled().await;
            }
        })
        .await
        .expect("Run did not save WAITING_HUMAN with its deferred sign-off")
    })
    .await
}

#[tokio::test]
async fn exit_codes_cover_outcomes_waits_and_usage_errors() {
    let fixture = Fixture::new();
    owned_run::hold_signoffs(&fixture.state);
    let submitted = fixture.submit_human();
    let run = submitted.as_str();
    let waiting = waiting_run(&fixture, run).await;
    let id = waiting.as_str();
    // The live claim keeps the Run open until this fixture supplies a verdict.
    fixture.json(&["request", "claim", id], 0);
    // The live claim keeps the Run open, so the product's own deadline determines the exit.
    // Leave room for the initial SQLite read even on a loaded builder. The test asserts
    // the outcome, not how much wall time elapsed.
    const WAIT_MS: &str = "5000";
    let expired = fixture
        .command()
        .args(["run", "show", run, "--wait", "--timeout-ms", WAIT_MS])
        .record_output()
        .unwrap();
    assert_eq!(expired.status.code(), Some(3), "{expired:?}");
    assert_eq!(parse(&expired)["status"], "WAITING_HUMAN");
    assert_eq!(
        String::from_utf8_lossy(&expired.stderr).trim_end(),
        format!("Waiting timed out; Run {run} is still RUNNING."),
    );
    assert_eq!(
        artifactize_core::store::read_run(&fixture.state, run)
            .await
            .unwrap()
            .run
            .status(),
        artifactize_core::types::RunStatus::WaitingHuman
    );
    fixture.json(&["request", "submit", id, "--verdict", "GREEN"], 0);
    assert_eq!(
        fixture.json(&["run", "show", run, "--wait"], 0)["status"],
        "GREEN"
    );

    for (args, code, status) in [
        (vec!["verify", "--wait", "green"], 0, "GREEN"),
        (vec!["verify", "--wait", "red"], 1, "RED"),
        (vec!["verify", "--wait", "broken"], 2, "ERROR"),
        (
            vec!["verify", "--wait", "human", "--reuse-only", "human"],
            4,
            "INCOMPLETE",
        ),
    ] {
        let saved = fixture.json(&args, code);
        assert_eq!(saved["status"], status);
        let id = saved["id"].as_str().unwrap();
        let shown = fixture.json(&["run", "show", id], 0);
        assert_eq!(shown["status"], saved["status"]);
        assert_eq!(shown["requests"], saved["requests"]);
        fixture.json(&["run", "show", id, "--wait"], code);
    }
    fixture.json(&["status", "green"], 0);
    fixture.json(&["status", "red"], 1);
    fixture.json(&["cache", "show", &"f".repeat(64)], 4);

    for args in [
        vec!["--json", "status"],
        vec!["status", "--repo", "."],
        vec!["verify"],
        vec!["verify", "green", "--all"],
        vec!["verify", "green", "--wait", "--watch"],
        vec!["verify", "green", "--bogus"],
        vec!["verify", "green", "--jobs", "0"],
        vec!["verify", "green", "--reuse-only", "model"],
        vec!["run"],
        vec!["run", "show", run, "--timeout-ms", "5"],
        vec!["run", "show", run, "--wait", "--timeout-ms", "0"],
        vec!["run", "show", "missing"],
        vec!["monitor", "--all"], // The fixture already passes --repo.
        // Removed in 0.5.0 with the chatgpt backend.
        vec!["models", "chatgpt"],
    ] {
        let error = fixture.json(&args, 2)["error"].as_str().unwrap().to_owned();
        assert!(
            !error.is_empty() && !error.contains("Usage:"),
            "{args:?}: {error}"
        );
    }
    let output = fixture
        .command()
        .args(["verify", "--wait", "green", "--all"])
        .record_output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Usage:"));
    for args in [["help", "verify"], ["run", "--help"], ["models", "--help"]] {
        let output = fixture.command().args(args).record_output().unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("Usage: artifactize"));
    }
}

#[test]
fn remote_login_rejects_an_oversized_secret_even_when_its_prefix_trims_to_a_valid_token() {
    let fixture = Fixture::new();
    let mut child = Watcher::new(support::os::start(
        fixture
            .command()
            .args(["remote", "login", "https://example.test", "--json"])
            .stdin(std::process::Stdio::piped()),
    ));
    use std::io::Write;
    // The prefix looks valid after trimming, but the full line is not a credential.
    let line = format!("fixture-secret{}not-part-of-the-prefix\n", " ".repeat(8192));
    let written = child.stdin.take().unwrap().write_all(line.as_bytes());
    if let Err(error) = written {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let error = parse(&output)["error"].as_str().unwrap().to_owned();
    assert!(error.contains("line exceeds"), "{error}");
    assert!(!error.contains("fixture-secret"));
}

#[test]
fn run_fixture_releases_executor_supervisor_and_sqlite_on_return_and_unwind() {
    for unwind in [false, true] {
        let parent = owned_run::Root::from(support::os::tempdir());
        let mut fixture = Fixture::from_root(support::os::tempdir_in(parent.path(), "run-"));
        // The ancestor also owns the submission scope: if cleanup or an observation fails,
        // it must release the same Run or retain its inputs, never recursively delete them.
        parent.track(&fixture.state, &fixture.repo);
        let id = fixture.submit_human().parse().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let view = runtime.block_on(owned_run::human_waiting(&fixture.state, &id));
        drop(runtime);
        let control = view.run.control.unwrap();
        let artifactize_core::runs::Worker::Admitted { owner } = control.worker else {
            panic!("the waiting fixture has its admitted executor");
        };
        let supervisor = control.supervisor.expect("the real Run has a supervisor");
        let identities = [owner, supervisor];
        assert!(identities.iter().all(|identity| {
            support::os::same_process_running(identity.pid.get(), identity.start_time)
        }));

        // Retaining inputs must not bypass Root's cleanup: observe actual SQLite closure
        // and both process exits after Root drops. The parent owns the retained test files.
        let state = fixture.state.clone();
        fixture._root.retain_inputs();
        let result = std::panic::catch_unwind(move || {
            let _fixture = fixture;
            assert!(!unwind, "Run fixture assertion unwind probe");
        });
        assert_eq!(result.is_err(), unwind);
        assert!(state.is_dir());
        assert!(identities.iter().all(|identity| {
            !support::os::same_process_running(identity.pid.get(), identity.start_time)
        }));
        assert!(
            support::os::database_released(&state.join(artifactize_core::store::DATABASE)).unwrap(),
            "Run cleanup closes SQLite before returning on both paths"
        );
    }
}

#[test]
fn version_matches_package() {
    let output = Command::new(support::os::cli())
        .arg("--version")
        .record_output()
        .unwrap();

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!("artifactize {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn redirected_help_never_waits_for_input() {
    assert_help_does_not_read_input(Command::new(support::os::cli()));
}

// Only Windows creates or suppresses a console for desktop launches.
#[cfg(windows)]
#[test]
fn console_launch_modes_never_wait_for_redirected_input() {
    for with_console in [true, false] {
        let mut command = Command::new(support::os::cli());
        support::os::console_launch(&mut command, with_console);
        assert_help_does_not_read_input(command);
    }
}

fn assert_help_does_not_read_input(mut command: Command) {
    let child = support::os::start(command.stdin(std::process::Stdio::piped()));
    let mut child = Watcher::new(child);
    // Open, empty stdin cannot return EOF. Help must finish without reading it.
    let input = child.stdin.take().unwrap();
    let output = child.wait_with_output().unwrap();
    drop(input);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Usage: artifactize"));
    assert!(!text.contains("Press Enter"));
}

#[test]
fn tools_facade_matches_the_standalone_cli() {
    let root = support::os::tempdir();
    fs::write(
        support::declaration::source_path(root.path().join("notes.md")),
        "# First\nalpha\n# Next\nomega\n",
    )
    .unwrap();
    let standalone = support::os::tools_binary(&support::os::cli());
    // Use the actual trusted program for the help tool, not clap help navigation.
    let program = standalone.to_str().unwrap();
    for (args, code) in [
        (vec!["--version"], 0),
        (vec!["read", "notes.md"], 0),
        (vec!["list"], 0),
        (vec!["glob", "*.md"], 0),
        (vec!["grep", "--case-insensitive", "ALPHA"], 0),
        (vec!["section", "notes.md", "First"], 0),
        (vec!["help", program, "read"], 0),
        // These repeated flags are target-program arguments, not facade globals.
        (
            vec![
                "help", program, "--json", "--json", "--repo", "one", "--repo", "two",
            ],
            1,
        ),
        (vec!["read", "../escape"], 1),
        (vec!["section", "notes.md", "Absent"], 1),
        (vec!["read"], 2),
        (vec!["unknown"], 2),
    ] {
        let direct = Command::new(standalone)
            .current_dir(root.path())
            .args(&args)
            .record_output()
            .unwrap();
        let facade = Command::new(support::os::cli())
            .current_dir(root.path())
            .arg("tools")
            .args(&args)
            .record_output()
            .unwrap();
        assert_eq!(direct.status.code(), Some(code), "{args:?}: {direct:?}");
        assert_eq!(
            facade.status.code(),
            direct.status.code(),
            "{args:?}: {facade:?}"
        );
        assert_eq!(facade.stdout, direct.stdout, "{args:?}");
        if code != 2 {
            assert_eq!(facade.stderr, direct.stderr, "{args:?}");
        }
        match args.as_slice() {
            ["read", "notes.md"] => assert_eq!(facade.stdout, b"# First\nalpha\n# Next\nomega\n"),
            ["section", "notes.md", "First"] => assert_eq!(facade.stdout, b"# First\nalpha\n"),
            ["list"] => assert_eq!(
                parse(&facade)["entries"],
                json!([{"kind":"file", "name":"notes.md", "path":"notes.md"}]),
            ),
            ["glob", "*.md"] => assert_eq!(parse(&facade)["files"], json!(["notes.md"])),
            ["grep", "--case-insensitive", "ALPHA"] => assert_eq!(
                parse(&facade)["matches"],
                json!([{"path":"notes.md", "line":2, "text":"alpha"}]),
            ),
            _ => {}
        }
    }
    let help = Command::new(support::os::cli())
        .args(["tools", "--help"])
        .record_output()
        .unwrap();
    assert!(help.status.success());
    let text = String::from_utf8(help.stdout).unwrap();
    for name in [
        "check", "read", "list", "glob", "grep", "section", "help", "open",
    ] {
        assert!(
            text.lines().any(|line| line.trim_start().starts_with(name)),
            "{text}"
        );
        let output = Command::new(support::os::cli())
            .args(["tools", name, "--help"])
            .record_output()
            .unwrap();
        assert!(output.status.success(), "{name}: {output:?}");
    }
}

#[test]
fn help_is_displayed_without_arguments() {
    let output = Command::new(support::os::cli()).record_output().unwrap();
    let help = Command::new(support::os::cli())
        .arg("--help")
        .record_output()
        .unwrap();

    assert!(output.status.success());
    assert!(help.status.success());
    assert!(output.stderr.is_empty());
    assert!(help.stderr.is_empty());
    assert_eq!(output.stdout, help.stdout);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Usage: artifactize"));
    assert!(text.contains("--repo <PATH>"));
    assert!(text.contains("--state-dir <PATH>"));
    assert!(text.contains("--json"));
    assert!(
        text.lines()
            .any(|line| line.trim_start().starts_with("mcp"))
    );
    assert!(
        !text
            .lines()
            .any(|line| line.trim_start().starts_with("graph")),
        "graph is hidden or removed: {text}"
    );
}

#[test]
fn graph_moved_under_config() {
    let fixture = Fixture::new();
    let output = fixture
        .command()
        .args(["config", "--help"])
        .record_output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    for command in ["check", "graph"] {
        assert!(
            text.lines()
                .any(|line| line.trim_start().starts_with(command)),
            "{text}"
        );
    }
    assert_eq!(
        fixture.json(&["config", "graph", "green"], 0)["artifacts"]
            .as_object()
            .unwrap()
            .len(),
        1
    );
    let hint = r#"graph moved to "artifactize config graph""#;
    for args in [
        vec!["graph"],
        vec!["graph", "green"],
        vec!["graph", "--compact"],
        vec!["graph", "--help"],
    ] {
        let output = fixture.command().args(&args).record_output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty());
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            format!("{hint}\n")
        );
    }
    assert_eq!(fixture.json(&["graph", "green"], 2), json!({"error": hint}));
}

#[test]
fn dropped_commands_and_flags_are_rejected() {
    for args in [
        vec!["plan"],
        vec!["history"],
        vec!["run", "summary", "missing"],
        vec!["request", "summary", "missing"],
        vec!["request", "show", "missing", "--full"],
        vec!["request", "tool", "missing", "inspect", "--args", "{}"],
        vec!["run", "history"],
        vec!["verify", "--all", "--full"],
        vec!["run", "show", "missing", "--full"],
        vec!["verify", "--critic", "artifact/check"],
        vec!["verify", "--critics", "artifact/check"],
        vec!["verify", "--critics-file", "selection.json"],
    ] {
        let output = Command::new(support::os::cli())
            .args(&args)
            .record_output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("unrecognized subcommand") || error.contains("unexpected argument"),
            "{error}"
        );
    }
}
