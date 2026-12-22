//! The example projects run offline from the built binary, as their READMEs describe.
//! Commands run from each example folder with an isolated state home; an Agent eval runs
//! only against a local fake provider.

#[path = "support/run.rs"]
mod owned_run;
use owned_run::RunChild;

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use serde_json::{Value, json};

#[path = "../../artifactize-core/tests/support/mod.rs"]
mod support;
use support::runs::RecordOutput;

fn example(name: &str) -> PathBuf {
    support::os::canonical(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples")
            .join(name),
    )
}

struct Session {
    root: owned_run::Root,
}

impl Session {
    fn new() -> Self {
        Self {
            root: owned_run::Root::from(support::os::tempdir()),
        }
    }

    fn command(&self, repo: &Path, args: &[&str]) -> Command {
        self.root.track(&self.root.path().join("state"), repo);
        let mut command = Command::new(support::os::cli());
        command
            // Runtime evals name `grep` and declared tools name `python3` for PATH to find.
            .env("PATH", support::os::path())
            .current_dir(repo)
            .args(args)
            .env("ARTIFACTIZE_STATE_HOME", self.root.path().join("state"))
            .env("ARTIFACTIZE_REMOTE", "off")
            .env_remove("OPENAI_API_KEY")
            .env_remove("ANTHROPIC_API_KEY");
        command
    }

    fn output(&self, repo: &Path, args: &[&str], code: i32) -> Output {
        expect(
            self.command(repo, args).record_output().unwrap(),
            args,
            code,
        )
    }

    fn json(&self, repo: &Path, args: &[&str], code: i32) -> Value {
        parse(&self.output(repo, args, code))
    }

    /// A private copy for one scenario, retained until the session releases its Runs.
    fn copy(&self, name: &str) -> PathBuf {
        let target = support::os::tempdir_in(self.root.path(), "example-")
            .keep()
            .join(name);
        support::copy_directory(&example(name), &target);
        target
    }
}

fn expect(output: Output, args: &[&str], code: i32) -> Output {
    assert_eq!(
        output.status.code(),
        Some(code),
        "{args:?}\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn parse(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap()
}

/// Every file below `root`, so tests notice anything an example writes into its own folder.
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut pending = vec![root.to_owned()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                found.insert(
                    path.strip_prefix(root).unwrap().to_owned(),
                    fs::read(&path).unwrap(),
                );
            }
        }
    }
    found
}

fn append(path: &Path, text: &str) {
    let actual = support::declaration::source_path(path);
    let mut contents = fs::read_to_string(&actual).unwrap();
    contents.push_str(text);
    fs::write(actual, contents).unwrap();
}

fn requests(run: &Value) -> BTreeMap<String, Value> {
    run["requests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|request| {
            (
                request["evalId"].as_str().unwrap().to_owned(),
                request.clone(),
            )
        })
        .collect()
}

fn statuses(run: &Value) -> BTreeMap<String, String> {
    requests(run)
        .into_iter()
        .map(|(id, request)| (id, request["status"].as_str().unwrap().to_owned()))
        .collect()
}

fn executions(run: &Value) -> BTreeMap<String, Value> {
    requests(run)
        .into_iter()
        .map(|(id, request)| (id, request["executionId"].clone()))
        .collect()
}

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

