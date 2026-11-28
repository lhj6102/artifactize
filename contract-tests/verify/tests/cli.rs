use crate::support::{Project, WATCHDOG, declare_outcomes, json_output, platform};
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
    let output = project.run(&["verify", "green"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("run-"),
        "CLI-SUBMIT / CLI-RELEASED: detached default prints the Run ID: {output:?}"
    );
}

#[tokio::test]
async fn timeout_and_interrupt_stop_observation_not_the_run() {
    let project = Project::new();
    project.gate();
    let accepted = project.json(
        "CLI-SUBMIT",
        &["verify", "--all", "--request-key", "watch-test", "--json"],
    );
    let run = accepted["run"]
        .as_str()
        .expect("CLI-SUBMIT: accepted Run reference");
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

    let mut command = project.command();
    platform::interruptible(&mut command);
    let mut observer = tokio::process::Command::from(command)
        .args(["verify", "--all", "--watch", "--request-key", "watch-test"])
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
    let event: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(
        event["data"]["run"], run,
        "CLI-SUBMIT / CLI-RELEASED: --watch streams the accepted Run as JSON Lines"
    );
    platform::interrupt(observer.id().unwrap()).unwrap();
    let result = tokio::time::timeout(WATCHDOG, observer.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        result.code(),
        Some(130),
        "CLI-OUTCOME: keyboard interruption"
    );
    assert_eq!(
        project.json("CLI-SUBMIT", &["run", "show", run])["status"],
        "RUNNING",
        "CLI-SUBMIT / CLI-CANCEL: interrupted watch detaches"
    );
    project.release();
    assert_eq!(
        project.json("CLI-CANCEL", &["run", "show", run, "--wait"])["status"],
        "GREEN",
        "CLI-CANCEL: no cancellation from either observer"
    );
}

#[tokio::test]
async fn explicit_cancel_targets_the_run_and_keeps_released_status() {
    let project = Project::new();
    project.gate();
    let id = project.json("CLI-SUBMIT", &["verify", "--all", "--json"])["run"]
        .as_str()
        .unwrap()
        .to_owned();
    project.ready().await;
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
        let command = project.run(&[name, "list"]);
        assert_eq!(
            command.status.code(),
            Some(2),
            "CLI-OWN-STACK: {name} is not dispatchable"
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
