//! CLI-JSON: every released leaf has a real JSON case or an explicit non-reporting role.
use crate::support::{
    Host, Project, WATCHDOG, artifact, checked_output, checked_output_with_stdin, json_output,
    provider::{Provider, message},
    runtime, until,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::{Seek, Write},
    process::{Command, Output, Stdio},
};
use tokio::io::{AsyncBufReadExt, BufReader};

struct Reports {
    leaves: BTreeSet<Vec<String>>,
    exercised: BTreeSet<Vec<String>>,
}

impl Reports {
    fn discover(project: &Project) -> Self {
        fn visit(project: &Project, path: &mut Vec<String>, leaves: &mut BTreeSet<Vec<String>>) {
            let mut args: Vec<_> = path.iter().map(String::as_str).collect();
            args.push("--help");
            let output = project.run(&args);
            assert!(
                output.status.success(),
                "CLI-RELEASED: {args:?}: {output:?}"
            );
            let help = std::str::from_utf8(&output.stdout).unwrap();
            let children: Vec<_> = help
                .lines()
                .skip_while(|line| *line != "Commands:")
                .skip(1)
                .take_while(|line| line.starts_with(' '))
                .filter_map(|line| line.strip_prefix("  "))
                .filter(|line| !line.starts_with(' '))
                .map(|line| line.split_whitespace().next().unwrap())
                .collect();
            if children.is_empty() {
                assert!(
                    !path.is_empty(),
                    "CLI-RELEASED: root help lists the commands"
                );
                leaves.insert(path.clone());
            }
            for name in children {
                // Clap's generated help pseudo-command is documentation, not a report.
                if name == "help" && path.as_slice() != ["tools"] {
                    continue;
                }
                path.push(name.to_owned());
                visit(project, path, leaves);
                path.pop();
            }
        }

        let mut leaves = BTreeSet::new();
        visit(project, &mut Vec::new(), &mut leaves);
        Self {
            leaves,
            exercised: BTreeSet::new(),
        }
    }