#[test]
fn every_example_passes_static_queries_and_reports_status() {
    let session = Session::new();
    for (name, artifacts, evals) in [
        ("runtime-relations", 4, 3),
        ("agent-tools", 2, 2),
        ("posts", 4, 3),
    ] {
        let repo = session.copy(name);
        let before = files(&repo);
        assert_eq!(
            session.json(&repo, &["config", "check", "--json"], 0),
            json!({"artifacts": artifacts, "evals": evals, "ok": true}),
            "{name}"
        );
        let graph = session.json(&repo, &["config", "graph", "--json"], 0);
        assert_eq!(graph["evals"].as_array().unwrap().len(), evals, "{name}");
        let status = session.json(&repo, &["status", "--json"], 1);
        assert_eq!(status["satisfied"], false, "{name}");
        session.output(&repo, &["status"], 1);
        assert_eq!(
            files(&repo),
            before,
            "{name} must not write into its folder"
        );
    }

    let graph = session.json(
        &session.copy("runtime-relations"),
        &["config", "graph", "--json"],
        0,
    );
    let mut kinds: Vec<_> = graph["relations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|relation| relation["kind"].as_str().unwrap())
        .collect();
    kinds.sort();
    kinds.dedup();
    assert_eq!(kinds, ["argv", "part"]);
    assert_eq!(graph["artifacts"]["glossary"]["basis"], true);
    assert_eq!(
        graph["artifacts"]["guide"]["nested"],
        json!({"intro": "intro", "usage": "usage"})
    );
}

#[test]
fn runtime_relations_reuses_fingerprints_and_turns_red() {
    let session = Session::new();
    let repo = session.copy("runtime-relations");
    let before = files(&repo);
    let first = session.json(&repo, &["verify", "--wait", "--all", "--json"], 0);
    assert_eq!(first["executionsStarted"], 3);
    let second = session.json(&repo, &["verify", "--wait", "--all", "--json"], 0);
    assert_eq!(second["executionsStarted"], 0);
    assert_eq!(executions(&second), executions(&first));
    let status = session.json(&repo, &["status", "--json"], 0);
    assert_eq!(status["counts"]["reuse"], 3);
    let run = session.json(&repo, &["run", "show", first["id"].as_str().unwrap()], 0);
    assert_eq!(
        statuses(&run),
        map(&[
            ("guide/terms", "GREEN"),
            ("intro/heading", "GREEN"),
            ("usage/heading", "GREEN"),
        ])
    );
    assert_eq!(files(&repo), before);

    // README: an undefined bold term makes guide/terms RED; intro/heading is reused.
    let copy = session.copy("runtime-relations");
    let page = copy.join("guide/usage/page.md");
    append(&page, "Results live in the **cache**.\n");
    let status = session.json(&copy, &["status", "--json"], 1);
    let summaries: BTreeMap<_, _> = status["evals"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|eval| Some((eval["id"].as_str()?, eval["changes"]["summary"].as_str()?)))
        .collect();
    assert_eq!(
        summaries,
        BTreeMap::from([
            ("guide/terms", "dependency usage changed"),
            ("usage/heading", "changed: page.md"),
        ])
    );
    let red = session.json(&copy, &["verify", "--wait", "--all", "--json"], 1);
    assert_eq!(
        statuses(&red),
        map(&[
            ("guide/terms", "RED"),
            ("intro/heading", "GREEN"),
            ("usage/heading", "GREEN"),
        ])
    );
    assert_eq!(red["executionsStarted"], 2);
    let terms = &requests(&red)["guide/terms"];
    assert!(
        terms["result"]["issues"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("cache: NOT DEFINED"),
        "{terms}"
    );

    // README: a page without its heading is RED and blocks the eval that names it.
    let contents = fs::read_to_string(&page).unwrap();
    fs::write(&page, contents.split_once('\n').unwrap().1).unwrap();
    let blocked = session.json(&copy, &["verify", "--wait", "--all", "--json"], 1);
    assert_eq!(
        statuses(&blocked),
        map(&[
            ("guide/terms", "BLOCKED"),
            ("intro/heading", "GREEN"),
            ("usage/heading", "RED"),
        ])
    );
}

#[test]
fn file_posts_reuse_independently_and_track_the_shared_style() {
    let session = Session::new();
    let repo = session.copy("posts");
    let before = files(&repo);
    let green = map(&[
        ("release-notes/style", "GREEN"),
        ("tip/style", "GREEN"),
        ("welcome/style", "GREEN"),
    ]);
    let graph = session.json(&repo, &["config", "graph", "--json"], 0);
    assert_eq!(graph["artifacts"]["house-style"]["basis"], true);
    for name in ["release-notes", "tip", "welcome"] {
        let artifact = &graph["artifacts"][name];
        assert_eq!(artifact["kind"], "file");
        assert_eq!(artifact["path"], format!("{name}.md"));
        assert_eq!(artifact["nested"], json!({}));
    }
    assert!(
        graph["relations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|relation| relation["kind"] != "child")
    );

    let first = session.json(&repo, &["verify", "--wait", "--all", "--json"], 0);
    assert_eq!(statuses(&first), green);
    assert_eq!(first["executionsStarted"], 3);
    let first_requests = requests(&first);
    for (name, limit) in [("tip", "40"), ("welcome", "120"), ("release-notes", "120")] {
        let request = &first_requests[&format!("{name}/style")];
        assert_eq!(Path::new(request["cwd"].as_str().unwrap()), repo);
        assert_eq!(
            request["argv"],
            json!([
                "python3",
                support::os::path_text(&support::os::canonical(&repo.join("house-style/check.py"))),
                support::os::path_text(&support::os::canonical(&repo.join(format!("{name}.md")))),
                support::os::path_text(&support::os::canonical(
                    &repo.join("house-style/banned.txt")
                )),
                limit
            ])
        );
        assert!(
            request["fingerprint"]
                .as_str()
                .unwrap()
                .starts_with("artifactsum:")
        );
    }
    assert_eq!(
        first_requests["tip/style"]["title"],
        "The post fits its word limit and follows the house style"
    );
    let second = session.json(&repo, &["verify", "--wait", "--all", "--json"], 0);
    assert_eq!(second["executionsStarted"], 0);
    assert_eq!(executions(&second), executions(&first));
    let selected = session.json(&repo, &["verify", "--wait", "tip/style", "--json"], 0);
    assert_eq!(statuses(&selected), map(&[("tip/style", "GREEN")]));
    assert_eq!(selected["executionsStarted"], 0);
    let selected = session.json(&repo, &["verify", "--wait", "tip", "--json"], 0);
    assert_eq!(statuses(&selected), map(&[("tip/style", "GREEN")]));
    let selected = session.json(
        &repo,
        &[
            "verify",
            "--wait",
            "--evals",
            "welcome/style,tip/style",
            "--json",
        ],
        0,
    );
    assert_eq!(
        statuses(&selected),
        map(&[("tip/style", "GREEN"), ("welcome/style", "GREEN")])
    );
    assert_eq!(selected["executionsStarted"], 0);
    let status = session.json(&repo, &["status", "--json"], 0);
    assert_eq!(status["counts"]["reuse"], 3);
    assert_eq!(files(&repo), before);

    let copy = session.copy("posts");
    append(&copy.join("README.md"), "Unrelated notes.\n");
    let unrelated = session.json(&copy, &["verify", "--wait", "--all", "--json"], 0);
    assert_eq!(unrelated["executionsStarted"], 0);
    assert_eq!(executions(&unrelated), executions(&first));
    append(
        &copy.join(".artifactize/posts.artf"),
        "\n// Definition-only comment.\n",
    );
    let comment = session.json(&copy, &["verify", "--wait", "--all", "--json"], 0);
    assert_eq!(comment["executionsStarted"], 0);

    // README: a banned word re-runs only the edited post, and restoring it reuses GREEN.
    let tip = copy.join("tip.md");
    let original = fs::read_to_string(&tip).unwrap();
    append(&tip, "It helps you leverage every run.\n");
    let status = session.json(&copy, &["status", "--json"], 1);
    assert_eq!(status["counts"]["execute"], 1);
    assert_eq!(status["counts"]["reuse"], 2);
    let changed = status["evals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|eval| eval["id"] == "tip/style")
        .unwrap();
    assert_eq!(changed["changes"]["summary"], "changed: tip.md");
    let red = session.json(&copy, &["verify", "--wait", "--all", "--json"], 1);
    assert_eq!(
        statuses(&red),
        map(&[
            ("release-notes/style", "GREEN"),
            ("tip/style", "RED"),
            ("welcome/style", "GREEN"),
        ])
    );
    assert_eq!(red["executionsStarted"], 1);
    let red_requests = requests(&red);
    assert!(
        red_requests["tip/style"]["result"]["issues"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("banned word: leverage")
    );
    assert_ne!(
        executions(&red)["tip/style"],
        executions(&first)["tip/style"]
    );
    for id in ["release-notes/style", "welcome/style"] {
        assert_eq!(executions(&red)[id], executions(&first)[id]);
    }
    fs::write(&tip, &original).unwrap();
    let restored = session.json(&copy, &["verify", "--wait", "--all", "--json"], 0);
    assert_eq!(executions(&restored), executions(&first));

    fs::write(&tip, original.split_once('\n').unwrap().1).unwrap();
    let heading = session.json(&copy, &["verify", "--wait", "tip", "--json"], 1);
    assert!(
        requests(&heading)["tip/style"]["result"]["issues"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("the first line is not a '# ' title")
    );
    fs::write(&tip, format!("{original}{}\n", "word ".repeat(41))).unwrap();
    let long = session.json(&copy, &["verify", "--wait", "tip", "--json"], 1);
    assert!(
        requests(&long)["tip/style"]["result"]["issues"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("more than 40")
    );
    fs::write(&tip, &original).unwrap();

    // The referenced basis covers the shared checker and rules, not just each post.
    append(
        &copy.join("house-style/check.py"),
        "\n# Shared checker change.\n",
    );
    let checker = session.json(&copy, &["verify", "--wait", "--all", "--json"], 0);
    assert_eq!(statuses(&checker), green);
    assert_eq!(checker["executionsStarted"], 3);
    for id in green.keys() {
        assert_ne!(executions(&checker)[id], executions(&first)[id]);
    }
    append(&copy.join("house-style/banned.txt"), "tools\n");
    let rules = session.json(&copy, &["verify", "--wait", "--all", "--json"], 1);
    assert_eq!(rules["executionsStarted"], 3);
    assert_eq!(
        statuses(&rules),
        map(&[
            ("release-notes/style", "GREEN"),
            ("tip/style", "GREEN"),
            ("welcome/style", "RED"),
        ])
    );
    assert!(
        requests(&rules)["welcome/style"]["result"]["issues"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("banned word: tools")
    );
}

#[test]
fn agent_tools_checks_declared_tools_and_completes_a_human_signoff() {
    let session = Session::new();
    let repo = session.copy("agent-tools");
    let before = files(&repo);

    // Built-in launch tools are checked without launching an application on the host.
    let report = session.json(&repo, &["tools", "check"], 0);
    assert_eq!(report["ok"], true, "{report}");
    let names: Vec<Vec<&str>> = report["scopes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|scope| {
            scope["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|tool| tool["name"].as_str().unwrap())
                .collect()
        })
        .collect();
    assert_eq!(
        names,
        [
            vec![
                "files_glob_requirements",
                "files_glob_spec",
                "files_grep_requirements",
                "files_grep_spec",
                "files_list_requirements",
                "files_list_spec",
                "files_read_requirements",
                "files_read_spec",
                "review_coverage_spec",
                "review_section_spec",
                "review_view_image_spec"
            ],
            vec!["files_view_spec", "review_notes_spec", "review_open_spec"],
        ]
    );

    // The declared json tool reads requirements, so it runs in spec/review's scope.
    let coverage = session.json(
        &repo,
        &[
            "tools",
            "check",
            "--execute",
            "--eval",
            "spec/review",
            "--tool",
            "review_coverage_spec",
            "--args",
            "{}",
        ],
        0,
    )["result"]["content"][0]
        .clone();
    assert_eq!(coverage["type"], "json");
    assert_eq!(coverage["data"]["uncited"], json!([]));
    assert_eq!(
        coverage["data"]["requirements"].as_array().unwrap().len(),
        4
    );
    // Built-in tools run through an explicit check of their Artifact.
    let execute = |tool: &str, args: &str| {
        let args = [
            "tools",
            "check",
            "--execute",
            "--artifact",
            "spec",
            "--audience",
            "agent",
            "--tool",
            tool,
            "--args",
            args,
        ];
        session.json(&repo, &args, 0)["result"]["content"][0].clone()
    };
    let section = execute("review_section", r#"{"heading":"Dry run"}"#);
    assert!(
        section["text"]
            .as_str()
            .unwrap()
            .starts_with("## Dry run\n")
    );
    let image = execute("review_view_image", r#"{"path":"diagram.png"}"#);
    assert_eq!(image["mimeType"], "image/png");

    // README: no person is asked before spec/review is GREEN.
    let early = session.json(
        &repo,
        &["verify", "--wait", "--eval", "spec/signoff", "--json"],
        4,
    );
    assert_ne!(statuses(&early)["spec/signoff"], "DEFERRED");
    assert!(
        session
            .json(&repo, &["request", "list", "--json"], 0)
            .as_array()
            .unwrap()
            .iter()
            .all(|request| request["status"] != "DEFERRED")
    );
    let provider = support::FakeProvider::start(|request| {
        support::openai::completed(
            request,
            vec![support::openai::message(&json!({"issues":[]}).to_string())],
            support::openai::usage(1, 1),
        )
    });
    let review = ["verify", "--wait", "--eval", "spec/review", "--json"];
    let reviewed = parse(&expect(
        session
            .command(&repo, &review)
            .env("ARTIFACTIZE_OPENAI_BASE_URL", provider.openai_base())
            .env("OPENAI_API_KEY", "fake-openai-key")
            .env("ARTIFACTIZE_REMOTE", "off")
            .record_output()
            .unwrap(),
        &review,
        4,
    ));
    // INCOMPLETE until the sign-off: spec is satisfied only when all its evals are GREEN.
    assert_eq!(statuses(&reviewed), map(&[("spec/review", "GREEN")]));

    // README: the Human sign-off through request claim, tool and submit, while verify waits.
    let signoff = ["verify", "--wait", "--eval", "spec/signoff", "--json"];
    // Give this controlled fixture the maximum grace, so it never has to beat the
    // user's idle default. The saved WAITING_HUMAN receipt, not elapsed time, orders claim.
    session.output(&repo, &["limits", "--signoff-idle-grace", "86400"], 0);
    let verify = support::os::start(&mut session.command(&repo, &signoff));
    let verify = RunChild::new(verify, &session.root.path().join("state"), &repo);
    let waiting = verify.human_waiting();
    let run_id = waiting.run.id.to_string();
    let listed = session.json(&repo, &["request", "list", "--run", &run_id, "--json"], 0);
    assert_eq!(listed.as_array().unwrap().len(), 1);
    let request = listed[0]["id"].as_str().unwrap();
    let reviewer = ["--reviewer", "example"];
    session.output(
        &repo,
        &[&["request", "claim", request][..], &reviewer].concat(),
        0,
    );
    let notes = session.output(
        &repo,
        &[
            &["request", "tool", request, "review_notes_spec"][..],
            &reviewer,
        ]
        .concat(),
        0,
    );
    assert!(String::from_utf8_lossy(&notes.stdout).contains("## Open questions"));
    let submit = [
        &["request", "submit", request, "--verdict", "GREEN"][..],
        &reviewer,
    ]
    .concat();
    session.output(&repo, &submit, 0);
    // The waiting verify records the sign-off; with the reused review, spec is GREEN.
    let run = parse(&expect(verify.wait_with_output().unwrap(), &signoff, 0));
    assert_eq!(run["status"], "GREEN");
    assert_eq!(run, session.json(&repo, &["run", "show", &run_id], 0));
    assert_eq!(statuses(&run), map(&[("spec/signoff", "GREEN")]));
    assert_eq!(
        requests(&run)["spec/signoff"]["result"],
        json!({"verdict":"GREEN","kind":"human","issues":[]})
    );
    assert_eq!(files(&repo), before);
}

/// The project of the translate plugin's README: one call, one document to translate.
#[test]
fn a_shipped_graph_guides_and_checks_what_a_project_makes_with_it() {
    let session = Session::new();
    let repo = support::os::tempdir_in(session.root.path(), "translate-").keep();
    let write = |path: &str, text: &str| {
        let path = repo.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write(
        ".artifactize/profiles.artfprofiles",
        "profile reviewer : agent = { backend = \"openai\", model = \"unused\", max_tool_calls = 5 }\n",
    );
    write(
        ".artifactize/translations.artf",
        r#"artf backup-ko = translate.document!(
  reviewer = reviewer,
  path = "docs/ko/backup/",
  source = "docs/backup.md",
)
"#,
    );
    let plugin = support::os::path_text(&example("plugins/translate"));
    session.json(&repo, &["plugin", "add", &plugin, "--json"], 0);

    // Before anything is written, a check says what the input is for.
    let notes = session.output(&repo, &["config", "check"], 0);
    let notes = String::from_utf8_lossy(&notes.stdout).into_owned();
    assert!(
        notes.contains("It needs: The finished Markdown document to translate"),
        "{notes}"
    );
    let symbols = session.json(&repo, &["config", "symbols", "--json"], 0);
    let graph = symbols
        .as_array()
        .unwrap()
        .iter()
        .find(|symbol| symbol["name"] == "translate.document")
        .unwrap();
    assert_eq!(graph["outputs"], json!(["glossary", "translation"]));
    assert_eq!(graph["inputs"][0]["name"], "source");
    let tips = session.json(
        &repo,
        &["config", "tips", "backup-ko-translation", "--json"],
        0,
    );
    assert!(
        tips[0]["tips"][0]["text"]
            .as_str()
            .unwrap()
            .contains("# Translating a document")
    );
    assert!(tips[0]["names"].as_array().unwrap().contains(&json!({
        "name": "glossary",
        "artifact": "backup-ko-glossary",
        "path": "docs/ko/backup/glossary.txt",
    })));

    write("docs/backup.md", "# Backup\n\nMake a backup with `tar`.\n");
    write("docs/ko/backup/glossary.txt", "backup = 백업\n");
    write(
        "docs/ko/backup/translation.md",
        "# 백업\n\n`tar`로 백업을 만듭니다.\n",
    );
    let checks = [
        "verify",
        "--wait",
        "--json",
        "--evals",
        "backup-ko-glossary/complete,backup-ko-translation/same-structure,backup-ko-translation/uses-glossary",
    ];
    // The Agent and Human evals were not selected, so the Artifacts are not done: exit 4.
    let first = session.json(&repo, &checks, 4);
    assert_eq!(first["executionsStarted"], 3);
    // The whole call is not done while its Agent and Human evals are not.
    let status = session.json(&repo, &["status", "backup-ko", "--json"], 1);
    assert_eq!(status["evals"].as_array().unwrap().len(), 5);

    // A tip reviews nothing again; what the plugin ships for its evals does.
    let installed = repo.join(".artifactize/plugins/translate");
    append(
        &installed.join("tips/translating/SKILL.md"),
        "One more tip.\n",
    );
    assert_eq!(session.json(&repo, &checks, 4)["executionsStarted"], 0);
    append(&installed.join("checks/check.py"), "# Edited.\n");
    assert_eq!(session.json(&repo, &checks, 4)["executionsStarted"], 3);

    // Findings on the pieces of a call name them as the call does.
    write("docs/ko/backup/translation.md", "백업을 만듭니다.\n");
    let red = session.json(&repo, &checks, 1);
    assert_eq!(
        statuses(&red),
        map(&[
            ("backup-ko-glossary/complete", "GREEN"),
            ("backup-ko-translation/same-structure", "RED"),
            ("backup-ko-translation/uses-glossary", "GREEN"),
        ])
    );
}
