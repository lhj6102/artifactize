//! Saved lifecycle corruption is isolated at the CLI/storage boundary.

use std::{fs, path::Path, process::Command};

use artifactize_core::{
    project::{VerifyOptions, selection::Selection},
    store::{self, DATABASE, Execution, Request},
};
use rusqlite::Connection;
use serde_json::{Value, json};

#[path = "../../artifactize-core/tests/support/mod.rs"]
mod support;
use support::runs::RecordOutput;

#[path = "support/run.rs"]
mod owned_run;

fn cli(repo: &Path, state: &Path, args: &[&str], json_output: bool) -> String {
    let mut command = Command::new(support::os::cli());
    command
        .env("ARTIFACTIZE_REMOTE", "off")
        .env_remove("ARTIFACTIZE_REMOTE_TOKEN")
        .env_remove("ARTIFACTIZE_REMOTE_SHARE")
        .arg("--repo")
        .arg(repo)
        .arg("--state-dir")
        .arg(state)
        .args(args);
    if json_output {
        command.arg("--json");
    }
    let output = command.record_output().unwrap();
    assert!(
        matches!(output.status.code(), Some(0..=2)),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

async fn verify(repo: &Path, state: &Path) -> store::RunView {
    let context = artifactize_core::runs::Context::new(repo, Some(state), &support::os::cli())
        .unwrap()
        .without_remote();
    let started =
        artifactize_core::runs::start(&context, &Selection::All, &VerifyOptions::default(), None)
            .await
            .unwrap();
    // Own this submission only: other rows are deliberately corrupted fixture inputs.
    // The lease also waits for the worker's final connections before corruption begins.
    let _run = owned_run::RunLease::new(state, repo, started.run.clone());
    owned_run::terminal(state, &started.run).await
}

#[tokio::test]
async fn owned_root_releases_every_repository_before_removal_on_return_and_unwind() {
    for unwind in [false, true] {
        let root = owned_run::Root::from(support::os::tempdir());
        let directory = root.path().to_owned();
        let state = root.path().join("state");
        let mut owners = Vec::new();
        for name in ["first", "second"] {
            let repo = root.path().join(name);
            fs::create_dir(&repo).unwrap();
            support::declaration::write(&repo, repo.join("index.artf"), "name = 'app'\nfingerprint = {}\n[evals.review]\ntitle = 'Review'\nprofile = { kind = 'human' }\n[evals.review.payload]\ninstruction = 'Review.'\n").unwrap();
            root.track(&state, &repo);
            let saved = support::runs::record(
                &repo,
                Some(&state),
                &Selection::All,
                &VerifyOptions::default(),
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .unwrap();
            let control = saved.run.control.unwrap();
            let artifactize_core::runs::Worker::Admitted { owner } = control.worker else {
                panic!("fixture worker was admitted");
            };
            owners.push(owner);
            owners.extend(control.supervisor);
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let root = root;
            assert!(!unwind, "fixture assertion failure");
            drop(root);
        }));
        if unwind {
            assert_eq!(
                result.unwrap_err().downcast_ref::<&str>(),
                Some(&"fixture assertion failure")
            );
        } else {
            result.unwrap();
        }
        assert!(
            owners
                .into_iter()
                .all(|owner| !support::os::same_process_running(owner.pid.get(), owner.start_time))
        );
        assert!(
            !directory.exists(),
            "only released fixture inputs are removed"
        );
    }
}

/// Reclaim the deliberately retained inputs, even when the test assertion unwinds.
struct RetainedRoot {
    directory: std::path::PathBuf,
    state: std::path::PathBuf,
    repo: std::path::PathBuf,
}

impl Drop for RetainedRoot {
    fn drop(&mut self) {
        let cleanup = owned_run::release_repo_result(&self.state, &self.repo).and_then(|()| {
            match fs::remove_dir_all(&self.directory) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error.to_string()),
            }
        });
        if let Err(error) = cleanup {
            let path = support::os::path_text(&self.directory);
            if std::thread::panicking() {
                eprintln!("Could not reclaim fixture inputs at {path}: {error}");
            } else {
                panic!("Could not reclaim fixture inputs at {path}: {error}");
            }
        }
    }
}

