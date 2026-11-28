use crate::support::{Project, WATCHDOG, declare_outcomes, json_output, platform, until};
use serde_json::json;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};

#[test]
fn settled_exit_codes_and_released_selectors() {
    let project = Project::new();
    declare_outcomes(&project);
    for (selector, status, code) in [
        ("green", "GREEN", 0),
        ("red", "RED", 1),
        ("error", "ERROR", 2),
        ("incomplete/check", "INCOMPLETE", 4),
        ("yellow", "YELLOW", 5),
    ] {
        let output = project.run(&["verify", selector, "--wait", "--json"]);
        assert_eq!(
            output.status.code(),
            Some(code),
            "CLI-OUTCOME / CLI-RELEASED / VE-UNCHANGED: {selector}: {output:?}"
        );
        let run = json_output(&output);
        assert_eq!(run["status"], status, "CLI-OUTCOME / CLI-JSON: {selector}");
        let id = run["id"].as_str().unwrap();
        let show = project.run(&["run", "show", id, "--wait"]);
        assert_eq!(
            show.status.code(),
            Some(code),
            "CLI-OUTCOME: waiting on known {status} Run"
        );
        assert_eq!(
            json_output(&show)["id"],
            id,
            "CLI-RELEASED: run show gives JSON by default"
        );
    }
}

