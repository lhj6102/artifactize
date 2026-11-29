//! Compatibility uses committed state, never a previous run of the binary under test.
use crate::{
    agent::register,
    support::{
        Host, Project, WATCHDOG,
        provider::{Provider, message},
    },
};
use serde_json::{Value, json};
use std::fs;

struct RecordedState {
    database: &'static [u8],
    session: &'static str,
    run: &'static str,
    session_id: &'static str,
    declaration: &'static str,
    profiles: Option<&'static str>,
    content: &'static [u8],
}

// Recorded with the public v0.26.0 Linux release (schema 12): a real Agent review,
// a Human sign-off through Review, then 50 additional accepted Runs so the CLI's
// default history limit is observable. Only synthetic fixtures and a loopback model
// were used. The snapshot retains its schema, keys, references and outcomes; only
// machine-local paths and the producer name were replaced for portability/privacy.
const RELEASED: RecordedState = RecordedState {
    database: include_bytes!("fixtures/v0.26.0/state.sqlite"),
    session: include_str!("fixtures/v0.26.0/agent-session.jsonl"),
    run: "run-WZFIN0",
    session_id: "5b8f3729-4460-43f5-adbe-30bd52d2ca42",
    declaration: include_str!("fixtures/v0.26.0/released.artf.fixture"),
    profiles: None,
    content: include_bytes!("fixtures/v0.26.0/content.txt"),
};

// The .artf language change on main before the split deliberately versioned reuse
// keys (v2 -> v3). Use the pre-split #506 schema-13 development build's actual state
// for the additional reuse contrast; v0.26.0 evidence above is for historical reads.
const PRE_SPLIT: RecordedState = RecordedState {
    database: include_bytes!("fixtures/pre-split/state.sqlite"),
    session: include_str!("fixtures/pre-split/agent-session.jsonl"),
    run: "run-jnEijV",
    session_id: "e7bc9ba8-a1f9-4e27-9f31-7cb21f637c9c",
    declaration: include_str!("fixtures/pre-split/released.artf.fixture"),
    profiles: Some(include_str!(
        "fixtures/pre-split/profiles.artfprofiles.fixture"
    )),
    content: include_bytes!("fixtures/pre-split/content.txt"),
};

impl RecordedState {
    fn open(&self) -> Project {
        let project = Project::new();
        fs::write(project.repo.join("content.txt"), self.content).unwrap();
        let declarations = project.repo.join(".artifactize");
        fs::write(declarations.join("released.artf"), self.declaration).unwrap();
        if let Some(profiles) = self.profiles {
            fs::write(declarations.join("profiles.artfprofiles"), profiles).unwrap();
        }
        let sessions = project.state.join("agent-sessions");
        fs::create_dir_all(&sessions).unwrap();
        fs::write(project.state.join("state.sqlite"), self.database).unwrap();
        let repo = artifactize_core::platform::path_text(&project.repo);
        let state = artifactize_core::platform::path_text(&project.state);
        let json_path = |path: &str| {
            let string = serde_json::to_string(path).unwrap();
            string[1..string.len() - 1].to_owned()
        };
        // Relocate the fixture before any product read. Do not insert any rows or
        // write a current-schema serialization: remapping paths must not mask an
        // unreadable release record or a migration that drops data.
        let mut db = rusqlite::Connection::open_with_flags(
            project.state.join("state.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )
        .unwrap();
        db.busy_timeout(WATCHDOG).unwrap();
        let tx = db.transaction().unwrap();
        tx.execute(
            "UPDATE runs SET repo=?1 WHERE repo='@fixture-repo@'",
            [&repo],
        )
        .unwrap();
        for table in ["runs", "run_definitions", "requests", "executions"] {
            tx.execute(&format!("UPDATE {table} SET data=replace(replace(data,'@fixture-repo@',?1),'@fixture-state@',?2)"),
                rusqlite::params![json_path(&repo), json_path(&state)]).unwrap();
        }
        tx.commit().unwrap();
        drop(db);
        fs::write(
            sessions.join(format!("{}.jsonl", self.session_id)),
            self.session
                .replace("@fixture-repo@", &json_path(&repo))
                .replace("@fixture-state@", &json_path(&state)),
        )
        .unwrap();
        project
    }
}

#[tokio::test]
async fn released_history_and_review_sessions_reopen_with_the_released_cli_defaults() {
    let project = RELEASED.open();
    let run = RELEASED.run;
    let agent = format!("{run}-1");
    let human = format!("{run}-2");
    // Opens the existing receipt and its old declaration snapshot before the current
    // binary has ever read, migrated or verified the fixture's authored declarations.
    let audit = project.json("VE-UNCHANGED", &["run", "show", run]);
    assert_eq!(audit["id"], run);
    assert_eq!(
        audit["status"], "YELLOW",
        "VE-UNCHANGED: the historical Run retains its original waiting-signoff outcome"
    );
    assert_eq!(
        audit["definitions"]["artifacts"]["released"]["path"],
        "content.txt"
    );
    let original_agent = &audit["requests"][0];
    let key = original_agent["key"].as_str().unwrap();
    let evidence = project.json("VE-UNCHANGED", &["cache", "show", key, "--json"]);
    assert_eq!(
        evidence["id"], original_agent["executionId"],
        "VE-UNCHANGED: the released cache reference still opens its original evidence"
    );
    assert_eq!(evidence["result"]["verdict"], "GREEN");
    let review = project.json("VE-UNCHANGED", &["request", "show", &human, "--json"]);
    assert_eq!(review["id"], human);
    assert_eq!(
        review["result"],
        json!({"kind":"human","verdict":"GREEN","issues":[]}),
        "VE-UNCHANGED: the released Human sign-off is readable after reopening existing state"
    );
    let transcript = project.json(
        "VE-UNCHANGED / VE-OWN-RECORDS",
        &["session", "show", &agent, "--json"],
    );
    // Released events need not round-trip through the current writer (e.g. findings).
    let recorded: Vec<Value> = RELEASED
        .session
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        transcript["events"],
        json!(recorded),
        "VE-UNCHANGED / VE-OWN-RECORDS: CLI exposes exactly the recorded Verify events"
    );
    assert_eq!(transcript["events"][0]["sessionId"], RELEASED.session_id);
    assert_eq!(transcript["events"][0]["requestId"], agent);
    assert_eq!(
        transcript["events"].as_array().unwrap().last().unwrap()["result"]["verdict"],
        "GREEN"
    );

    let recent = project.json("CLI-RELEASED", &["run", "list", "--json"]);
    assert_eq!(
        recent.as_array().unwrap().len(),
        50,
        "CLI-RELEASED: the default list returns 50 of the 51 released Runs without --limit"
    );
    assert!(
        !recent
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == run)
    );
    let oldest = project.json("CLI-RELEASED", &["run", "list", "--offset", "50", "--json"]);
    assert_eq!(oldest.as_array().unwrap().len(), 1);
    assert_eq!(
        oldest[0]["id"], run,
        "CLI-RELEASED: offset can reopen the old recorded reference"
    );