#[tokio::test]
async fn failed_root_cleanup_retains_inputs_preserves_panics_and_releases_other_scopes() {
    for unwind in [false, true] {
        // No auto-deleting ancestor may remove inputs retained by failed Run cleanup.
        let temp = support::os::tempdir();
        let directory = temp.path().to_owned();
        let broken = directory.join("a-broken-state");
        let state = directory.join("z-active-state");
        let repo = directory.join("repo");
        let _retained = RetainedRoot {
            directory: directory.clone(),
            state: state.clone(),
            repo: repo.clone(),
        };
        let root = owned_run::Root::from(temp);
        fs::create_dir(&broken).unwrap();
        fs::create_dir(&repo).unwrap();
        fs::write(
            support::declaration::source_path(broken.join(DATABASE)),
            "not SQLite",
        )
        .unwrap();
        fs::write(
            support::declaration::source_path(repo.join("input")),
            "owned input",
        )
        .unwrap();
        support::declaration::write(&repo, repo.join("index.artf"), "name = 'app'\nfingerprint = {}\n[evals.review]\ntitle = 'Review'\nprofile = { kind = 'human' }\n[evals.review.payload]\ninstruction = 'Review.'\n").unwrap();
        root.track(&broken, &repo);
        root.track(&state, &repo);
        let saved = support::runs::record(
            &repo,
            Some(&state),
            &Selection::All,
            &VerifyOptions::default(),
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();
        let control = saved.run.control.unwrap();
        let artifactize_core::runs::Worker::Admitted { owner } = control.worker else {
            panic!("fixture worker was admitted");
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let root = root;
            assert!(!unwind, "original fixture panic");
            drop(root);
        }));
        let panic = result.unwrap_err();
        if unwind {
            assert_eq!(
                panic.downcast_ref::<&str>(),
                Some(&"original fixture panic")
            );
        } else {
            assert!(
                panic
                    .downcast_ref::<String>()
                    .unwrap()
                    .starts_with("Fixture Run cleanup failed; inputs retained at ")
            );
        }
        for owner in std::iter::once(owner).chain(control.supervisor) {
            assert!(!support::os::same_process_running(
                owner.pid.get(),
                owner.start_time
            ));
        }
        assert_eq!(
            support::declaration::read_file(repo.join("input")).unwrap(),
            b"owned input"
        );
        assert!(directory.exists(), "failed cleanup retains inputs");
    }
}

