//! End-to-end remote reuse through the CLI and the v1 team service protocol.

#[path = "support/run.rs"]
mod owned_run;
use owned_run::RunChild;

#[path = "support/order.rs"]
mod order;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use support::os::{cat_program, true_program};

#[path = "../../artifactize-core/tests/support/mod.rs"]
mod support;
use support::runs::RecordOutput;

#[path = "support/team_store.rs"]
mod team_store;
use team_store::{CI_PUBLISH, CI_READ, OTHER_TEAM, SESSION, Store, TEAM};

/// One machine: its own state directory, user name and remote token.
struct Machine<'a> {
    root: &'a owned_run::Root,
    state: PathBuf,
    user: &'static str,
    url: String,
    ci_token: Option<&'static str>,
}

impl<'a> Machine<'a> {
    fn new(
        root: &'a owned_run::Root,
        user: &'static str,
        url: &str,
        ci_token: Option<&'static str>,
    ) -> Self {
        Self {
            state: root.path().join(format!("state-{user}")),
            root,
            user,
            url: url.into(),
            ci_token,
        }
    }

    fn ci(root: &'a owned_run::Root, user: &'static str, url: &str, token: &'static str) -> Self {
        Self::new(root, user, url, Some(token))
    }

    fn offline(root: &'a owned_run::Root, user: &'static str) -> Self {
        Self::new(root, user, "off", None)
    }

    fn session(root: &'a owned_run::Root, user: &'static str, url: &str) -> Self {
        let machine = Self::new(root, user, url, None);
        team_store::save_session(&machine.state, url);
        machine
    }

    fn command(&self, repo: &Path, args: &[&str]) -> Command {
        // Register before submission. Failed cleanup retains the common root instead
        // of deleting inputs still owned by either machine's detached workers.
        self.root.track(&self.state, repo);
        let mut command = team_store::cli(&self.state);
        command
            .arg("--repo")
            .arg(repo)
            .args(args)
            .env("ARTIFACTIZE_REMOTE", &self.url);
        if let Some(token) = self.ci_token {
            command.env("ARTIFACTIZE_REMOTE_TOKEN", token);
        }
        support::os::sign_in_as(&mut command, self.user);
        command
    }

    /// Text stdout and stderr; neither ever contains the token.
    fn run(&self, repo: &Path, args: &[&str], code: i32) -> (String, String) {
        checked(self.command(repo, args).record_output().unwrap(), code)
    }

    fn json(&self, repo: &Path, args: &[&str], code: i32) -> Value {
        let recorded = self
            .command(repo, &[args, &["--json"]].concat())
            .recorded()
            .unwrap();
        let saved = recorded.saved_json();
        let (stdout, _) = checked(recorded.output, code);
        saved.unwrap_or_else(|| serde_json::from_str(&stdout).unwrap())
    }

    /// Seed ordering only after this Run's actual producer has closed SQLite.
    fn completed_at(&self, repo: &Path, run: &Value, at: &str) {
        order::completed_at(&self.state, repo, run, at);
    }

    /// Claim and submit the Human request that `run` recorded; returns stderr.
    fn sign(&self, repo: &Path, run: &Value) -> String {
        let id = run["requests"][0]["id"].as_str().unwrap();
        self.json(repo, &["request", "claim", id, "--reviewer", "alice"], 0);
        let submit = [
            "request",
            "submit",
            id,
            "--verdict",
            "GREEN",
            "--reviewer",
            "alice",
        ];
        self.run(repo, &[&submit[..], &["--json"]].concat(), 0).1
    }
}

/// Text stdout and stderr, without verify's `Started RUN_ID` announcement.
fn checked(output: Output, code: i32) -> (String, String) {
    let (stdout, stderr) = team_store::output(output, code, &[SESSION, CI_READ, CI_PUBLISH]);
    assert!(stderr.matches("Started run-").count() <= 1, "{stderr}");
    let stderr = stderr
        .lines()
        .filter(|line| !line.starts_with("Started run-"))
        .map(|line| format!("{line}\n"))
        .collect();
    (stdout, stderr)
}

