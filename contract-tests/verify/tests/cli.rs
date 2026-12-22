use crate::support::{
    Project, WATCHDOG, checked_output, declare_outcomes, json_output, platform, until,
};
use serde_json::{Value, json};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};

#[test]
fn settled_exit_codes_and_released_selectors() {
    let project = Project::new();
    declare_outcomes(&project);
    let help = project.run(&["run", "show", "--help"]);
    assert!(
        String::from_utf8_lossy(&help.stdout).contains("verify_url"),
        "CLI-WEB-LINKS: the skill probes this command for browser support"
    );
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
        let verify =
            url::Url::parse(run["verify_url"].as_str().expect("CLI-WEB-LINKS: Verify")).unwrap();
        assert_eq!(verify.host_str(), Some("127.0.0.1"));
        let origin = verify.origin().ascii_serialization();
        assert_eq!(verify.as_str(), format!("{origin}/?run={id}"));
        if status == "YELLOW" {
            let request = run["requests"][0]["id"].as_str().unwrap();
            assert_eq!(
                run["review_urls"],
                json!({request: format!("{origin}/?request={request}")})
            );
        } else {
            assert_eq!(run["review_urls"], json!({}));
        }
        for args in [
            vec!["verify", selector, "--watch", "--json"],
            vec!["run", "watch", id, "--json"],
        ] {
            let watch = project.run(&args);
            assert_eq!(
                watch.status.code(),
                Some(code),
                "CLI-OUTCOME: {args:?}: {watch:?}"
            );
            let outcome = std::str::from_utf8(&watch.stdout)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .find(|event| event["kind"] == "outcome")
                .expect("CLI-OUTCOME: watch emits the final outcome");
            assert_eq!(outcome["data"]["verdict"], status, "CLI-OUTCOME: {args:?}");
            let watched = outcome["data"]["run"].as_str().unwrap();
            assert_eq!(outcome["verify_url"], format!("{origin}/?run={watched}"));
            assert_eq!(
                outcome["review_urls"].as_object().unwrap().len(),
                usize::from(status == "YELLOW")
            );
        }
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
async fn detached_submission_and_observation_timeout_leave_the_run_active() {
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
    let replay = project.json(
        "CLI-RELEASED",
        &["verify", "--all", "--request-key", "watch-test", "--json"],
    );
    assert_eq!(
        replay["run"], run,
        "CLI-RELEASED: retry the same durable request key"
    );
    let verify = replay["verify_url"]
        .as_str()
        .expect("CLI-WEB-LINKS: JSON submission");
    assert!(verify.ends_with(&format!("/?run={run}")));
    assert!(
        std::str::from_utf8(&accepted.stderr)
            .unwrap()
            .contains(verify),
        "CLI-WEB-LINKS: plain submission keeps stdout to the ID and prints the URL on stderr"
    );
    assert_eq!(replay["review_urls"], json!({}));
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

    project.release();
    assert_eq!(
        project.json("CLI-CANCEL", &["run", "show", run, "--wait"])["status"],
        "GREEN"
    );
}

#[tokio::test]
async fn interrupting_a_fresh_wait_or_watch_detaches_from_its_own_run() {
    for mode in ["--watch", "--wait"] {
        let project = Project::new();
        project.gate();
        let mut command = project.command();
        platform::interruptible(&mut command);
        let mut observer = tokio::process::Command::from(command)
            .args(["verify", "--all", mode])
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
        // Keep the pipe alive through process exit; dropping it could end the observer
        // on a subsequent write instead of through the keyboard handler.
        let (run, stdout, stderr) = if mode == "--watch" {
            let mut lines = BufReader::new(observer.stdout.take().unwrap()).lines();
            let event: Value = serde_json::from_str(&next_line(&mut lines).await).unwrap();
            assert_eq!(
                event["kind"], "update",
                "CLI-RELEASED: --watch begins observation"
            );
            (
                event["data"]["run"].as_str().unwrap().to_owned(),
                Some(lines),
                None,
            )
        } else {
            let mut lines = BufReader::new(observer.stderr.take().unwrap()).lines();
            let line = next_line(&mut lines).await;
            let reference = line
                .strip_prefix("Started ")
                .unwrap()
                .split_whitespace()
                .next()
                .unwrap();
            (reference.to_owned(), None, Some(lines))
        };
        project.ready().await;
        let held = project.json("CLI-SUBMIT", &["run", "show", &run]);
        assert_eq!(
            held["requests"][0]["status"], "RUNNING",
            "CLI-SUBMIT: fresh submission started its own eval"
        );
        platform::interrupt(observer.id().unwrap()).unwrap();
        let result = tokio::time::timeout(WATCHDOG, observer.wait())
            .await
            .unwrap()
            .unwrap();
        drop((stdout, stderr));
        assert_eq!(
            result.code(),
            Some(130),
            "CLI-OUTCOME: keyboard interruption of fresh {mode}"
        );
        assert_eq!(
            project.json("CLI-SUBMIT", &["run", "show", &run])["status"],
            "RUNNING",
            "CLI-SUBMIT / CLI-CANCEL: interrupted {mode} detaches"
        );
        project.release();
        assert_eq!(
            project.json("CLI-CANCEL", &["run", "show", &run, "--wait"])["status"],
            "GREEN",
            "CLI-CANCEL: the Run submitted by {mode} can still finish"
        );
    }
}

async fn next_line<T: tokio::io::AsyncBufRead + Unpin>(lines: &mut tokio::io::Lines<T>) -> String {
    tokio::time::timeout(WATCHDOG, lines.next_line())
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
        json_output(&cancelled)["requests"][0]["errorCode"],
        "CANCELLED",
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

#[tokio::test]
async fn monitor_json_reports_the_live_catalog_and_initial_selection() {
    let project = Project::new();
    project.gate();
    let monitor = |args: &[&str]| {
        let output = checked_output(project.command_in(&project.repo, None).args(args));
        assert!(
            output.status.success(),
            "CLI-JSON: monitor {args:?}: {output:?}"
        );
        json_output(&output)
    };
    assert_eq!(
        monitor(&["monitor", "--all", "--json"]),
        json!({"selected":null,"branches":[],"unreadable":[]}),
        "CLI-JSON: an empty state is a readable Monitor catalog"
    );
    let accepted = project.json("CLI-SUBMIT", &["verify", "--all", "--json"]);
    let id = accepted["run"].as_str().unwrap();
    project.ready().await;
    let active = monitor(&["monitor", ".", "--json"]);
    let branch = &active["branches"][0];
    assert_eq!(
        branch["workspace"],
        artifactize_core::platform::path_text(&project.repo),
        "CLI-JSON: shows the selected workspace in the catalog"
    );
    assert_eq!(active["selected"], branch["place"]);
    assert_eq!(branch["runs"][0]["id"], id);
    assert_eq!(branch["runs"][0]["status"], "RUNNING");

    project.release();
    project.json("CLI-OUTCOME", &["run", "show", id, "--wait"]);
    let finished = monitor(&["monitor", "--all", "--json"]);
    assert!(finished["selected"].is_null());
    assert_eq!(finished["branches"][0]["runs"][0]["id"], id);
    assert_eq!(
        finished["branches"][0]["runs"][0]["status"], "GREEN",
        "CLI-JSON: Monitor reflects the same Run's new state"
    );
}

#[tokio::test]
async fn desktop_shortcuts_route_to_the_owned_app_and_review_rejects_json() {
    let project = Project::new();
    let bin = project.sibling("bundle");
    // A real CLI beside an owned Desktop fixture, never the user's Desktop install.
    let cli = platform::program_alias(project.executable(), &bin, "artifactize");
    platform::program_alias(
        std::path::Path::new(env!("CARGO_BIN_EXE_verify-contract-fixture")),
        &bin,
        "artifactize-desktop",
    );
    let command = || {
        let mut command = std::process::Command::new(&cli);
        command
            .current_dir(&project.repo)
            .arg("--state-dir")
            .arg(&project.state);
        command
    };
    for (index, (args, screen, scoped)) in [
        (&["monitor"][..], "monitor", false),
        (&["monitor", "."][..], "monitor", true),
        (&["review"][..], "review", false),
        (
            &["review", "--repo", ".", "--reviewer", "alice"][..],
            "review",
            true,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let receipt = bin.join(format!("desktop-{index}.json"));
        let output = checked_output(
            command()
                .env("ARTIFACTIZE_FIXTURE_DESKTOP_RECEIPT", &receipt)
                .args(args),
        );
        assert!(
            output.status.success(),
            "CLI-RELEASED: {args:?} launches its Desktop screen: {output:?}"
        );
        let forwarded = until(|| async {
            serde_json::from_str::<Vec<String>>(&std::fs::read_to_string(&receipt).ok()?).ok()
        })
        .await;
        let option = |name: &str| {
            forwarded.iter().enumerate().find_map(|(index, arg)| {
                if arg == name {
                    forwarded.get(index + 1).map(String::as_str)
                } else {
                    arg.strip_prefix(name)?.strip_prefix('=')
                }
            })
        };
        assert_eq!(forwarded[0], screen);
        let repository = option("--repo").map(|path| project.repo.join(path));
        assert_eq!(repository.is_some(), scoped);
        if let Some(repository) = repository {
            assert!(
                artifactize_core::platform::paths_equal(&repository, &project.repo),
                "CLI-RELEASED: shortcut selects the supplied worktree"
            );
        }
        assert_eq!(
            option("--state-dir").map(std::path::Path::new),
            Some(project.state.as_path())
        );
        if screen == "review" && scoped {
            assert_eq!(option("--reviewer"), Some("alice"));
        }
    }
    for args in [
        &["review", "--json"][..],
        &[
            "review",
            "run-WZFIN0-2",
            "--all",
            "--reviewer",
            "alice",
            "--json",
        ],
    ] {
        let output = checked_output(command().args(args));
        assert_eq!(
            output.status.code(),
            Some(2),
            "CLI-RELEASED: a Desktop shortcut refuses --json: {args:?}: {output:?}"
        );
        let report = json_output(&output);
        assert!(
            report["error"]
                .as_str()
                .is_some_and(|message| message.contains("Desktop") && message.contains("--json")),
            "CLI-JSON: Review reports the shortcut's usage error as JSON: {args:?}"
        );
    }
}

#[test]
fn cli_reports_only_its_own_stack() {
    let project = Project::new();
    project.declare(
        r#"
        tool diagnostic = { human preview = builtin(op = "read", args = ["@{path self}"]) }
        artf app : files & diagnostic = {
          path = "content.txt"
          eval review : human = {
            title = "Review the fixture"
            instruction = "Inspect the fixture content."
          }
        }
        "#,
    );
    let output = project.run(&["--help"]);
    let help = String::from_utf8_lossy(&output.stdout);
    let commands: std::collections::BTreeSet<_> = help
        .lines()
        .skip_while(|line| *line != "Commands:")
        .skip(1)
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    assert_eq!(
        commands,
        [
            "monitor", "review", "tools", "mcp", "provider", "plugin", "remote", "doctor", "prune",
            "limits", "models", "verify", "status", "run", "request", "session", "cache", "config",
            "help"
        ]
        .into_iter()
        .collect(),
        "CLI-OWN-STACK / CLI-RELEASED: only the released Verify and Review commands are advertised"
    );
    for name in ["chat", "chat-agent", "chat-daemon"] {
        let command = project.run(&[name, "list", "--json"]);
        assert_eq!(
            command.status.code(),
            Some(2),
            "CLI-OWN-STACK: {name} is not dispatchable"
        );
        let error = json_output(&command);
        assert!(
            error["error"]
                .as_str()
                .is_some_and(|error| error.contains(name)),
            "CLI-OWN-STACK: {name} fails at command dispatch, not within an undocumented command: {error}"
        );
    }
    // Program locations are values from the host, not diagnostic vocabulary. Exercise the
    // scanner against a legitimate Desktop path with a Chat-named parent directory.
    let location = project
        .repo
        .with_file_name("chat")
        .join("artifactize-desktop");
    let location = artifactize_core::platform::path_text(&location);
    assert_only_verify_diagnostics(&json!({"path": location}), &project, "doctor --json");
    let diagnostics = |args: &[&str], exit_code| {
        let output = project.run(args);
        let command = args.join(" ");
        assert_eq!(
            output.status.code(),
            Some(exit_code),
            "CLI-OWN-STACK: {command}: {output:?}"
        );
        assert!(
            !output.stdout.is_empty(),
            "CLI-OWN-STACK: {command} reports diagnostics"
        );
        let mut report = if args.contains(&"--json") {
            json_output(&output)
        } else {
            json!(String::from_utf8_lossy(&output.stdout))
        };
        if args.first() == Some(&"doctor") && args.contains(&"--json") {
            // The installed Desktop's path can be in a scratch/build directory named for Chat.
            // Normalize just that host value in the corresponding prose; the binary name still
            // passes the scanner and the check names are independently asserted below.
            if let Some(check) = report["checks"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|check| check["name"] == "desktop")
                && let Some(path) = check["details"]["path"].as_str()
                && let native = std::path::Path::new(path)
                && let Some(name) = native.file_name().and_then(std::ffi::OsStr::to_str)
                && let Some(line) = check["message"].as_str()
            {
                check["message"] = json!(line.replace(path, name));
            }
        } else if args.first() == Some(&"doctor")
            && let Some(text) = report.as_str()
        {
            report = json!(
                text.lines()
                    .map(|line| {
                        let Some((prefix, path)) =
                            line.split_once("The desktop app is installed: ")
                        else {
                            return line.to_owned();
                        };
                        let path = path.trim_end_matches('.');
                        let name = std::path::Path::new(path)
                            .file_name()
                            .and_then(std::ffi::OsStr::to_str)
                            .unwrap_or(path);
                        format!("{prefix}The desktop app is installed: {name}.")
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            );
        }
        assert_only_verify_diagnostics(&report, &project, &command);
        assert_only_verify_diagnostics(
            &json!(String::from_utf8_lossy(&output.stderr)),
            &project,
            &command,
        );
        report
    };
    let doctor = diagnostics(&["doctor", "--json"], 0);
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
            "antigravity",
            "claude",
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
    let sessions = doctor["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|check| check["name"] == "sessions")
        .unwrap();
    let details = &sessions["details"];
    assert_eq!(details["sessions"], 0);
    assert_eq!(details["bytes"], 0);
    assert!(
        details["enabled"].is_boolean(),
        "CLI-OWN-STACK: diagnostics describe Verify's Agent review store"
    );

    let tools = diagnostics(&["tools", "check", "--json"], 0);
    assert_eq!(
        tools["scopes"][0]["evalId"], "app/review",
        "CLI-OWN-STACK: tool diagnostics reach the declared Verify eval"
    );
    assert_eq!(
        tools["checks"][0]["tool"], "diagnostic_preview_app",
        "CLI-OWN-STACK: tool diagnostics report on the declared Verify tool"
    );
    let config = diagnostics(&["config", "check", "--json"], 0);
    assert_eq!(config["ok"], true);
    let remote = diagnostics(&["remote", "status", "--json"], 1);
    assert_eq!(remote["configured"], false);

    // The text reports are separate presentation paths. tools check always emits JSON.
    diagnostics(&["doctor"], 0);
    diagnostics(&["config", "check"], 0);
    diagnostics(&["remote", "status"], 1);
    let bad = project.run(&["config", "check", "--not-a-flag", "--json"]);
    assert_eq!(
        bad.status.code(),
        Some(2),
        "CLI-RELEASED: invalid command line is refused"
    );
}

fn assert_only_verify_diagnostics(report: &Value, project: &Project, command: &str) {
    match report {
        Value::Object(fields) => {
            for (name, value) in fields {
                assert_only_verify_diagnostics(&json!(name), project, command);
                assert_only_verify_diagnostics(value, project, command);
            }
        }
        Value::Array(values) => values
            .iter()
            .for_each(|value| assert_only_verify_diagnostics(value, project, command)),
        Value::String(text) => {
            // ChatGPT is Verify's Codex login, not the Chat stack.
            let root = project.repo.parent().unwrap();
            let text = text
                .replace(&artifactize_core::platform::path_text(root), "")
                .to_ascii_lowercase()
                .replace("chatgpt", "");
            let path = std::path::Path::new(text.trim_end_matches('.'));
            let text = if path.is_absolute() {
                path.file_name()
                    .and_then(std::ffi::OsStr::to_str)
                    .unwrap_or(&text)
            } else {
                text.as_str()
            };
            let words: Vec<_> = text
                .split(|ch: char| !ch.is_ascii_alphanumeric())
                .filter(|word| !word.is_empty())
                .collect();
            let reports_other_stack = words.iter().any(|word| {
                *word == "chat"
                    || [
                        "acp",
                        "chatagent",
                        "chatdaemon",
                        "chatsession",
                        "chatstore",
                        "workspacetrust",
                        "agentclientprotocol",
                    ]
                    .iter()
                    .any(|prefix| word.starts_with(prefix))
            }) || words
                .windows(2)
                .any(|words| words == ["workspace", "trust"])
                || words
                    .windows(3)
                    .any(|words| words == ["agent", "client", "protocol"]);
            assert!(
                !reports_other_stack,
                "CLI-OWN-STACK: {command} must not report on Chat, ACP, or Workspace Trust: {text}"
            );
        }
        _ => {}
    }
}

#[test]
fn stdio_is_the_only_cli_mcp_entry_point() {
    let project = Project::new();
    project.declare(&crate::support::artifact("app", "basis = true"));
    for args in [
        &["mcp-http", "--listen", "127.0.0.1:0"][..],
        &["server", "mcp", "--listen", "127.0.0.1:0"],
        &["mcp", "--transport", "streamable-http"],
        &["mcp", "--http"],
        &["mcp", "--listen", "127.0.0.1:0"],
    ] {
        let output = project.run(args);
        assert!(
            !output.status.success(),
            "MCP-STANDARD: no alternate verification endpoint at {args:?}: {output:?}"
        );
    }
}