#[tokio::test]
async fn contradictory_rows_are_unreadable_without_aborting_queries_or_verify() {
    let root = support::os::tempdir();
    let repo = root.path().join("repo");
    let state = root.path().join("state");
    fs::create_dir(&repo).unwrap();
    support::declaration::write(&(repo), repo.join("index.artf"), json!({
        "name":"app",
        "evals":[
            {"id":"bad","title":"Bad","payload":{"instruction":"Check."},"profile":{"kind":"runtime","command":support::os::echo_program(),"args":["bad"]}},
            {"id":"healthy","title":"Healthy","payload":{"instruction":"Check."},"profile":{"kind":"runtime","command":support::os::echo_program(),"args":["healthy"]}}
        ]
    }).to_string()).unwrap();
    let first = verify(&repo, &state).await;
    assert_eq!(first.requests.len(), 2);
    let request = first
        .requests
        .iter()
        .find(|row| row.eval_id.as_str() == "app/bad")
        .unwrap();
    let healthy = first
        .requests
        .iter()
        .find(|row| row.eval_id.as_str() == "app/healthy")
        .unwrap();
    let execution = request.execution_id.as_ref().unwrap();
    let db = Connection::open(state.join(DATABASE)).unwrap();
    db.execute(
        "UPDATE requests SET data=json_set(data,'$.error','corrupted request') WHERE id=?",
        [&request.id],
    )
    .unwrap();
    // Contradictory ERROR execution still indexed as the formerly reusable GREEN row.
    db.execute("UPDATE executions SET status='ERROR',data=json_set(data,'$.status','ERROR','$.error','corrupted execution','$.errorCode','RUNTIME_ERROR') WHERE id=?", [execution]).unwrap();
    // Keep the independent cache index GREEN to prove reuse parses the JSON, not only SQL.
    db.execute(
        "UPDATE executions SET status='GREEN' WHERE id=?",
        [execution],
    )
    .unwrap();
    // The listing reads columns alone, so it lists the Run without auditing its records;
    // `run show` and `status` report them.
    let listed: Value = serde_json::from_str(&cli(&repo, &state, &["run", "list"], true)).unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert!(listed[0].get("unreadable").is_none(), "{listed}");
    assert_eq!(listed[0]["counts"], json!({"GREEN": 2}));
    let shown: Value = serde_json::from_str(&cli(
        &repo,
        &state,
        &["run", "show", first.run.id.as_str()],
        true,
    ))
    .unwrap();
    assert_eq!(shown["requests"].as_array().unwrap().len(), 1);
    assert_eq!(shown["requests"][0]["evalId"], "app/healthy");
    assert_eq!(shown["unreadable"].as_array().unwrap().len(), 2);
    let text = shown["unreadable"].to_string();
    for id in [request.id.as_str(), execution.as_str()] {
        assert!(text.contains(id), "{text}");
    }
    assert!(text.contains("matching result"), "{text}");
    assert!(text.contains("cannot carry a verdict result"), "{text}");
    let requests = store::read_requests(&state, Some(&first.run.id))
        .await
        .unwrap();
    let [listed] = requests.as_slice() else {
        panic!("one surviving request expected: {requests:?}");
    };
    assert_eq!(listed.request.id, healthy.id);
    let (snapshot, views) = store::read_run_requests(&state, &first.run.id)
        .await
        .unwrap();
    assert_eq!(snapshot.run.id, first.run.id);
    assert_eq!(
        snapshot.run.status(),
        artifactize_core::types::RunStatus::Green
    );
    let [row] = snapshot.requests.as_slice() else {
        panic!("one surviving request expected: {:?}", snapshot.requests);
    };
    assert_eq!(row.id, healthy.id);
    let [view] = views.as_slice() else {
        panic!("one surviving request view expected: {views:?}");
    };
    assert_eq!(view.request.id, healthy.id);
    assert_eq!(snapshot.unreadable.len(), 2);
    for (kind, id) in [
        ("request", request.id.as_str()),
        ("execution", execution.as_str()),
    ] {
        assert!(
            snapshot
                .unreadable
                .iter()
                .any(|row| row.kind == kind && row.id == id),
            "{snapshot:?}"
        );
    }
    let observed_at = time::OffsetDateTime::now_utc();
    let monitor = artifactize_core::monitor::progress(&snapshot, &views, observed_at);
    for id in [request.id.as_str(), execution.as_str()] {
        assert!(
            monitor
                .errors
                .iter()
                .any(|(bad_id, reason)| bad_id == id && reason.contains("Unreadable"))
        );
    }
    let detail = artifactize_core::monitor::detail(
        &snapshot,
        &views,
        &artifactize_core::monitor::Target::Run,
        observed_at,
    );
    assert!(detail.field("Errors").unwrap().contains(execution.as_str()));
    let status: Value = serde_json::from_str(&cli(&repo, &state, &["status"], true)).unwrap();
    assert_eq!(status["unreadable"].as_array().unwrap().len(), 2);
    let status_text = cli(&repo, &state, &["status"], false);
    for id in [request.id.as_str(), execution.as_str()] {
        assert!(status_text.contains(id), "{status_text}");
    }
    let second = verify(&repo, &state).await;
    assert_eq!(second.run.status().as_str(), "GREEN");
    assert_ne!(second.requests[0].execution_id.as_ref(), Some(execution));
    assert_eq!(second.requests[1].execution_id, healthy.execution_id);
    assert_eq!(
        store::read_run(&state, &first.run.id)
            .await
            .unwrap()
            .unreadable
            .len(),
        2
    );
}