/// Artifacts `app` and `docs`, each with a runtime eval and a script fingerprint from `version`.
fn runtime_repo(root: &Path, name: &str, docs: &str) -> PathBuf {
    let repo = root.join(name);
    write(&(repo), &repo, json!({"name":"root","basis":true}));
    for (artifact, version) in [("app", "v1"), ("docs", docs)] {
        let folder = repo.join(artifact);
        write(
            &(repo),
            &folder,
            json!({
                "name":artifact,
                "fingerprint":{"script":{"command":cat_program(),"args":["version"]}},
                "evals":[
                    {
                        "id":"check",
                        "title":"Check",
                        "profile":{"kind":"runtime","command":true_program(),"args":[]},
                        "payload":{"instruction":"Check."},
                    },
                ],
            }),
        );
        fs::write(
            support::declaration::source_path(folder.join("version")),
            format!("{artifact}-{version}\n"),
        )
        .unwrap();
    }
    repo
}

fn human_repo(root: &Path, name: &str) -> PathBuf {
    let repo = root.join(name);
    write(
        &(repo),
        &repo,
        json!({
            "name":"brand",
            "fingerprint":{"script":{"command":cat_program(),"args":["version"]}},
            "evals":[
                {
                    "id":"signoff",
                    "title":"Sign off",
                    "profile":{"kind":"human"},
                    "payload":{"instruction":"Sign off."},
                },
            ],
        }),
    );
    fs::write(
        support::declaration::source_path(repo.join("version")),
        "brand-v1\n",
    )
    .unwrap();
    repo
}

fn write(root: &Path, folder: &Path, declaration: Value) {
    fs::create_dir_all(folder).unwrap();
    support::declaration::write(root, folder.join("index.artf"), declaration.to_string()).unwrap();
}

fn line<'a>(text: &'a str, prefix: &str) -> &'a str {
    text.lines()
        .find(|line| line.trim_start().starts_with(prefix))
        .unwrap_or_else(|| panic!("no {prefix} line in:\n{text}"))
}

const OFFLINE: &str = "continuing without the remote review store";