    fn args<'a>(&mut self, args: &'a [&'a str]) -> impl Iterator<Item = &'a str> {
        let leaf = self
            .leaves
            .iter()
            .find(|leaf| {
                leaf.len() <= args.len() && leaf.iter().zip(args).all(|(part, arg)| part == arg)
            })
            .unwrap_or_else(|| panic!("CLI-RELEASED: {args:?} is missing from runtime help"));
        self.exercised.insert(leaf.clone());
        std::iter::once("--json").chain(args.iter().copied())
    }

    fn output(
        &mut self,
        command: &mut Command,
        args: &[&str],
        input: Option<&str>,
        code: i32,
    ) -> Output {
        command.args(self.args(args));
        let mut stdin = tempfile::tempfile().unwrap();
        if let Some(line) = input {
            writeln!(stdin, "{line}").unwrap();
            stdin.rewind().unwrap();
        }
        let output = checked_output_with_stdin(command, Stdio::from(stdin));
        assert_eq!(
            output.status.code(),
            Some(code),
            "CLI-JSON / CLI-RELEASED: {args:?}: {output:?}"
        );
        output
    }

    fn json(&mut self, project: &Project, args: &[&str]) -> Value {
        json_output(&self.output(&mut project.command(), args, None, 0))
    }

    fn finish(self) {
        // Desktop/transport entry points and raw payload/launch tools do not report state.
        // `monitor` does have a reporting mode and is intentionally not exempted.
        let non_reports: BTreeSet<Vec<String>> = [
            "review",
            "mcp",
            "tools read",
            "tools section",
            "tools help",
            "tools open",
        ]
        .map(|name| name.split_whitespace().map(str::to_owned).collect())
        .into();
        assert_eq!(
            self.leaves
                .difference(&self.exercised)
                .cloned()
                .collect::<BTreeSet<_>>(),
            non_reports,
            "CLI-JSON / CLI-RELEASED: classify and exercise each new advertised command"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_released_state_command_accepts_json_and_preserves_its_report() {
    let project = Project::new();
    let mut reports = Reports::discover(&project);
    let provider = Provider::start(vec![
        message(r#"{"issues":[]}"#),
        message("Saved review follow-up."),
    ])
    .await;
    declare_report_inputs(&project);
    provider_reports(&project, &mut reports, &provider);
    config_and_diagnostic_reports(&project, &mut reports);
    plugin_reports(&project, &mut reports);
    let human_tool = tool_reports(&project, &mut reports);
    let key = run_and_request_reports(&project, &mut reports).await;
    human_review_reports(&project, &mut reports, &human_tool).await;
    agent_session_reports(&project, &mut reports);
    team_store_reports(&project, &mut reports, &key).await;
    reports.finish();
}

fn declare_report_inputs(project: &Project) {
    let human = r#"
        tool contract = { human preview = builtin(op = "read", args = ["@{path self}"]) }
        artf human-check : files & contract = {
          path = "content.txt"
          eval sign : human = { title = "Review the input"
            instruction = "Read the fixture." }
        }
    "#;
    let agent = r#"
        artf agent-check : files = {
          path = "content.txt"
          eval review : reviewer = { title = "Agent review"
            instruction = "Review the input." }
        }
    "#;
    project.declare(&format!(
        "{human}{agent}{}{}",
        artifact("runtime-check", &runtime("check", "pass")),
        artifact("cancel-check", &runtime("check", "gate"))
    ));
    fs::write(
        project.repo.join(".artifactize/profiles.artfprofiles"),
        r#"
        profile reviewer : agent = { backend = "json-fixture"
            model = "contract-model" }
    "#,
    )
    .unwrap();
}

fn provider_reports(project: &Project, reports: &mut Reports, provider: &Provider) {
    assert_eq!(
        json_output(&reports.output(
            &mut project.command(),
            &["login", "openai"],
            Some("sk-test-owned-json-login"),
            0
        )),
        json!({"provider":"openai","saved":true})
    );
    assert_eq!(
        reports.json(project, &["logout", "openai"]),
        json!({"provider":"openai","saved":false})
    );
    assert_eq!(
        reports.json(
            project,
            &[
                "provider",
                "add",
                "json-fixture",
                "--api",
                "openai-responses",
                "--url",
                &provider.url
            ]
        ),
        json!({"provider":"json-fixture","saved":true})
    );
    let providers = reports.json(project, &["provider", "list"]);
    assert_eq!(providers["custom"]["json-fixture"]["kind"], "endpoint");
    let models = reports.json(project, &["models", "json-fixture"]);
    assert_eq!(models["backend"], "json-fixture");
    assert_eq!(models["models"][0]["slug"], "contract-model");
}

fn config_and_diagnostic_reports(project: &Project, reports: &mut Reports) {
    let limits = reports.json(project, &["limits"]);
    assert_eq!(
        limits["signoffIdleGraceSeconds"], 120,
        "CLI-RELEASED: default idle grace"
    );
    assert!(limits["backends"].is_object() && limits["agentSessions"]["enabled"].is_boolean());
    assert_eq!(
        reports.json(project, &["limits", "--signoff-idle-grace", "600"])["signoffIdleGraceSeconds"],
        600
    );
    let doctor = reports.json(project, &["doctor"]);
    assert_eq!(doctor["ok"], true);
    assert!(
        doctor["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|check| check["name"] == "config" && check["status"].is_string())
    );

    let config = reports.json(project, &["config", "check"]);
    assert_eq!(config["ok"], true);
    assert_eq!(config["evals"], 4);
    let graph = reports.json(project, &["config", "graph", "runtime-check"]);
    assert_eq!(graph["evals"][0]["id"], "runtime-check/check");
    assert!(
        graph["artifacts"].is_object()
            && graph["relations"].is_array()
            && graph["components"].is_array()
    );
    let expanded = reports.json(project, &["config", "expand", "runtime-check"]);
    assert_eq!(expanded[0]["artifact"], "runtime-check");
    assert!(expanded[0]["expanded"].is_string());
    let symbols = reports.json(project, &["config", "symbols"]);
    assert!(
        symbols
            .as_array()
            .unwrap()
            .iter()
            .any(|symbol| symbol["name"] == "reviewer")
    );
    let renamed = reports.json(
        project,
        &["config", "rename", "runtime-check", "machine-check"],
    );
    assert_eq!(renamed["old"], "runtime-check");
    assert_eq!(renamed["new"], "machine-check");
    assert!(!renamed["files"].as_array().unwrap().is_empty());
    assert_eq!(
        reports.json(project, &["config", "migrate"]),
        json!({"written":[],"removed":[],"warnings":[]})
    );
    let status = json_output(&reports.output(&mut project.command(), &["status"], None, 1));
    assert_eq!(status["selection"]["kind"], "all");
    assert!(
        status["evals"]
            .as_array()
            .unwrap()
            .iter()
            .any(|eval| eval["id"] == "machine-check/check")
    );
}

fn plugin_reports(project: &Project, reports: &mut Reports) {
    let package = project.sibling("plugin-package");
    fs::write(
        package.join("plugin.toml"),
        "namespace = \"json-example\"\ntitle = \"JSON example\"\n",
    )
    .unwrap();
    fs::write(
        package.join("plugin.artf"),
        r#"tool json-example = { agent inspect = builtin(op = "read", description = "Read evidence") }"#,
    )
    .unwrap();
    let plugin =
        json!({"namespace":"json-example","title":"JSON example","builtin":false,"viewer":false});
    assert_eq!(
        reports.json(project, &["plugin", "add", package.to_str().unwrap()]),
        plugin
    );
    assert!(
        reports
            .json(project, &["plugin", "list"])
            .as_array()
            .unwrap()
            .contains(&plugin)
    );
    assert_eq!(
        reports.json(project, &["plugin", "remove", "json-example"]),
        "json-example"
    );
}

fn tool_reports(project: &Project, reports: &mut Reports) -> String {
    let checked = reports.json(project, &["tools", "check", "human-check/sign"]);
    assert_eq!(checked["ok"], true);
    assert_eq!(checked["scopes"][0]["evalId"], "human-check/sign");
    assert!(checked["checks"].is_array());
    let listed = reports.json(project, &["tools", "list", "."]);
    assert!(
        listed["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["name"] == "content.txt" && entry["kind"] == "file")
    );
    assert_eq!(
        reports.json(project, &["tools", "glob", "*.txt"])["files"],
        json!(["content.txt"])
    );
    let grep = reports.json(
        project,
        &[
            "tools",
            "grep",
            "original fingerprint",
            ".",
            "--glob",
            "*.txt",
        ],
    );
    assert_eq!(
        grep["matches"],
        json!([{"path":"content.txt","line":1,"text":"original fingerprint input"}])
    );
    text(&checked["checks"][0], "tool").to_owned()
}

async fn run_and_request_reports(project: &Project, reports: &mut Reports) -> String {
    let finished = reports.json(project, &["verify", "machine-check", "--wait"]);
    let run = text(&finished, "id");
    let req = text(&finished["requests"][0], "id");
    let key = text(&finished["requests"][0], "key");
    assert_eq!(finished["status"], "GREEN");
    assert_eq!(finished["origin"]["kind"], "cli");
    assert!(finished["validation"].is_object() && finished["usage"].is_object());
    assert_eq!(reports.json(project, &["run", "show", run]), finished);
    let rows = reports.json(project, &["run", "list"]);
    assert_eq!(rows[0]["id"], run);
    assert_eq!(rows[0]["counts"]["GREEN"], 1);
    let events = reports.output(&mut project.command(), &["run", "watch", run], None, 0);
    let events: Vec<Value> = std::str::from_utf8(&events.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.last().unwrap()["kind"], "outcome");
    assert_eq!(events.last().unwrap()["data"]["run"], run);
    assert_eq!(events.last().unwrap()["data"]["verdict"], "GREEN");
    let listed = reports.json(project, &["request", "list", "--run", run]);
    assert_eq!(listed[0]["id"], req);
    assert_eq!(listed[0]["status"], "GREEN");
    assert!(listed[0].get("claim").is_some() && listed[0]["summary"].is_object());
    let request = reports.json(project, &["request", "show", req]);
    assert_eq!(request["id"], req);
    assert_eq!(request["result"]["verdict"], "GREEN");
    assert!(request["execution"].is_object() && request["summary"].is_object());
    let logs = reports.json(project, &["request", "logs", req]);
    assert_eq!(logs["request"], req);
    assert_eq!(logs["streams"][0]["stream"], "stdout");
    assert_eq!(
        logs["streams"][0]["lines"][0]["text"],
        "contract runtime ran"
    );
    let cache = reports.json(project, &["cache", "list"]);
    assert_eq!(cache[0]["key"], key);
    let evidence = reports.json(project, &["cache", "show", key]);
    assert_eq!(evidence["id"], finished["requests"][0]["executionId"]);
    assert_eq!(evidence["result"]["verdict"], "GREEN");
    assert_eq!(
        reports.json(project, &["cache", "rm", key]),
        json!({"removed":true})
    );

    let accepted = reports.json(project, &["verify", "cancel-check"]);
    let held = text(&accepted, "run");
    assert!(accepted["state"].is_string());
    project.ready().await;
    let catalog = json_output(&reports.output(
        &mut project.command_in(&project.repo, None),
        &["monitor", "."],
        None,
        0,
    ));
    assert_eq!(catalog["selected"], catalog["branches"][0]["place"]);
    let active = catalog["branches"][0]["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["id"] == held)
        .expect("CLI-JSON: monitor includes the active Run");
    assert_eq!(active["status"], "RUNNING");
    let pruning = reports.json(project, &["prune", "--dry-run"]);
    let skipped = pruning["skippedRuns"].as_array().unwrap();
    assert!(
        skipped.contains(&json!(held)),
        "CLI-RELEASED: dry run skips open Runs"
    );
    assert!(
        pruning["wouldRemove"]
            .as_array()
            .is_some_and(|paths| paths.iter().all(Value::is_string))
    );
    assert_eq!(pruning["removed"], json!([]));
    assert_eq!(pruning["removedSessions"], json!([]));
    assert!(
        pruning["wouldRemoveSessions"]
            .as_array()
            .is_some_and(|sessions| sessions.iter().all(Value::is_string))
    );
    assert_eq!(
        reports.json(project, &["run", "cancel", held]),
        json!({"run":held,"state":"cancelling","cancellation_requested":true})
    );
    reports.output(
        &mut project.command(),
        &["run", "show", held, "--wait"],
        None,
        2,
    );
    key.to_owned()
}

async fn human_review_reports(project: &Project, reports: &mut Reports, tool_name: &str) {
    let human_run = reports.json(project, &["verify", "human-check"]);
    let human_run = text(&human_run, "run");
    let human_request = until(|| async {
        let view = project.json("LIB-OWNS-FLOWS", &["run", "show", human_run]);
        (view["status"] == "WAITING_HUMAN").then(|| text(&view["requests"][0], "id").to_owned())
    })
    .await;
    let reviewer = "json-reviewer";
    let claim_args = &["request", "claim", &human_request, "--reviewer", reviewer];
    let claim = reports.json(project, claim_args);
    assert_eq!(claim["requestId"], human_request);
    assert_eq!(claim["reviewer"], reviewer);
    assert!(claim["claimedAt"].is_string());
    let unclaimed = reports.json(
        project,
        &["request", "unclaim", &human_request, "--reviewer", reviewer],
    );
    assert_eq!(unclaimed["requestId"], human_request);
    assert_eq!(unclaimed["reviewer"], reviewer);
    reports.json(project, claim_args);
    let tool = reports.json(
        project,
        &[
            "request",
            "tool",
            &human_request,
            tool_name,
            "--reviewer",
            reviewer,
        ],
    );
    assert_eq!(tool["isError"], false);
    assert_eq!(tool["content"][0]["type"], "text");
    assert!(text(&tool["content"][0], "text").contains("original fingerprint input"));
    let submitted = reports.json(
        project,
        &[
            "request",
            "submit",
            &human_request,
            "--verdict",
            "GREEN",
            "--reviewer",
            reviewer,
        ],
    );
    assert_eq!(submitted["id"], human_request);
    assert_eq!(
        submitted["result"],
        json!({"kind":"human","verdict":"GREEN","issues":[]})
    );
}

fn agent_session_reports(project: &Project, reports: &mut Reports) {
    let review = reports.json(project, &["verify", "agent-check", "--wait"]);
    let req = text(&review["requests"][0], "id");
    let session = reports.json(project, &["session", "show", req]);
    assert!(session["file"].is_string());
    assert_eq!(session["events"][0]["requestId"], req);
    let summary = reports.json(project, &["session", "show", req, "--summary"]);
    assert_eq!(summary["requestId"], req);
    assert_eq!(summary["model"], "contract-model");
    assert!(summary["turns"].is_array() && summary["tokens"].is_object());
    let follow_up = reports.json(project, &["session", "send", req, "What did you review?"]);
    assert_eq!(follow_up["requestId"], req);
    assert_eq!(follow_up["answer"], "Saved review follow-up.");
    assert_eq!(follow_up["send"], 1);
    assert_eq!(
        reports.json(project, &["request", "show", req])["result"]["verdict"],
        "GREEN"
    );
    assert_eq!(
        reports.json(project, &["provider", "remove", "json-fixture"]),
        json!({"provider":"json-fixture","saved":false})
    );
}

fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field]
        .as_str()
        .unwrap_or_else(|| panic!("CLI-JSON: expected {field} string in {value}"))
}

async fn team_store_reports(project: &Project, reports: &mut Reports, key: &str) {
    let status = reports.output(&mut project.command(), &["remote", "status"], None, 1);
    assert_eq!(json_output(&status), json!({"configured":false}));
    let service_state = project.state.with_file_name("team-store");
    let service = || project.command_for_state(&project.repo, &service_state);
    let mut server = tokio::process::Command::from(service())
        .args(reports.args(&["server", "run", "--listen", "127.0.0.1:0"]))
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(server.stdout.take().unwrap()).lines();
    let announcement: Value = tokio::time::timeout(WATCHDOG, async {
        let mut text = String::new();
        loop {
            text.push_str(
                &lines
                    .next_line()
                    .await
                    .unwrap()
                    .expect("CLI-JSON: server reports the listening address"),
            );
            text.push('\n');
            match serde_json::from_str(&text) {
                Ok(value) => break value,
                Err(error) if error.is_eof() => continue,
                Err(error) => panic!("CLI-JSON: invalid server address report: {error}: {text}"),
            }
        }
    })
    .await
    .expect("CLI-JSON: server announces readiness");
    let address: std::net::SocketAddr = text(&announcement, "listen").parse().unwrap();
    assert!(address.ip().is_loopback() && address.port() != 0);
    let url = format!("http://{address}/");
    let name = "json-token";
    let issued = json_output(&reports.output(
        &mut service(),
        &[
            "server",
            "token",
            "add",
            name,
            "--scopes",
            "read,publish,human",
        ],
        None,
        0,
    ));
    assert_eq!(issued["name"], name);
    assert_eq!(issued["scopes"], json!(["read", "publish", "human"]));
    let token = text(&issued, "token");
    let entries =
        json_output(&reports.output(&mut service(), &["server", "token", "list"], None, 0));
    assert_eq!(entries[0]["name"], name);
    assert!(
        entries[0]["createdAt"].is_string() && entries[0].get("revokedAt") == Some(&Value::Null)
    );
    assert!(
        !entries.to_string().contains(token),
        "CLI-RELEASED: listings do not print bearer tokens"
    );
    let client = || {
        let mut command = project.command();
        command
            .env_remove("ARTIFACTIZE_REMOTE")
            .env_remove("ARTIFACTIZE_REMOTE_TOKEN")
            .env_remove("ARTIFACTIZE_REMOTE_SHARE");
        command
    };
    let login =
        json_output(&reports.output(&mut client(), &["remote", "login", &url], Some(token), 0));
    assert_eq!(
        login,
        json!({"url":url,"share":"summary","principal":name,"scopes":["read","publish","human"]})
    );
    let remote = json_output(&reports.output(&mut client(), &["remote", "status"], None, 0));
    assert_eq!(remote["configured"], true);
    assert_eq!(remote["principal"], name);
    let pushed =
        json_output(&reports.output(&mut client(), &["remote", "push", "--dry-run"], None, 0));
    assert_eq!(pushed["dryRun"], true);
    assert!(pushed["pushed"].as_u64().is_some_and(|n| n > 0));
    assert_eq!(pushed["existing"], 0);
    assert!(pushed["skipped"].is_u64());
    let removed = json_output(&reports.output(&mut service(), &["server", "rm", key], None, 0));
    assert_eq!(removed, json!({"removed":false}));
    let revoked = json_output(&reports.output(
        &mut service(),
        &["server", "token", "revoke", name],
        None,
        0,
    ));
    assert_eq!(revoked["name"], name);
    assert!(revoked["revokedAt"].is_string());
    assert_eq!(revoked["purgedEntries"], 0);
    assert_eq!(
        json_output(&reports.output(&mut client(), &["remote", "logout"], None, 0)),
        json!({"signedIn":false})
    );
    server.kill().await.unwrap();
}

#[tokio::test]
async fn run_lists_keep_their_distinct_limits_and_repository_default() {
    let project = Project::new();
    project.declare(&artifact("app", "basis = true"));
    let other = project.sibling("other");
    Project::declare_in(&other, &artifact("app", "basis = true"));
    for _ in 0..21 {
        project.json("CLI-RELEASED", &["verify", "--all", "--wait", "--json"]);
    }
    let sibling = checked_output(
        project
            .command_in(&other, Some(&other))
            .args(["verify", "--all", "--wait", "--json"]),
    );
    assert!(
        sibling.status.success(),
        "CLI-RELEASED: sibling Run is recorded: {sibling:?}"
    );
    let sibling = json_output(&sibling);
    let id = text(&sibling, "id");
    let cli_default = project.json("CLI-RELEASED", &["run", "list", "--json"]);
    let cli_default = cli_default.as_array().unwrap();
    assert_eq!(cli_default.len(), 21);
    assert!(
        cli_default.iter().all(|entry| entry["id"] != id),
        "CLI-RELEASED: repository-only is the default"
    );
    assert_eq!(
        project.json("CLI-RELEASED", &["run", "list", "--all", "--json"])[0]["id"],
        id
    );
    let host = Host::start(project.command(), false, None).await;
    let mcp_default = host.read("MCP-VERIFY-TOOLS", "run_list", json!({})).await;
    assert_eq!(
        mcp_default.as_array().unwrap(),
        &cli_default[..20],
        "MCP-VERIFY-TOOLS / CLI-JSON: MCP's default 20 are the same newest reports from this project"
    );
    let older = host
        .read("MCP-VERIFY-TOOLS", "run_list", json!({"offset":20}))
        .await;
    assert_eq!(
        older.as_array().unwrap(),
        &cli_default[20..],
        "MCP-VERIFY-TOOLS: released Run list offset"
    );
    host.close().await;
}