#[tokio::test]
async fn status_reports_only_latest_attempts_in_its_required_scope() {
    let root = owned_run::Root::from(support::os::tempdir());
    let repo = root.path().join("repo");
    let state = root.path().join("state");
    fs::create_dir(&repo).unwrap();
    for (name, target) in [("app", "app"), ("docs", "docs")] {
        fs::create_dir_all(repo.join(target)).unwrap();
        support::declaration::write(&repo, repo.join(format!("{name}.artf")), json!({
            "name":name, "path":target,
            "evals":[{"id":"check","title":"Check","payload":{"instruction":"Check."},
                "profile":{"kind":"runtime","command":support::os::echo_program(),"args":["ok"]}}]
        }).to_string()).unwrap();
    }
    let old = verify(&repo, &state).await;
    let latest = verify(&repo, &state).await;
    let check = |name: &str| -> Value {
        serde_json::from_str(&cli(&repo, &state, &["status", name], true)).unwrap()
    };
    let latest_docs = latest
        .requests
        .iter()
        .find(|request| request.eval_id.as_str() == "docs/check")
        .unwrap();
    let old_app = old
        .requests
        .iter()
        .find(|request| request.eval_id.as_str() == "app/check")
        .unwrap();
    {
        let db = Connection::open(state.join(DATABASE)).unwrap();
        // Create the same saved history without the new attempt index to exercise upgrade.
        support::schema::fourteen(&db);
        db.execute_batch(
            "DROP TRIGGER request_attempt_insert;
            DROP TRIGGER request_attempt_delete;
            DROP INDEX deferred_request_execution;
            DROP INDEX eval_history;
            DROP TABLE request_attempts;
            PRAGMA user_version=13;",
        )
        .unwrap();
        for request in [latest_docs, old_app] {
            db.execute(
                "UPDATE requests SET data='not json' WHERE id=?",
                [&request.id],
            )
            .unwrap();
        }
    }
    let status = check("app");
    assert_eq!(status["evals"][0]["last"]["runId"], latest.run.id.as_str());
    assert!(status.get("unreadable").is_none(), "{status}");
    let status = check("docs");
    assert_eq!(status["unreadable"].as_array().unwrap().len(), 1);
    assert_eq!(status["unreadable"][0]["id"], latest_docs.id.as_str());
    let historical: Value = serde_json::from_str(&cli(
        &repo,
        &state,
        &["run", "show", old.run.id.as_str()],
        true,
    ))
    .unwrap();
    assert_eq!(historical["unreadable"][0]["id"], old_app.id.as_str());
}