    project.json("VE-UNCHANGED", &["config", "migrate", "--json"]);
    assert_eq!(
        project.json("VE-UNCHANGED", &["config", "check", "--json"])["evals"],
        2,
        "VE-UNCHANGED: the released project migrates without losing either review"
    );
    let host = Host::start(project.command(), false, None).await;
    assert_eq!(
        host.read(
            "VE-UNCHANGED / LIB-RUN-REFERENCE",
            "run_show",
            json!({"run":run})
        )
        .await,
        audit
    );
    assert_eq!(
        host.read(
            "VE-UNCHANGED / VE-OWN-RECORDS",
            "session_show",
            json!({"reference":agent})
        )
        .await,
        transcript,
        "VE-UNCHANGED / VE-OWN-RECORDS: MCP exposes exactly the recorded Verify events"
    );
    let mcp_recent = host.read("MCP-VERIFY-TOOLS", "run_list", json!({})).await;
    assert_eq!(
        mcp_recent.as_array().unwrap().len(),
        20,
        "MCP-VERIFY-TOOLS: the released MCP default is 20, distinct from the CLI default of 50"
    );
    assert_eq!(
        mcp_recent,
        project.json("CLI-JSON", &["run", "list", "--limit", "20", "--json"]),
        "MCP-VERIFY-TOOLS / CLI-JSON: the same 20-reference inspection returns identical JSON"
    );
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compatible_pre_split_evidence_reuses_without_executing_again() {
    let project = PRE_SPLIT.open();
    let original = project.json("VE-UNCHANGED", &["run", "show", PRE_SPLIT.run]);
    let provider = Provider::start(vec![message(r#"{"issues":[]}"#)]).await;
    register(&project, "release-fixture", &provider);
    let reused = project.json("VE-UNCHANGED", &["verify", "--all", "--wait", "--json"]);
    assert_eq!(reused["status"], "GREEN");
    for (old, new) in original["requests"]
        .as_array()
        .unwrap()
        .iter()
        .zip(reused["requests"].as_array().unwrap())
    {
        assert_eq!(new["evalId"], old["evalId"]);
        assert_eq!(
            new["key"], old["key"],
            "VE-UNCHANGED: the split preserves the existing reuse key"
        );
        assert_eq!(new["source"]["runId"], PRE_SPLIT.run);
        assert_eq!(
            new["source"]["requestId"], old["id"],
            "VE-UNCHANGED: reuse reopens the exact pre-split receipt"
        );
    }
    assert_eq!(reused["requests"].as_array().unwrap().len(), 2);
    assert!(
        provider.requests().is_empty(),
        "VE-UNCHANGED: reading pre-split evidence did not execute the Agent review"
    );
    assert_eq!(
        project.json(
            "VE-UNCHANGED",
            &["verify", "released/agent", "--wait", "--force", "--json"]
        )["status"],
        "GREEN"
    );
    assert_eq!(
        provider.requests().len(),
        1,
        "VE-UNCHANGED: forcing that same eval really calls the offline provider"
    );
}