#[test]
fn another_machine_reuses_a_published_verdict_and_status_predicts_it() {
    let root = owned_run::Root::from(support::os::tempdir());
    let server = Store::start();
    let alice = Machine::session(&root, "alice", &server.http.url);
    let bob = Machine::ci(&root, "bob", &server.http.url, CI_READ);
    let repo_a = runtime_repo(root.path(), "a", "v1");
    let repo_b = runtime_repo(root.path(), "b", "v1");

    let (text, stderr) = alice.run(&repo_a, &["verify", "--wait", "--all"], 0);
    assert_eq!(
        line(&text, "Summary:"),
        "Summary: executed 2 (runtime 2, agent 0, human 0), reused 0 (runtime 0, agent 0, human 0)"
    );
    assert!(stderr.is_empty(), "{stderr}");
    let entries = server.entries();
    assert_eq!(entries.len(), 2);
    for record in &entries {
        assert_eq!(record["publisher"], "alice");
        assert!(
            record["producer"]["name"]
                .as_str()
                .unwrap()
                .starts_with("alice@")
        );
        // A summary carries no captured output or local paths.
        assert!(record.get("execution").is_none());
        assert!(
            !record
                .to_string()
                .contains(&support::os::path_text(root.path()))
        );
    }

    // Status reads the remote without mirroring it.
    let status = bob.json(&repo_b, &["status"], 0);
    assert_eq!(status["counts"]["reuse"], 2);
    assert!(
        status["evals"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("result in the remote review store, from alice@"),
        "{status}"
    );
    assert!(bob.json(&repo_b, &["cache", "list"], 0) == json!([]));

    let (text, _) = bob.run(&repo_b, &["verify", "--wait", "--all"], 0);
    assert_eq!(
        line(&text, "Summary:"),
        "Summary: executed 0 (runtime 0, agent 0, human 0), reused 2 (runtime 2, agent 0, human 0)"
    );
    let app = entries
        .iter()
        .find(|record| record["evalId"] == "app/check")
        .unwrap();
    let source = app["runId"].as_str().unwrap();
    let marker = line(&text, "app/check");
    assert!(
        marker.contains("]: GREEN (reused from remote: alice@"),
        "{marker}"
    );
    assert!(marker.ends_with(&format!(", {source})")), "{marker}");
    let id = line(&text, "Run:").strip_prefix("Run: ").unwrap();
    let run = bob.json(&repo_b, &["run", "show", id], 0);
    assert_eq!(run["executionsStarted"], 0);
    assert_eq!(run["requests"][0]["origin"]["publisher"], "alice");
    assert_eq!(
        run["requests"][0]["source"],
        json!({
            "runId":source,
            "requestId":app["requestId"],
            "kind":"remote",
        })
    );
    let key = run["requests"][0]["key"].as_str().unwrap();
    let shown = bob.json(&repo_b, &["cache", "show", key], 0);
    assert_eq!(shown["origin"]["store"], format!("{}/", server.http.url));
    assert!(
        shown["producer"]["name"]
            .as_str()
            .unwrap()
            .starts_with("alice@")
    );

    // Bob changes docs: it executes locally, and his read-only token publishes nothing.
    fs::write(
        support::declaration::source_path(repo_b.join("docs/version")),
        "docs-v2\n",
    )
    .unwrap();
    let (text, stderr) = bob.run(&repo_b, &["verify", "--wait", "--all"], 0);
    assert_eq!(
        line(&text, "Summary:"),
        "Summary: executed 1 (runtime 1, agent 0, human 0), reused 1 (runtime 1, agent 0, human 0)"
    );
    assert!(stderr.is_empty(), "{stderr}");
    assert_eq!(
        server
            .http
            .requests()
            .iter()
            .filter(|call| call.method == "PUT")
            .count(),
        2,
        "read-only CI never sends a publication"
    );
    assert_eq!(server.entries().len(), 2);

    // Removing the shared record is an owner operation on the selected team.
    alice.json(&repo_a, &["remote", "rm", key], 0);
    assert!(server.entries().iter().all(|record| record["key"] != key));
}

#[test]
fn team_selection_controls_the_namespace_and_ci_uses_its_own_team() {
    let root = owned_run::Root::from(support::os::tempdir());
    let aurora = team_store::team(TEAM, "Aurora", "owner");
    let borealis = team_store::team(OTHER_TEAM, "Borealis", "member");
    let store = Store::with_routes(vec![aurora, borealis], |_| None);
    let repo = runtime_repo(root.path(), "repo", "v1");
    let alice = Machine::session(&root, "alice", &store.http.url);
    let boris = Machine::session(&root, "boris", &store.http.url);
    let ci = Machine::ci(&root, "ci", &store.http.url, CI_READ);
    let verify = ["verify", "--all", "--wait"];

    // A user in several teams with no selection can still verify locally.
    assert_eq!(alice.json(&repo, &verify, 0)["executionsStarted"], 2);
    assert!(
        store
            .http
            .requests()
            .iter()
            .all(|call| call.path == "/v1/whoami")
    );
    team_store::select_team(&alice.state, TEAM);
    assert_eq!(alice.json(&repo, &["remote", "push"], 0)["pushed"], 2);

    // Same keys in another team's namespace miss and are evaluated again.
    team_store::select_team(&boris.state, OTHER_TEAM);
    assert_eq!(boris.json(&repo, &verify, 0)["executionsStarted"], 2);
    team_store::select_team(&ci.state, OTHER_TEAM);
    let reused = ci.json(&repo, &verify, 0);
    assert_eq!(reused["executionsStarted"], 0);
    assert_eq!(reused["requests"][0]["origin"]["teamId"], TEAM);
    assert!(store.http.requests().iter().any(|call| {
        call.path == format!("/v1/teams/{TEAM}/lookup")
            && call.headers.get("authorization") == Some(&format!("Bearer {CI_READ}"))
    }));
}

#[test]
fn composition_keys_publish_and_reuse_across_machines() {
    let root = owned_run::Root::from(support::os::tempdir());
    let server = Store::start();
    let alice = Machine::ci(&root, "alice", &server.http.url, CI_PUBLISH);
    let bob = Machine::ci(&root, "bob", &server.http.url, CI_READ);
    let repos: Vec<_> = ["a", "b"]
        .map(|name| {
            let repo = runtime_repo(root.path(), name, "v1");
            write(
                &(repo),
                &repo.join("app/part"),
                json!({"name":"part","basis":true}),
            );
            fs::write(
                support::declaration::source_path(repo.join("app/part/input")),
                "part-v1",
            )
            .unwrap();
            repo
        })
        .into_iter()
        .collect();
    let first = alice.json(&repos[0], &["verify", "--all", "--wait"], 0);
    assert_eq!(first["executionsStarted"], 2);
    let shared = server.entries();
    let whole = shared
        .iter()
        .find(|record| record["evalId"] == "app/check")
        .unwrap();
    assert!(whole["fingerprints"].get("part").is_some());
    let second = bob.json(&repos[1], &["verify", "--all", "--wait"], 0);
    assert_eq!(second["executionsStarted"], 0);
    assert!(
        second["requests"]
            .as_array()
            .unwrap()
            .iter()
            .all(|request| request["origin"].is_object())
    );
    fs::write(
        support::declaration::source_path(repos[1].join("app/part/input")),
        "part-v2",
    )
    .unwrap();
    let third = bob.json(&repos[1], &["verify", "--all", "--wait"], 0);
    assert_eq!(third["executionsStarted"], 1);
    let whole = third["requests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|request| request["evalId"] == "app/check")
        .unwrap();
    assert_eq!(whole["provenance"]["runId"], third["id"]);
}

#[test]
fn an_unreachable_store_falls_back_to_the_local_latest_with_one_warning() {
    let root = owned_run::Root::from(support::os::tempdir());
    let store = support::FakeProvider::start(|_| support::Reply::Disconnect);
    let bob = Machine::ci(&root, "bob", &store.url, CI_PUBLISH);
    let repo = runtime_repo(root.path(), "repo", "v1");

    let (text, stderr) = bob.run(&repo, &["verify", "--wait", "--all"], 0);
    assert_eq!(
        line(&text, "Summary:"),
        "Summary: executed 2 (runtime 2, agent 0, human 0), reused 0 (runtime 0, agent 0, human 0)"
    );
    assert_eq!(stderr.matches(OFFLINE).count(), 1, "{stderr}");
    assert!(stderr.contains("unreachable"), "{stderr}");
    // The store is asked again next time; while it is down, the local latest is reused.
    let (text, stderr) = bob.run(&repo, &["verify", "--wait", "--all"], 0);
    assert_eq!(
        line(&text, "Summary:"),
        "Summary: executed 0 (runtime 0, agent 0, human 0), reused 2 (runtime 2, agent 0, human 0)"
    );
    assert_eq!(stderr.matches(OFFLINE).count(), 1, "{stderr}");
    let status = bob.json(&repo, &["status"], 0);
    assert_eq!(status["counts"]["reuse"], 2);
}

#[test]
fn interrupted_lookup_fails_open_but_a_complete_malformed_response_fails_closed() {
    let root = owned_run::Root::from(support::os::tempdir());
    for (case, interrupted) in [("interrupted", true), ("malformed", false)] {
        let store = Store::with_routes(vec![], move |call| {
            (call.path == format!("/v1/teams/{TEAM}/lookup")).then(|| {
                let prefix = r#"{"records": {"#.to_owned();
                if interrupted {
                    support::Reply::Truncated(prefix)
                } else {
                    support::Reply::Raw(200, vec![], prefix)
                }
            })
        });
        let machine = Machine::ci(&root, case, &store.http.url, CI_PUBLISH);
        let repo = runtime_repo(root.path(), case, "v1");
        if interrupted {
            let (stdout, stderr) = machine.run(&repo, &["verify", "--wait", "--all"], 0);
            assert!(line(&stdout, "Summary:").contains("executed 2"));
            assert_eq!(stderr.matches(OFFLINE).count(), 1, "{stderr}");
        } else {
            let failed = machine.json(&repo, &["verify", "--wait", "--all"], 2);
            assert_eq!(failed["status"], "ERROR");
            assert_eq!(failed["executionsStarted"], 0);
            assert!(
                failed
                    .to_string()
                    .contains("Invalid remote lookup response")
            );
        }
    }
}

#[test]
fn a_503_from_lookup_is_an_outage_not_an_authorization_failure() {
    let root = owned_run::Root::from(support::os::tempdir());
    let store = Store::with_routes(vec![], |call| {
        (call.path == format!("/v1/teams/{TEAM}/lookup"))
            .then(|| team_store::error(503, "Service unavailable."))
    });
    let machine = Machine::ci(&root, "ci", &store.http.url, CI_PUBLISH);
    let repo = runtime_repo(root.path(), "repo", "v1");
    let (stdout, stderr) = machine.run(&repo, &["verify", "--wait", "--all"], 0);
    assert!(line(&stdout, "Summary:").contains("executed 2"));
    assert_eq!(stderr.matches(OFFLINE).count(), 1, "{stderr}");
    assert!(
        store
            .http
            .requests()
            .iter()
            .all(|call| call.method != "PUT")
    );
}

#[test]
fn status_force_does_not_contact_the_service() {
    let root = owned_run::Root::from(support::os::tempdir());
    let listener = support::os::tcp::nonblocking_loopback_listener();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let machine = Machine::ci(&root, "bob", &url, CI_PUBLISH);
    let repo = runtime_repo(root.path(), "repo", "v1");

    let (_, stderr) = machine.run(&repo, &["status", "--force"], 1);
    assert!(stderr.is_empty(), "{stderr}");
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn remote_authorization_failure_does_not_run_locally() {
    for status in [401, 403] {
        let root = owned_run::Root::from(support::os::tempdir());
        let server = Store::with_routes(vec![], move |call| {
            (call.path == format!("/v1/teams/{TEAM}/lookup"))
                .then(|| team_store::error(status, "The token was rejected."))
        });
        let machine = Machine::ci(&root, "bob", &server.http.url, CI_PUBLISH);
        let repo = runtime_repo(root.path(), "repo", "v1");
        let (_, stderr) = machine.run(&repo, &["verify", "--wait", "--all"], 2);
        assert!(stderr.contains(&format!("HTTP {status}")), "{stderr}");
        assert!(!stderr.contains(OFFLINE), "{stderr}");
        let runs = machine.json(&repo, &["run", "list"], 0);
        assert_eq!(runs[0]["status"], "ERROR");
        let id = runs[0]["id"].as_str().unwrap();
        let run = machine.json(&repo, &["run", "show", id], 0);
        assert_eq!(run["executionsStarted"], 0);
        assert!(
            server
                .http
                .requests()
                .iter()
                .all(|call| call.method != "PUT")
        );
    }
}

#[test]
fn only_user_sessions_publish_human_signoffs_and_settle_a_waiting_verify() {
    let root = owned_run::Root::from(support::os::tempdir());
    let server = Store::start();
    let ci = Machine::ci(&root, "ci", &server.http.url, CI_PUBLISH);
    let signer = Machine::session(&root, "signer", &server.http.url);
    let bob = Machine::ci(&root, "bob", &server.http.url, CI_READ);
    let repo = human_repo(root.path(), "repo");

    // Keep Bob waiting across the ordered local and remote publication steps.
    owned_run::hold_signoffs(&bob.state);
    let waiting = support::os::start(&mut bob.command(&repo, &["verify", "--wait", "--all"]));
    let waiting = RunChild::new(waiting, &bob.state, &repo);
    let saved = waiting.human_waiting();
    assert_eq!(saved.requests[0].status().as_str(), "DEFERRED");

    // A CI publish token still keeps a Human sign-off local.
    let record = ["verify", "--all"];
    let run = ci.json(&repo, &record, 0);
    ci.sign(&repo, &run);
    assert!(
        ci.json(&repo, &["cache", "list"], 0)
            .as_array()
            .is_some_and(|entries| entries.len() == 1)
    );
    assert!(
        server
            .http
            .requests()
            .iter()
            .all(|call| call.method != "PUT")
    );

    let run = signer.json(&repo, &record, 0);
    assert!(signer.sign(&repo, &run).is_empty());
    let entries = server.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["publisher"], "alice");
    assert_eq!(entries[0]["reviewer"], "alice");

    // Bob's wait poll finds the remote sign-off and settles his waiting request from it.
    let (text, _) = checked(waiting.wait_with_output().unwrap(), 0);
    let marker = line(&text, "brand/signoff");
    assert!(
        marker.contains(
            "]: GREEN (reused from remote: Human sign-off by alice, published by alice, "
        ),
        "{marker}"
    );
    assert_eq!(
        line(&text, "Summary:"),
        "Summary: executed 0 (runtime 0, agent 0, human 0), reused 1 (runtime 0, agent 0, human 1)"
    );

    // A fresh machine, such as CI, reuses the sign-off from the store under --reuse-only.
    let carol = Machine::ci(&root, "carol", &server.http.url, CI_READ);
    let (text, _) = carol.run(
        &repo,
        &["verify", "--wait", "--all", "--reuse-only", "human"],
        0,
    );
    assert!(line(&text, "brand/signoff").contains("Human sign-off by alice"));
}

#[test]
fn remote_push_publishes_results_produced_offline_once() {
    let root = owned_run::Root::from(support::os::tempdir());
    let server = Store::start();
    let offline = Machine::offline(&root, "alice");
    let alice = Machine::ci(&root, "alice", &server.http.url, CI_PUBLISH);
    let runtime = runtime_repo(root.path(), "runtime", "v1");
    let human = human_repo(root.path(), "human");
    offline.run(&runtime, &["verify", "--wait", "--all"], 0);
    let run = offline.json(&human, &["verify", "--all"], 0);
    offline.sign(&human, &run);
    assert!(server.entries().is_empty());

    let push = |machine: &Machine, args: &[&str]| {
        machine.json(&runtime, &[&["remote", "push"][..], args].concat(), 0)
    };
    assert_eq!(
        push(&alice, &["--dry-run"]),
        json!({"dryRun":true,"pushed":2,"existing":0,"skipped":1})
    );
    assert!(server.entries().is_empty());
    let (stdout, stderr) = alice.run(&runtime, &["remote", "push"], 0);
    assert_eq!(stdout, "Pushed 2, already in the store 0, skipped 1.\n");
    assert!(stderr.contains("brand/signoff"), "{stderr}");
    assert_eq!(server.entries().len(), 2);
    assert_eq!(
        push(&alice, &[]),
        json!({"dryRun":false,"pushed":0,"existing":2,"skipped":1})
    );

    // Another machine reuses the pushed results; its mirrors are never pushed again.
    let bob = Machine::ci(&root, "bob", &server.http.url, CI_PUBLISH);
    assert_eq!(
        bob.json(&runtime, &["verify", "--wait", "--all"], 0)["executionsStarted"],
        0
    );
    assert_eq!(
        push(&bob, &[]),
        json!({"dryRun":false,"pushed":0,"existing":0,"skipped":0})
    );

    let ci = Machine::ci(&root, "ci", &server.http.url, CI_READ);
    let (_, stderr) = ci.run(&runtime, &["remote", "push"], 2);
    assert!(stderr.contains("publish scope"), "{stderr}");
}

#[test]
fn forced_verify_publishes_without_looking_up_remote_evidence() {
    let root = owned_run::Root::from(support::os::tempdir());
    let server = Store::start();
    let bob = Machine::ci(&root, "bob", &server.http.url, CI_PUBLISH);
    let repo = runtime_repo(root.path(), "repo", "v1");
    let forced = bob.json(&repo, &["verify", "--wait", "--all", "--force"], 0);
    let request = &forced["requests"][0];
    let publish_path = format!(
        "/v1/teams/{TEAM}/entries/{}",
        request["key"].as_str().unwrap()
    );
    let observed = server.http.requests();
    assert!(observed.iter().any(|call| {
        call.method == "PUT"
            && call.path == publish_path
            && call.body["executionId"] == request["executionId"]
    }));
    assert!(
        !observed
            .iter()
            .any(|call| call.path == format!("/v1/teams/{TEAM}/lookup"))
    );

    // A fresh, ordinary verification of the same key uses the same lookup endpoint.
    let carol = Machine::ci(&root, "carol", &server.http.url, CI_READ);
    carol.json(&repo, &["verify", "--wait", "--all"], 0);
    assert!(server.http.requests()[observed.len()..].iter().any(|call| {
        call.method == "POST"
            && call.path == format!("/v1/teams/{TEAM}/lookup")
            && call.body["keys"]
                .as_array()
                .is_some_and(|keys| keys.contains(&request["key"]))
    }));
}

#[test]
fn publication_time_orders_remote_and_local_reuse_despite_producer_clock_skew() {
    // The server's second publication completes on a slower producer clock than the first.
    const FIRST: &str = "2000-01-01T00:00:01.000000000Z";
    const SECOND: &str = "2000-01-01T00:00:02.000000000Z";
    const THIRD: &str = "2000-01-01T00:00:03.000000000Z";
    const FOURTH: &str = "2000-01-01T00:00:04.000000000Z";
    const FIFTH: &str = "2000-01-01T00:00:05.000000000Z";
    let root = owned_run::Root::from(support::os::tempdir());
    let server = Store::start();
    let alice = Machine::session(&root, "alice", &server.http.url);
    let offline = Machine::offline(&root, "alice");
    let bob = Machine::ci(&root, "bob", &server.http.url, CI_PUBLISH);
    let carol = Machine::ci(&root, "carol", &server.http.url, CI_READ);
    // The eval fails when a `broken` file exists, which the fingerprint does not cover.
    let repo = |name: &str| {
        let repo = root.path().join(name);
        write(
            &(repo),
            &repo,
            json!({
                "name":"app",
                "fingerprint":{"script":{"command":cat_program(),"args":["version"]}},
                "evals":[
                    {
                        "id":"check",
                        "title":"Check",
                        "profile":{
                            "kind":"runtime",
                            "command":support::os::python_program(),
                            "args":support::os::python("import pathlib, sys; sys.exit(int(pathlib.Path('broken').exists()))"),
                        },
                        "payload":{"instruction":"Check."},
                    },
                ],
            }),
        );
        fs::write(
            support::declaration::source_path(repo.join("version")),
            "app-v1\n",
        )
        .unwrap();
        repo
    };
    let (repo_a, repo_b, repo_c) = (repo("a"), repo("b"), repo("c"));
    server.stamp_next(THIRD, SECOND);
    let first = alice.json(&repo_a, &["verify", "--wait", "--all"], 0);
    alice.completed_at(&repo_a, &first, THIRD);
    let key = first["requests"][0]["key"].as_str().unwrap().to_owned();
    assert_eq!(server.entries().len(), 1);

    // Bob reviews again by force. Its RED is published as a newer record without `remote push`.
    fs::write(support::declaration::source_path(repo_b.join("broken")), "").unwrap();
    server.stamp_next(FIRST, FOURTH);
    let forced = bob.json(&repo_b, &["verify", "--wait", "--all", "--force"], 1);
    bob.completed_at(&repo_b, &forced, FIRST);
    assert_eq!(forced["requests"][0]["key"], key.as_str());
    let entries = server.entries();
    assert_eq!(entries.len(), 1, "one record per team and key");
    assert_eq!(entries[0]["publisher"], "publish-ci");
    assert_eq!(entries[0]["verdict"], "RED");
    assert_eq!(entries[0]["completedAt"], FIRST);
    assert_eq!(entries[0]["publishedAt"], FOURTH);
    assert_eq!(
        bob.json(&repo_b, &["remote", "push"], 0),
        json!({"dryRun":false,"pushed":0,"existing":1,"skipped":0})
    );

    // A machine without a local record reuses the store's latest: bob's RED.
    let reused = carol.json(&repo_c, &["verify", "--wait", "--all"], 1);
    assert_eq!(reused["executionsStarted"], 0);
    assert_eq!(reused["requests"][0]["provenance"]["runId"], forced["id"]);

    // A newer store record beats an older local one. status predicts it read-only.
    let status = alice.json(&repo_a, &["status"], 1);
    assert_eq!(status["evals"][0]["action"], "reuse");
    assert_eq!(status["evals"][0]["state"], "RED");
    assert!(
        status["evals"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("result in the remote review store, from bob@"),
        "{status}"
    );
    let history = || alice.json(&repo_a, &["cache", "show", &key, "--history"], 0);
    assert_eq!(history().as_array().unwrap().len(), 1);
    let newer = alice.json(&repo_a, &["verify", "--wait", "--all"], 1);
    assert_eq!(newer["requests"][0]["provenance"]["runId"], forced["id"]);
    assert_eq!(newer["requests"][0]["origin"]["publisher"], "publish-ci");
    assert_eq!(history().as_array().unwrap().len(), 2);

    // The mirror retains publication order when there is no connection to the service.
    let mirrored = offline.json(&repo_a, &["verify", "--wait", "--all"], 1);
    assert_eq!(mirrored["executionsStarted"], 0);
    assert_eq!(mirrored["requests"][0]["provenance"]["runId"], forced["id"]);

    // A newer local record beats an older store one: alice reviews again offline.
    let local = offline.json(&repo_a, &["verify", "--wait", "--all", "--force"], 0);
    offline.completed_at(&repo_a, &local, FIFTH);
    assert_eq!(server.entries().len(), 1);
    let status = alice.json(&repo_a, &["status"], 0);
    assert_eq!(status["evals"][0]["state"], "PASS");
    let again = alice.json(&repo_a, &["verify", "--wait", "--all"], 0);
    assert_eq!(
        again["requests"][0]["executionId"],
        local["requests"][0]["executionId"]
    );
    assert!(again["requests"][0]["origin"].is_null());
    assert_eq!(history().as_array().unwrap().len(), 3);
}

/// A store that accepts the token, then answers a lookup with a record whose only field is the
/// token: decoding it fails, and the failure names the field. Neither verify's output nor its
/// warnings may hold the token or a piece of it.
#[test]
fn an_undecodable_record_naming_the_token_never_gets_it_printed() {
    let root = owned_run::Root::from(support::os::tempdir());
    let token = CI_READ;
    let store = Store::with_routes(vec![], move |request| {
        if request.path != format!("/v1/teams/{TEAM}/lookup") {
            return None;
        }
        let keys = request.body["keys"].as_array().unwrap();
        let records: serde_json::Map<String, Value> = keys
            .iter()
            .enumerate()
            .map(|(index, key)| {
                let field = if index == 0 {
                    token.to_owned()
                } else {
                    format!("{}\n{}", &token[..13], &token[13..])
                };
                (key.as_str().unwrap().to_owned(), json!({field: null}))
            })
            .collect();
        Some(support::Reply::Json(200, json!({"records": records})))
    });
    let bob = Machine::ci(&root, "bob", &store.http.url, token);
    let repo = runtime_repo(root.path(), "repo", "v1");
    let (stdout, stderr) = bob.run(&repo, &["verify", "--wait", "--all", "--json"], 0);
    for piece in [&token[7..19], &token[token.len() - 12..]] {
        assert!(
            !stdout.contains(piece) && !stderr.contains(piece),
            "{stdout}{stderr}"
        );
    }
    assert!(
        stderr.contains("Ignoring an invalid remote review record: [withheld"),
        "{stderr}"
    );
    assert!(
        store
            .http
            .requests()
            .iter()
            .any(|request| request.path == format!("/v1/teams/{TEAM}/lookup"))
    );
}

#[test]
fn tool_session_lifecycle_pins_round_trip_through_the_remote_store() {
    let root = owned_run::Root::from(support::os::tempdir());
    let repo = root.path().join("repo");
    let log = root.path().join("log");
    fs::create_dir(&log).unwrap();
    let mut views = support::tool_sessions::views(&log, "start", "stop", "act");
    for command in ["start", "stop"] {
        views["agent_sessions"]["app"][command]["execution_paths"] = json!(["harness.py"]);
    }
    write(
        &(repo),
        &repo,
        json!({"name":"app", "fingerprint":{}, "views":views,
        "evals":[{"id":"check","title":"Review","profile":{"kind":"agent","backend":"openai","model":"fake-model"},"payload":{"instruction":"Review."}}]}),
    );
    fs::write(
        support::declaration::source_path(repo.join("harness.py")),
        support::tool_sessions::script(),
    )
    .unwrap();
    let server = Store::start();
    let consumer = Machine::ci(&root, "bob", &server.http.url, CI_READ);
    let state = root.path().join("fixture-state");
    let config = artifactize_core::config::read_workspace_config(&repo).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    // A synthetic remote protocol fixture, not a fake-provider verdict: provider
    // test endpoint isolation remains intact, and no Agent is asked to publish it.
    let pins = runtime.block_on(async {
        let fingerprints = artifactize_core::cache::prepare(
            &config,
            [&config.artifacts["app"].name],
            &state,
            &artifactize_core::cache::Parallelism::new(2).unwrap(),
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();
        let keys = artifactize_core::cache::eval_keys(&config, &fingerprints);
        let eval = &config.evals[0];
        let key = &keys[&eval.id];
        let pins = artifactize_core::tools::pins::execution_paths(&config, &eval.id)
            .await
            .unwrap();
        let record = artifactize_core::remote::Record {
            schema: artifactize_core::remote::SCHEMA,
            key: key.value.clone(),
            eval_def_hash: key.eval_def_hash.clone(),
            fingerprints: key.fingerprints.clone(),
            artifact_kinds: key.artifact_kinds.clone(),
            verdict: artifactize_core::types::ExecutionStatus::Green,
            eval_id: eval.id.clone(),
            run_id: "run-lifecycle-fixture".parse().unwrap(),
            request_id: "run-lifecycle-fixture-1".parse().unwrap(),
            execution_id: "execution-run-lifecycle-fixture-1".parse().unwrap(),
            profile: artifactize_core::config::StoredProfile::from(eval.declaration.profile()),
            options: artifactize_core::store::ExecutionOptions::new(eval.declaration.profile()),
            execution_paths: pins.clone(),
            result: json!({"verdict":"GREEN","kind":"agent","issues":[]})
                .try_into()
                .unwrap(),
            usage: None,
            reviewer: None,
            producer: None,
            started_at: "2026-10-04T00:00:00Z".parse().unwrap(),
            completed_at: "2026-10-04T00:00:01Z".parse().unwrap(),
            execution: None,
            publisher: None,
            published_at: None,
        };
        record.validate().unwrap();
        let response = reqwest::Client::new()
            .put(format!(
                "{}/v1/teams/{TEAM}/entries/{}",
                server.http.url, record.key
            ))
            .bearer_auth(CI_PUBLISH)
            .json(&record)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 201);
        serde_json::to_value(pins).unwrap()
    });
    let expected: String =
        Sha256::digest(support::declaration::read_file(repo.join("harness.py")).unwrap())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
    for key in ["app-tools_app_app:start", "app-tools_app_app:stop"] {
        assert_eq!(pins[key]["harness.py"], expected);
    }
    let entries = server.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["executionPaths"], pins);
    let reused = consumer.json(&repo, &["verify", "--wait", "--all"], 0);
    assert_eq!(reused["executionsStarted"], 0);
    assert_eq!(reused["requests"][0]["provenance"]["executionPaths"], pins);
    assert!(support::tool_sessions::directories(&consumer.state).is_empty());
    assert!(support::tool_sessions::records(&log, "start").is_empty());
}