#[test]
fn valid_lifecycle_json_is_byte_identical_and_legacy_completion_rules_survive() {
    // Independent schema-5 records: ordering, nulls and omissions are part of the old wire format.
    const REQUEST: &str = r#"{"id":"legacy-request","runId":"legacy-run","evalId":"app/check","target":"app","title":"Check","profile":{"kind":"human"},"requestedProfile":{"kind":"human"},"evalDefHash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","options":{},"executionId":"legacy-execution","provenance":null,"usage":null,"payload":{"instruction":"Review."},"references":{},"deps":[],"force":false,"fingerprint":null,"key":null,"status":"GREEN","createdAt":"2026-01-01T00:00:00.000000000Z","startedAt":null,"completedAt":"2026-01-01T00:00:01.000000000Z","cwd":"repo","runDir":null,"argv":null,"child":null,"result":{"issues":[],"kind":"human","verdict":"GREEN"},"error":null,"errorCode":null,"blockedReason":null}"#;
    const EXECUTION: &str = r#"{"id":"legacy-execution","key":null,"fingerprint":null,"evalDefHash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","ownerPid":1,"ownerStartTime":1,"status":"GREEN","result":{"issues":[],"kind":"human","verdict":"GREEN"},"error":null,"errorCode":null,"profile":{"kind":"human"},"options":{},"usage":null,"provenance":{"repoPath":"repo","runId":"legacy-run","requestId":"legacy-request","evalId":"app/check","evalDefHash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","completedAt":"2026-01-01T00:00:01.000000000Z"},"startedAt":"2026-01-01T00:00:00.000000000Z","completedAt":"2026-01-01T00:00:01.000000000Z"}"#;
    let request: Request = serde_json::from_str(REQUEST).unwrap();
    let execution: Execution = serde_json::from_str(EXECUTION).unwrap();
    assert_eq!(serde_json::to_string(&request).unwrap(), REQUEST);
    assert_eq!(serde_json::to_string(&execution).unwrap(), EXECUTION);
    // A result saved before results were tagged still reads, as its kind's result.
    let legacy = REQUEST.replace(
        r#""result":{"issues":[],"kind":"human","verdict":"GREEN"}"#,
        r#""result":{"verdict":"GREEN"}"#,
    );
    assert_eq!(
        serde_json::to_string(&serde_json::from_str::<Request>(&legacy).unwrap()).unwrap(),
        REQUEST
    );
    let base: Value = serde_json::from_str(REQUEST).unwrap();
    let execution_base: Value = serde_json::from_str(EXECUTION).unwrap();
    for status in [
        "QUEUED",
        "BLOCKED",
        "BUDGET_EXHAUSTED",
        "STALE",
        "UNREVIEWED",
        "WAIT_DEPENDENCY",
        "RUNNING",
        "WAITING_HUMAN",
        "GREEN",
        "RED",
        "ERROR",
    ] {
        for completed in [Value::Null, json!("2026-01-01T00:00:00Z")] {
            let mut wire = base.clone();
            wire["status"] = json!(status);
            wire["completedAt"] = completed.clone();
            wire["result"] = if matches!(status, "GREEN" | "RED") {
                json!({"verdict":status})
            } else {
                Value::Null
            };
            wire["error"] = if status == "ERROR" {
                json!("failure")
            } else {
                Value::Null
            };
            wire["errorCode"] = Value::Null;
            let expected = match status {
                "GREEN" | "RED" | "ERROR" => !completed.is_null(),
                "RUNNING" | "WAITING_HUMAN" => completed.is_null(),
                _ => true,
            };
            assert_eq!(
                serde_json::from_value::<Request>(wire.clone()).is_ok(),
                expected,
                "{status}, {completed}"
            );
            if matches!(
                status,
                "RUNNING" | "WAITING_HUMAN" | "GREEN" | "RED" | "ERROR"
            ) {
                let mut execution_wire = execution_base.clone();
                for key in ["status", "result", "error", "errorCode", "completedAt"] {
                    execution_wire[key] = wire[key].clone();
                }
                assert_eq!(
                    serde_json::from_value::<Execution>(execution_wire).is_ok(),
                    expected,
                    "execution {status}, {completed}"
                );
            }
        }
    }
}