#[tokio::test]
async fn timeout_and_interrupt_stop_observation_not_the_run() {
    let project = Project::new();
    project.gate();
    let accepted = project.run(&["verify", "--all", "--request-key", "watch-test"]);
    assert!(
        accepted.status.success(),
        "CLI-SUBMIT: a gated Run is accepted without waiting for settlement"
    );
    let stdout = std::str::from_utf8(&accepted.stdout).unwrap();
    let reference: artifactize_core::types::RunId = stdout.trim().parse().unwrap();
    let run = reference.as_str();
    assert_eq!(
        project.json("CLI-SUBMIT", &["run", "show", run])["id"],
        run,
        "CLI-SUBMIT: default text prints the accepted Run's exact ID"
    );
    project.ready().await;
    let timed_out = project.run(&["run", "show", run, "--wait", "--timeout-ms", "1"]);
    assert_eq!(
        timed_out.status.code(),
        Some(3),
        "CLI-OUTCOME: held Run times out"
    );
    assert_eq!(
        json_output(&timed_out)["status"],
        "RUNNING",
        "CLI-SUBMIT: timeout does not cancel"
    );

    for mode in ["--watch", "--wait"] {
        let mut command = project.command();
        platform::interruptible(&mut command);
        let mut observer = tokio::process::Command::from(command)
            .args(["verify", "--all", mode, "--request-key", "watch-test"])
            .stdout(if mode == "--watch" {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stderr(if mode == "--wait" {
                Stdio::piped()
            } else {
                Stdio::inherit()
            })
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        // These are observation events emitted after interrupt registration, not the
        // detached submission's earlier acceptance. The runtime is still gated.
        let line = if mode == "--watch" {
            first_line(observer.stdout.take().unwrap()).await
        } else {
            first_line(observer.stderr.take().unwrap()).await
        };
        if mode == "--watch" {
            let event: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(
                event["kind"], "update",
                "CLI-RELEASED: --watch streams a live update"
            );
            assert_eq!(
                event["data"]["run"], run,
                "CLI-RELEASED: update names the accepted Run"
            );
            assert_eq!(
                event["data"]["counts"]["running"], 1,
                "CLI-SUBMIT: observe active evaluation before interrupting"
            );
        } else {
            assert!(
                line.starts_with(&format!("Started {run} ")),
                "CLI-SUBMIT: --wait begins its observation: {line}"
            );
        }
        platform::interrupt(observer.id().unwrap()).unwrap();
        let result = tokio::time::timeout(WATCHDOG, observer.wait())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            result.code(),
            Some(130),
            "CLI-OUTCOME: keyboard interruption of {mode}"
        );
        assert_eq!(
            project.json("CLI-SUBMIT", &["run", "show", run])["status"],
            "RUNNING",
            "CLI-SUBMIT / CLI-CANCEL: interrupted {mode} detaches"
        );
    }
    project.release();
    assert_eq!(
        project.json("CLI-CANCEL", &["run", "show", run, "--wait"])["status"],
        "GREEN",
        "CLI-CANCEL: no cancellation from either observer"
    );
}

async fn first_line(stream: impl tokio::io::AsyncRead + Unpin) -> String {
    tokio::time::timeout(WATCHDOG, BufReader::new(stream).lines().next_line())
        .await
        .unwrap()
        .unwrap()
        .expect("observer emits its readiness event")
}

#[tokio::test]
async fn watch_emits_a_later_outcome_and_returns_its_exit_code() {
    let project = Project::new();
    project.gate();
    let mut observer = tokio::process::Command::from(project.command())
        .args(["verify", "--all", "--watch"])
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stream = BufReader::new(observer.stdout.take().unwrap()).lines();
    let line = tokio::time::timeout(WATCHDOG, stream.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let update: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(
        update["kind"], "update",
        "CLI-RELEASED: watch starts with live state"
    );
    project.ready().await;
    project.release();
    let outcome = tokio::time::timeout(WATCHDOG, async {
        while let Some(line) = stream.next_line().await.unwrap() {
            let event: serde_json::Value = serde_json::from_str(&line).unwrap();
            if event["kind"] == "outcome" {
                return event;
            }
        }
        panic!("CLI-RELEASED: --watch exited before emitting its outcome");
    })
    .await
    .unwrap();
    assert_eq!(
        outcome["data"]["run"], update["data"]["run"],
        "CLI-RELEASED: outcome is for the watched Run"
    );
    assert_eq!(
        outcome["data"]["verdict"], "GREEN",
        "CLI-OUTCOME: watch reports the settled verdict"
    );
    let status = tokio::time::timeout(WATCHDOG, observer.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        status.code(),
        Some(0),
        "CLI-OUTCOME: watch exits with the settled verdict"
    );
}

#[tokio::test]
async fn explicit_cancel_targets_the_run_and_keeps_released_status() {
    let project = Project::new();
    project.declare(&format!(
        "{}{}",
        crate::support::artifact("app", &crate::support::runtime("check", "gate")),
        crate::support::artifact("other", &crate::support::runtime("check", "gate-cli"))
    ));
    let id = project.json("CLI-SUBMIT", &["verify", "app", "--json"])["run"]
        .as_str()
        .unwrap()
        .to_owned();
    let other = project.json("CLI-SUBMIT", &["verify", "other", "--json"])["run"]
        .as_str()
        .unwrap()
        .to_owned();
    project.ready().await;
    until(|| async { project.repo.join("ready-cli").is_file().then_some(()) }).await;
    assert_eq!(
        project.json("CLI-CANCEL", &["run", "cancel", &id])["cancellation_requested"],
        true,
        "CLI-CANCEL: explicit cancellation accepted"
    );
    let cancelled = project.run(&["run", "show", &id, "--wait"]);
    assert_eq!(
        cancelled.status.code(),
        Some(2),
        "CLI-RELEASED: a cancelled Run has the released error exit"
    );
    assert_eq!(
        json_output(&cancelled)["error"],
        "Run was cancelled.",
        "CLI-CANCEL: same Run, cancelled"
    );
    assert_eq!(
        project.json("CLI-CANCEL", &["run", "show", &other])["status"],
        "RUNNING",
        "CLI-CANCEL: a separately active Run is not cancelled"
    );
    project.release();
    assert_eq!(
        project.json("CLI-CANCEL", &["run", "show", &other, "--wait"])["status"],
        "GREEN",
        "CLI-CANCEL: the unrelated Run settles normally"
    );
}

#[test]
fn cli_reports_only_its_own_stack() {
    let project = Project::new();
    project.declare(&crate::support::artifact("app", "basis = true"));
    let output = project.run(&["--help"]);
    let help = String::from_utf8_lossy(&output.stdout);
    let commands: Vec<_> = help
        .lines()
        .skip_while(|line| *line != "Commands:")
        .skip(1)
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    assert_eq!(
        commands,
        [
            "monitor", "review", "tools", "mcp", "login", "logout", "provider", "plugin", "remote",
            "doctor", "prune", "limits", "models", "verify", "status", "run", "request", "session",
            "cache", "config", "server", "help"
        ],
        "CLI-OWN-STACK / CLI-RELEASED: only the released Verify and Review commands are advertised"
    );
    for name in ["chat", "chat-agent", "chat-cli", "chat-daemon"] {
        let command = project.run(&[name, "list", "--json"]);
        assert_eq!(
            command.status.code(),
            Some(2),
            "CLI-OWN-STACK: {name} is not dispatchable"
        );
        let error = json_output(&command);
        assert!(
            error["error"].as_str().is_some_and(
                |error| error.contains("unrecognized subcommand") && error.contains(name)
            ),
            "CLI-OWN-STACK: {name} fails at command dispatch, not within an undocumented command: {error}"
        );
    }
    let doctor = project.json("CLI-OWN-STACK", &["doctor", "--json"]);
    let mut checks: Vec<_> = doctor["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|check| check["name"].as_str().unwrap())
        .collect();
    checks.sort_unstable();
    assert_eq!(
        checks,
        [
            "anthropic",
            "claude-agent",
            "codex",
            "config",
            "desktop",
            "gemini",
            "limits",
            "openai",
            "providers",
            "release",
            "remote",
            "schema",
            "sessions",
            "state"
        ],
        "CLI-OWN-STACK: diagnostics check only the local Verify stack"
    );
    let bad = project.run(&["config", "check", "--not-a-flag", "--json"]);
    assert_eq!(
        bad.status.code(),
        Some(2),
        "CLI-RELEASED: invalid command line is refused"
    );
    assert_ne!(
        json!(help),
        json!(""),
        "CLI-RELEASED: help remains readable text"
    );
}