#[test]
fn run_lifecycle_keeps_legacy_bytes_and_rejects_every_illegal_combination() {
    // Independent schema-5 fixture: field order, nulls and omission rules are historical.
    let wire = r#"{"id":"legacy-run","repoPath":"repo","stateDir":"state","status":"RUNNING","createdAt":"2026-01-01T00:00:00.000000000Z","completedAt":null,"selection":{"kind":"all"},"profile":null,"definitions":null,"recursive":false,"force":false,"ignoreGates":false,"jobs":2,"maxExecutions":null,"executionsStarted":0,"waitTimeoutMs":null,"waitTimedOut":false,"validation":null,"error":null}"#;
    // Removed saved keys (`ignoreGates`, the profile `verify --profile` chose) are ignored on
    // read, without a schema migration.
    let historical = wire
        .replace("\"ignoreGates\":false", "\"ignoreGates\":true")
        .replace("\"profile\":null", "\"profile\":\"careful\"");
    let decoded = serde_json::from_str::<store::Run>(&historical).unwrap();
    assert_eq!(decoded.jobs, Some(2), "legacy numeric caps remain explicit");
    assert_eq!(serde_json::to_value(&decoded).unwrap()["jobs"], 2);
    let unlimited: store::Run = serde_json::from_str(&wire.replace("\"jobs\":2,", "")).unwrap();
    assert_eq!(unlimited.jobs, None);
    assert!(
        serde_json::to_value(unlimited)
            .unwrap()
            .get("jobs")
            .is_none()
    );
    assert!(
        serde_json::to_value(&decoded)
            .unwrap()
            .get("ignoreGates")
            .is_none()
    );
    for status in ["RUNNING", "GREEN", "RED", "ERROR", "INCOMPLETE"] {
        for at in ["null", "\"2026-01-01T00:00:01.000000000Z\""] {
            for error in ["null", "\"failure\""] {
                let text = wire
                    .replace(
                        "\"status\":\"RUNNING\"",
                        &format!("\"status\":\"{status}\""),
                    )
                    .replace("\"completedAt\":null", &format!("\"completedAt\":{at}"))
                    .replace("\"error\":null", &format!("\"error\":{error}"));
                let expected = match status {
                    "RUNNING" => at == "null" && error == "null",
                    "GREEN" | "RED" => at != "null" && error == "null",
                    _ => at != "null",
                };
                let run = serde_json::from_str::<store::Run>(&text);
                assert_eq!(run.is_ok(), expected, "{status}, {at}, {error}");
                if let Ok(run) = run {
                    assert_eq!(
                        serde_json::to_string(&run).unwrap(),
                        text.replace("\"ignoreGates\":false,", "")
                            .replace("\"profile\":null,", "")
                    );
                }
            }
        }
    }
}

#[tokio::test]
async fn run_list_reads_no_records_so_damaged_definitions_and_requests_still_list() {
    let root = support::os::tempdir();
    let repo = root.path().join("repo");
    let state = root.path().join("state");
    fs::create_dir(&repo).unwrap();
    support::declaration::write(&(repo), repo.join("index.artf"), json!({
        "name":"app", "evals":[
            {"id":"one","title":"One","payload":{"instruction":"Check."},"profile":{"kind":"runtime","command":support::os::echo_program(),"args":["one"]}},
            {"id":"two","title":"Two","payload":{"instruction":"Check."},"profile":{"kind":"runtime","command":support::os::echo_program(),"args":["two"]}}
        ]
    }).to_string()).unwrap();
    let run = verify(&repo, &state).await;
    let db = Connection::open(state.join(DATABASE)).unwrap();
    // Neither record is JSON any more: a listing that decoded them could not count them.
    db.execute(
        "UPDATE run_definitions SET data='not json' WHERE run_id=?",
        [&run.run.id],
    )
    .unwrap();
    db.execute(
        "UPDATE requests SET data='not json' WHERE id=?",
        [&run.requests[0].id],
    )
    .unwrap();
    let listed: Value =
        serde_json::from_str(&cli(&repo, &state, &["run", "list", "--limit", "1"], true)).unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["id"], run.run.id.as_str());
    assert_eq!(listed[0]["status"], "GREEN");
    assert_eq!(listed[0]["counts"], json!({"GREEN": 2}));
    assert!(listed[0].get("unreadable").is_none(), "{listed}");
    // Showing the Run reads it whole and refuses definitions that do not read.
    let shown = Command::new(support::os::cli())
        .arg("--repo")
        .arg(&repo)
        .arg("--state-dir")
        .arg(&state)
        .args(["run", "show", run.run.id.as_str(), "--json"])
        .record_output()
        .unwrap();
    assert!(!shown.status.success());
    let error = format!(
        "{}{}",
        String::from_utf8_lossy(&shown.stdout),
        String::from_utf8_lossy(&shown.stderr)
    );
    assert!(
        error.contains(&format!("Unreadable run {}", run.run.id)),
        "{error}"
    );
}

#[tokio::test]
async fn contradictory_runs_are_reported_without_aborting_list_status_or_prune() {
    let root = support::os::tempdir();
    let repo = root.path().join("repo");
    let state = root.path().join("state");
    fs::create_dir(&repo).unwrap();
    support::declaration::write(&(repo), repo.join("index.artf"), json!({
        "name":"app", "evals":[{"id":"check","title":"Check","payload":{"instruction":"Check."},"profile":{"kind":"runtime","command":support::os::echo_program(),"args":["ok"]}}]
    }).to_string()).unwrap();
    let healthy = verify(&repo, &state).await;
    // Corrupt the newest Run: the listings must still work.
    let bad = verify(&repo, &state).await;
    let db = Connection::open(state.join(DATABASE)).unwrap();
    db.execute(
        "UPDATE runs SET status='RUNNING',data=json_set(data,'$.status','RUNNING') WHERE id=?",
        [&bad.run.id],
    )
    .unwrap();
    // The listing reads columns alone: it still lists both Runs, and `status` reports the
    // one whose record does not read.
    let listed: Value = serde_json::from_str(&cli(&repo, &state, &["run", "list"], true)).unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 2);
    let corrupted = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["id"] == bad.run.id.as_str())
        .unwrap();
    assert_eq!(corrupted["status"], "RUNNING");
    let text = cli(&repo, &state, &["status"], false);
    assert!(text.contains(bad.run.id.as_str()), "{text}");
    assert!(text.contains("An open Run cannot be completed"), "{text}");
    let status: Value = serde_json::from_str(&cli(&repo, &state, &["status"], true)).unwrap();
    assert_eq!(status["unreadable"][0]["id"], bad.run.id.as_str());
    assert_eq!(
        store::read_run(&state, &healthy.run.id)
            .await
            .unwrap()
            .run
            .status()
            .as_str(),
        "GREEN"
    );
    let shown = Command::new(support::os::cli())
        .arg("--repo")
        .arg(&repo)
        .arg("--state-dir")
        .arg(&state)
        .args(["run", "show", bad.run.id.as_str(), "--json"])
        .record_output()
        .unwrap();
    assert!(!shown.status.success());
    let error = format!(
        "{}{}",
        String::from_utf8_lossy(&shown.stdout),
        String::from_utf8_lossy(&shown.stderr)
    );
    assert!(error.contains(bad.run.id.as_str()), "{error}");
    assert!(error.contains("An open Run cannot be completed"), "{error}");
    let pruned = Command::new(support::os::cli())
        .arg("--repo")
        .arg(&repo)
        .arg("--state-dir")
        .arg(&state)
        .args(["prune", "--dry-run", "--json"])
        .record_output()
        .unwrap();
    assert!(
        pruned.status.success(),
        "{}",
        String::from_utf8_lossy(&pruned.stderr)
    );
    assert!(String::from_utf8_lossy(&pruned.stderr).contains(bad.run.id.as_str()));
    let report: Value = serde_json::from_slice(&pruned.stdout).unwrap();
    assert!(
        report["skippedRuns"]
            .as_array()
            .unwrap()
            .contains(&json!(bad.run.id))
    );
    assert_eq!(store::read_catalog(&state).await.unwrap().len(), 1);
    assert_eq!(
        store::read_requests(&state, Some(&bad.run.id))
            .await
            .unwrap()
            .len(),
        0
    );
    assert_eq!(verify(&repo, &state).await.run.status().as_str(), "GREEN");
}
