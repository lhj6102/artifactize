use super::*;
use crate::store::{self, OwnedReceipts};
use serde_json::{Value, json};
use std::fs;

fn run(id: &str, repo: &Path, state: &Path, definitions: Value) -> Run {
    serde_json::from_value(json!({
        "id":id,"repoPath":repo,"stateDir":state,"status":"GREEN",
        "createdAt":"2026-01-01T00:00:00Z","completedAt":"2026-01-01T00:00:01Z",
        "selection":{"kind":"all"},"definitions":definitions,"validation":null,
        "evidence":{"dependency/check":"RED"}
    }))
    .unwrap()
}
fn request(run: &str, artifact: &str, status: &str, repo: &Path) -> store::Request {
    crate::monitor::tests::request(
        &format!("{artifact}/check"),
        status,
        json!({
            "id":format!("{run}-{artifact}"),"runId":run,"cwd":repo
        }),
    )
    .request
    .as_ref()
    .clone()
}
async fn fixture(
    runs: usize,
    requests: usize,
) -> (tempfile::TempDir, PathBuf, PathBuf, OwnedReceipts) {
    let root = crate::test_os::tempdir();
    let repo = root.path().join("repo");
    let state = root.path().join("state");
    fs::create_dir(&repo).unwrap();
    let receipts = OwnedReceipts::open(&state, &repo).await.unwrap();
    for n in 0..runs {
        let id = format!("run-{n}");
        let run = run(
            &id,
            &repo,
            &state,
            json!({"artifacts":{"app":{"path":"app","owner":{"unknown":true}}},"evals":[{"id":"app/check","target":"app","deps":[],"declaration":{"title":"Saved title"}}]}),
        );
        let requests = (0..requests)
            .map(|q| request(&id, &format!("a{q}"), "GREEN", &repo))
            .collect::<Vec<_>>();
        receipts.create_run(&run, &requests).await.unwrap();
    }
    (root, repo, state, receipts)
}
fn read(
    reader: &mut Reader,
    state: &Path,
    id: &RunId,
    limit: u32,
) -> Option<(RunView, Vec<RequestView>)> {
    reader
        .snapshot(state, |db, cache, state| {
            cache.catalog(db, state)?;
            let page = cache.page(db, state, None, limit, 0, Some(id))?;
            assert!(page.iter().any(|run| &run.id == id));
            let selected = cache.selected(db, state, id, false)?;
            cache.identity(db)?;
            Ok(selected)
        })
        .unwrap()
}
#[tokio::test]
async fn opening_a_saved_run_with_a_part_cycle_reports_it_unreadable() {
    let (_root, _repo, state, receipts) = fixture(1, 0).await;
    drop(receipts);
    let definitions = json!({"relations": [
        {"source":"part", "target":"whole", "kind":"part"},
        {"source":"whole", "target":"part", "kind":"part"},
    ]});
    {
        // Install a corrupt saved snapshot without using the typed writer.
        let db = Connection::open(state.join(DATABASE)).unwrap();
        db.execute(
            "UPDATE run_definitions SET data=?, body=NULL WHERE run_id='run-0'",
            [definitions.to_string()],
        )
        .unwrap();
    }

    let mut reader = Reader::default();
    let id = "run-0".parse().unwrap();
    let error = reader
        .snapshot(&state, |db, cache, state| {
            Ok(cache.selected(db, state, &id, false))
        })
        .unwrap()
        .unwrap_err();
    match error {
        Error::Unreadable(record) => {
            assert_eq!(record.id, "run-0");
            assert!(
                record.reason.contains("part relations contain a cycle"),
                "{record:?}"
            );
        }
        other => panic!("expected an unreadable Run, got {other}"),
    }
}

#[tokio::test]
async fn read_run_releases_database_before_return_on_success_and_errors() {
    for id in ["run-0", "run-absent", ""] {
        let (root, _repo, state, receipts) = fixture(1, 1).await;
        drop(receipts);
        let database = state.join(DATABASE);
        let held =
            Connection::open_with_flags(&database, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        assert!(
            !crate::test_os::database_released(&database).unwrap(),
            "the probe must detect an idle read-only SQLite handle"
        );
        drop(held);
        let result = store::read_run(&state, id).await;
        if id == "run-0" {
            let saved = result.unwrap();
            assert_eq!(saved.run.id.as_str(), id);
            assert_eq!(saved.requests.len(), 1);
        } else {
            assert!(result.is_err(), "{id:?} must not identify a saved Run");
        }
        // No retry or runtime yield: returning the read must release the database.
        assert!(crate::test_os::database_released(&database).unwrap());
        root.close().unwrap();
    }
}

async fn released<T>(
    state: &Path,
    read: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    let result = read.await;
    // The return boundary, not a retry or a runtime shutdown, releases the database.
    assert!(crate::test_os::database_released(&state.join(DATABASE)).unwrap());
    result
}

#[tokio::test]
async fn one_shot_readers_release_database_before_return() {
    let (root, repo, state, receipts) = fixture(1, 1).await;
    drop(receipts);
    assert_eq!(
        released(&state, store::read_runs(&state, None, 10, 0))
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        released(&state, store::read_waiting(&state, Some(&repo)))
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        released(&state, store::read_request(&state, "run-0-a0"))
            .await
            .unwrap()
            .request
            .id
            .as_str(),
        "run-0-a0"
    );
    assert_eq!(
        released(&state, store::read_latest_requests(&state, &repo))
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        released(&state, store::read_catalog(&state))
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        released(&state, store::read_unreadable(&state, None))
            .await
            .unwrap()
            .is_empty()
    );
    let keys = ["a".repeat(64).parse().unwrap()];
    assert!(
        released(&state, store::read_keyed_executions(&state, &keys))
            .await
            .unwrap()
            .is_empty()
    );
    let definitions = [(
        "app/check".parse().unwrap(),
        "a".repeat(64).parse().unwrap(),
    )];
    assert!(
        released(&state, store::read_latest_cached(&state, &definitions))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        released(&state, store::history::list(&state, false))
            .await
            .unwrap()
            .is_empty()
    );
    for key in [keys[0].as_str(), "invalid"] {
        assert!(
            released(&state, store::history::show(&state, key, false))
                .await
                .unwrap()
                .is_empty()
        );
    }
    assert!(
        released(&state, store::history::local(&state, None, 10))
            .await
            .unwrap()
            .is_empty()
    );
    for id in ["run-absent", ""] {
        assert!(
            released(&state, store::read_request(&state, id))
                .await
                .is_err()
        );
    }
    assert!(
        released(&state, store::read_requests(&state, Some("")))
            .await
            .is_err()
    );
    assert!(
        released(&state, store::read_session_request(&state, ""))
            .await
            .is_err()
    );
    root.close().unwrap();
}

#[tokio::test]
async fn one_shot_readers_release_uninitialized_and_failed_snapshots() {
    for initialized in [false, true] {
        let root = crate::test_os::tempdir();
        let repo = root.path().join("repo");
        let state = root.path().join("state");
        fs::create_dir(&repo).unwrap();
        fs::create_dir(&state).unwrap();
        if initialized {
            drop(OwnedReceipts::open(&state, &repo).await.unwrap());
        }
        let database = Connection::open(state.join(DATABASE)).unwrap();
        if initialized {
            database
                .execute_batch("DROP TABLE requests; DROP TABLE executions; DROP TABLE runs;")
                .unwrap();
        }
        drop(database);
        let runs = released(&state, store::read_runs(&state, None, 10, 0)).await;
        let requests = released(&state, store::read_waiting(&state, Some(&repo))).await;
        let history = released(&state, store::history::list(&state, false)).await;
        if initialized {
            for error in [
                runs.unwrap_err(),
                requests.unwrap_err(),
                history.unwrap_err(),
            ] {
                assert!(error.contains("no such table"), "{error}");
            }
        } else {
            assert!(runs.unwrap().is_empty());
            assert!(requests.unwrap().is_empty());
            assert!(history.unwrap().is_empty());
        }
        root.close().unwrap();
    }
}

#[tokio::test]
async fn repository_request_list_reads_state_written_without_the_new_index() {
    let (root, repo, state, receipts) = fixture(2, 2).await;
    drop(receipts);
    Connection::open(state.join(DATABASE))
        .unwrap()
        .execute_batch("DROP INDEX request_attempt_repo")
        .unwrap();

    let page = released(
        &state,
        crate::inspect::requests(&state, None, Some(&repo), 1),
    )
    .await
    .unwrap();
    let [view] = page.as_slice() else {
        panic!("expected only the first request of the newest Run: {page:?}");
    };
    assert_eq!(view.request.id.as_str(), "run-1-a0");
    assert!(view.definition.is_none());
    assert_eq!(
        store::state_schema(&state).unwrap(),
        Some(store::STATE_SCHEMA_VERSION)
    );
    root.close().unwrap();
}

#[tokio::test]
async fn snapshots_and_direct_lookups_return_only_the_selected_runs_requests() {
    for (runs, requests) in [(3, 4), (11, 13)] {
        let (_root, _repo, state, _receipts) = fixture(runs, requests).await;
        let mut reader = Reader::default();
        let id = "run-0".parse().unwrap();
        let (run, views) = read(&mut reader, &state, &id, runs as u32).unwrap();
        assert_eq!(run.run.id.as_str(), "run-0");
        let expected = (0..requests)
            .map(|q| format!("run-0-a{q}"))
            .collect::<Vec<_>>();
        assert_eq!(
            views
                .iter()
                .map(|view| view.request.id.to_string())
                .collect::<Vec<_>>(),
            expected
        );
        assert!(read(&mut reader, &state, &id, runs as u32).is_none());
        let direct = store::read_requests(&state, Some("run-0")).await.unwrap();
        assert_eq!(
            direct
                .iter()
                .map(|view| view.request.id.to_string())
                .collect::<Vec<_>>(),
            expected
        );
        let direct = store::read_request(&state, "run-0-a0").await.unwrap();
        assert_eq!(direct.request.id.as_str(), "run-0-a0");
        assert_eq!(direct.request.run_id.as_str(), "run-0");
        assert_eq!(direct.request.status(), crate::types::RequestStatus::Green);
    }
}
#[tokio::test]
async fn missed_hints_reconcile_only_changed_views_and_resync_rebuilds_the_baseline() {
    let (_root, _repo, state, receipts) = fixture(3, 4).await;
    let mut reader = Reader::default();
    let id = "run-0".parse().unwrap();
    assert_eq!(read(&mut reader, &state, &id, 3).unwrap().1.len(), 4);
    // Direct external commits emit no changes hint: the next snapshot remains authoritative.
    let db = Connection::open(state.join(DATABASE)).unwrap();
    db.execute("UPDATE requests SET status='ERROR',data=json_set(data,'$.status','ERROR','$.result',NULL,'$.error','external failure') WHERE id='run-0-a0'", []).unwrap();
    let (run, views) = read(&mut reader, &state, &id, 3).unwrap();
    assert_eq!(
        views[0].request.status(),
        crate::types::RequestStatus::Error
    );
    assert_eq!(views[0].request.error(), Some("external failure"));
    assert_eq!(
        run.run.evidence["dependency/check"],
        crate::types::RequestStatus::Red
    );
    // Run metadata is published once, even when all request bodies stay unchanged.
    let mut saved = run.run;
    saved.jobs = Some(7);
    receipts.save_run(&saved).await.unwrap();
    let (run, views) = read(&mut reader, &state, &id, 3).unwrap();
    assert_eq!(run.run.jobs, Some(7));
    assert_eq!(views[0].request.error(), Some("external failure"));
    assert!(read(&mut reader, &state, &id, 3).is_none());
    reader.reset();
    assert_eq!(
        read(&mut reader, &state, &id, 3).unwrap().1[0]
            .request
            .error(),
        Some("external failure")
    );
    // Deletion evicts the record rather than leaving an old cached request in the tree.
    db.execute("DELETE FROM requests WHERE id='run-0-a1'", [])
        .unwrap();
    assert_eq!(read(&mut reader, &state, &id, 3).unwrap().1.len(), 3);
}
#[tokio::test]
async fn one_snapshot_preserves_known_requests_and_missing_duplicate_definitions() {
    let (_root, repo, state, receipts) = fixture(0, 0).await;
    let mut saved = run(
        "run-1",
        &repo,
        &state,
        json!({
            "artifacts":{"app":{"path":"saved","owner":{"kept":true}}},
            "evals":[{"id":"app/check","target":"app","declaration":{"title":"First","owner":1}}, {"id":"app/check","target":"app","declaration":{"title":"Second"}}]
        }),
    );
    let good = request("run-1", "app", "GREEN", &repo);
    let absent = request("run-1", "unknown", "RED", &repo);
    receipts
        .create_run(&saved, &[good.clone(), absent])
        .await
        .unwrap();
    let (snapshot, views) = store::read_run_requests(&state, "run-1").await.unwrap();
    assert_eq!(snapshot.run.id.as_str(), "run-1");
    assert_eq!(snapshot.run.status(), crate::types::RunStatus::Green);
    assert_eq!(
        views
            .iter()
            .map(|view| (view.request.id.as_str(), view.request.status()))
            .collect::<Vec<_>>(),
        [
            ("run-1-app", crate::types::RequestStatus::Green),
            ("run-1-unknown", crate::types::RequestStatus::Red)
        ]
    );
    assert_eq!(
        serde_json::to_value(views[0].definition.as_ref().unwrap()).unwrap()["eval"]["declaration"]
            ["title"],
        "First"
    );
    assert_eq!(
        serde_json::to_value(views[0].definition.as_ref().unwrap()).unwrap()["artifact"]["owner"]["kept"],
        true
    );
    assert!(views[1].definition.is_none());
    for (n, definitions) in [
        Value::Null,
        json!({}),
        json!({"artifacts":null,"evals":null}),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("run-{}", n + 2);
        saved = run(&id, &repo, &state, definitions);
        let good = request(&id, "app", "GREEN", &repo);
        receipts
            .create_run(&saved, std::slice::from_ref(&good))
            .await
            .unwrap();
        assert!(
            store::read_request(&state, &good.id)
                .await
                .unwrap()
                .definition
                .is_none()
        );
    }
}
#[tokio::test]
async fn snapshot_keeps_old_evidence_while_a_wal_writer_commits_and_then_reconciles() {
    let (_root, _repo, state, _receipts) = fixture(1, 2).await;
    let mut reader = Reader::default();
    let id: RunId = "run-0".parse().unwrap();
    reader
        .snapshot(&state, |db, cache, _| {
            let before: String = db.query_row(
                "SELECT status FROM requests WHERE id='run-0-a0'",
                [],
                |row| row.get(0),
            )?;
            let path = state.join(DATABASE);
            let statement = "UPDATE requests SET status='QUEUED', \
                data=json_set(data,'$.status','QUEUED','$.result',NULL) WHERE id='run-0-a0'";
            std::thread::spawn(move || {
                let writer = Connection::open(path).unwrap();
                writer.execute(statement, []).unwrap();
            })
            .join()
            .unwrap();
            let selected = cache.selected(db, &state, &id, false)?.unwrap();
            assert_eq!(before, "GREEN");
            assert_eq!(
                selected.1[0].request.status(),
                crate::types::RequestStatus::Green
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(
        read(&mut reader, &state, &id, 1).unwrap().1[0]
            .request
            .status(),
        crate::types::RequestStatus::Queued
    );
}
#[tokio::test]
async fn reader_changes_database_identity_and_never_uses_the_previous_states_cache() {
    let (_root, _repo, state, _receipts) = fixture(1, 2).await;
    let (_replacement, _repo2, state2, _receipts2) = fixture(1, 3).await;
    let mut reader = Reader::default();
    let id = "run-0".parse().unwrap();
    let original = reader
        .snapshot(&state, |db, cache, _| cache.identity(db))
        .unwrap();
    assert_eq!(read(&mut reader, &state, &id, 1).unwrap().1.len(), 2);
    let replacement = reader
        .snapshot(&state2, |db, cache, _| cache.identity(db))
        .unwrap();
    assert_ne!(original, replacement);
    assert_eq!(read(&mut reader, &state2, &id, 1).unwrap().1.len(), 3);
}

#[tokio::test]
async fn followers_keep_the_original_claim_remote_session_and_run_specific_evidence() {
    let (_root, repo, state, receipts) = fixture(0, 0).await;
    let graph = json!({"artifacts":{"app":{"path":"saved"}},"evals":[{"id":"app/check","target":"app","declaration":{"title":"Saved"}}]});
    let mut original = request("run-1", "app", "WAITING_HUMAN", &repo);
    original.profile = serde_json::from_value(json!({"kind":"human"})).unwrap();
    original.requested_profile = original.profile.clone();
    original.execution_id = Some("execution".parse().unwrap());
    original.session_id = Some("original-session".parse().unwrap());
    let original_run = run("run-1", &repo, &state, graph.clone());
    receipts
        .create_run(&original_run, std::slice::from_ref(&original))
        .await
        .unwrap();
    let execution: store::Execution = serde_json::from_value(json!({
        "id":"execution","key":null,"fingerprint":null,"evalDefHash":original.eval_def_hash,
        "ownerPid":0,"ownerStartTime":0,"status":"WAITING_HUMAN","result":null,"error":null,"errorCode":null,
        "profile":{"kind":"human"},"usage":null,"startedAt":"2026-01-01T00:00:00Z","completedAt":null,
        "provenance":{"repoPath":repo,"runId":"run-1","requestId":original.id,"evalId":"app/check","evalDefHash":original.eval_def_hash,"completedAt":null}
    })).unwrap();
    receipts
        .complete_execution(&execution, &original)
        .await
        .unwrap();
    let mut follower = original.clone();
    follower.id = "follower".parse().unwrap();
    follower.run_id = "run-2".parse().unwrap();
    follower.joined = true;
    follower.session_id = Some("remote-session".parse().unwrap());
    follower.session = Some(serde_json::from_value(json!({"producer":"remote@host","state":"remote-state","runId":"remote-run","requestId":"remote-request","sessionId":"remote-session"})).unwrap());
    follower.producer = Some(store::Producer {
        name: "remote@host".parse().unwrap(),
        version: "saved".into(),
        session: follower.session.clone(),
    });
    let mut follower_run = run("run-2", &repo, &state, graph);
    follower_run.evidence.insert(
        "dependency/check".parse().unwrap(),
        crate::types::RequestStatus::Green,
    );
    receipts
        .create_run(&follower_run, std::slice::from_ref(&follower))
        .await
        .unwrap();
    receipts.save_request(&follower).await.unwrap();
    let db = Connection::open(state.join(DATABASE)).unwrap();
    db.execute(
        "UPDATE requests SET claimed_by='alice',claimed_at='2026-01-01T00:00:00Z' WHERE id=?",
        [&original.id],
    )
    .unwrap();
    let (saved, views) = store::read_run_requests(&state, "run-2").await.unwrap();
    assert_eq!(views.len(), 1);
    assert_eq!(
        serde_json::to_value(&views[0].request).unwrap(),
        serde_json::to_value(&follower).unwrap()
    );
    let claim = views[0].claim.as_ref().unwrap();
    assert_eq!(claim.request_id, original.id);
    assert_eq!(claim.reviewer.as_str(), "alice");
    assert_eq!(
        views[0].execution.as_ref().unwrap().id.as_str(),
        "execution"
    );
    assert_eq!(
        saved.run.evidence["dependency/check"],
        crate::types::RequestStatus::Green
    );
    assert_eq!(
        store::read_original(&state, &views[0])
            .await
            .unwrap()
            .request
            .id,
        original.id
    );
    assert_eq!(
        store::read_waiting_originals(&state, Some(&repo))
            .await
            .unwrap()
            .iter()
            .map(|view| view.request.id.as_str())
            .collect::<Vec<_>>(),
        [original.id.as_str()]
    );
    assert_eq!(
        store::read_session_request(&state, "remote-session")
            .await
            .unwrap()
            .unwrap()
            .request
            .id,
        follower.id
    );
    assert_eq!(
        store::read_request_repo(&state, &follower.id)
            .await
            .unwrap(),
        repo
    );
    let catalog = store::read_catalog(&state).await.unwrap();
    assert_eq!(catalog.len(), 2);
    assert_eq!(catalog[0].waiting, catalog[1].waiting);
    assert_eq!(
        catalog[0].waiting,
        [store::Signoff::Execution(execution.id)]
    );
    // Losing the saved original must not hide a still-waiting follower.
    db.execute("DELETE FROM requests WHERE id=?", [&original.id])
        .unwrap();
    let waiting = store::read_waiting_originals(&state, Some(&repo))
        .await
        .unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].request.id, follower.id);
}

#[tokio::test]
async fn fail_run_and_block_request_close_owned_human_execution_and_move_followers_without_error() {
    let root = crate::test_os::tempdir();
    let state = root.path().join("state");
    let repo = root.path().join("repo");
    fs::create_dir(&repo).unwrap();
    let receipts = OwnedReceipts::open(&state, &repo).await.unwrap();
    let owner_pid = std::process::id();
    let key: crate::types::ReuseKey =
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            .parse()
            .unwrap();
    let human_def = json!({
        "repo": repo,
        "eval": {
            "id": "app/sign",
            "target": "app",
            "title": "Sign off",
            "profile": {"kind": "human"},
            "payload": {"instruction": "Check."}
        },
        "artifacts": {}
    });
    let mut owner_req = crate::monitor::tests::request(
        "app/sign",
        "DEFERRED",
        json!({
            "id": "run-1-app-sign",
            "runId": "run-1",
            "cwd": repo,
            "profile": {"kind": "human"},
            "requestedProfile": {"kind": "human"},
            "key": key,
            "humanDefinition": human_def
        }),
    )
    .request
    .as_ref()
    .clone();
    let mut follower_req = crate::monitor::tests::request(
        "app/sign",
        "DEFERRED",
        json!({
            "id": "run-2-app-sign",
            "runId": "run-2",
            "cwd": repo,
            "profile": {"kind": "human"},
            "requestedProfile": {"kind": "human"},
            "key": key
        }),
    )
    .request
    .as_ref()
    .clone();
    let execution: store::Execution = serde_json::from_value(json!({
        "id": "exec-human-1",
        "key": key,
        "evalDefHash": owner_req.eval_def_hash,
        "status": "WAITING_HUMAN",
        "ownerPid": owner_pid,
        "ownerStartTime": 1,
        "profile": {"kind": "human"},
        "provenance": {
            "repoPath": repo,
            "runId": "run-1",
            "requestId": owner_req.id,
            "evalId": "app/sign",
            "evalDefHash": owner_req.eval_def_hash
        },
        "startedAt": "2026-01-01T00:00:00Z"
    }))
    .unwrap();
    owner_req.execution_id = Some(execution.id.clone());
    owner_req.provenance = Some(execution.provenance.clone());
    follower_req.execution_id = Some(execution.id.clone());

    let mut run1 = run("run-1", &repo, &state, Value::Null);
    run1.state = store::RunState::Running;
    receipts
        .create_run(&run1, &[owner_req.clone()])
        .await
        .unwrap();
    receipts
        .create_run(
            &run("run-2", &repo, &state, Value::Null),
            &[follower_req.clone()],
        )
        .await
        .unwrap();
    // Claim and park exec-human-1 as WAITING_HUMAN with follower_req joined to it.
    let db = Connection::open(state.join(DATABASE)).unwrap();
    db.execute(
        "INSERT INTO executions(id,key,eval_def_hash,status,owner_pid,owner_start_time,profile_identity,data) VALUES (?1,?2,?3,'WAITING_HUMAN',?4,1,?5,?6)",
        rusqlite::params![
            execution.id,
            key,
            execution.eval_def_hash,
            owner_pid,
            serde_json::to_string(&execution.profile).unwrap(),
            serde_json::to_string(&execution).unwrap()
        ],
    )
    .unwrap();
    receipts.save_request(&owner_req).await.unwrap();
    receipts.save_request(&follower_req).await.unwrap();

    // Failing Run 1 must close exec-human-1 as ERROR and move Run 2's follower onto a new live
    // WAITING_HUMAN execution without inheriting the error.
    receipts
        .fail_run(
            &"run-1".parse().unwrap(),
            crate::types::FailureCode::PreparationFailed,
            "database is locked".into(),
        )
        .await
        .unwrap();
    let old_status: String = db
        .query_row(
            "SELECT status FROM executions WHERE id='exec-human-1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(old_status, "ERROR");
    let moved = store::read_request(&state, &follower_req.id).await.unwrap();
    assert_eq!(
        moved.request.status(),
        crate::types::RequestStatus::Deferred
    );
    assert!(moved.request.error().is_none());
    let new_exec = moved.execution.as_ref().expect("moved to live execution");
    assert_ne!(new_exec.id, execution.id);
    assert_eq!(
        new_exec.status(),
        crate::types::ExecutionStatus::WaitingHuman
    );
    assert_eq!(new_exec.provenance.request_id, follower_req.id);
    assert!(moved.request.human_definition.is_some());

    // Blocking Run 2's request (while Run 3 follows it) must likewise close Run 2's execution
    // and move Run 3 onto a fresh live execution.
    let mut follower3 = crate::monitor::tests::request(
        "app/sign",
        "DEFERRED",
        json!({
            "id": "run-3-app-sign",
            "runId": "run-3",
            "cwd": repo,
            "profile": {"kind": "human"},
            "requestedProfile": {"kind": "human"},
            "key": key
        }),
    )
    .request
    .as_ref()
    .clone();
    follower3.execution_id = Some(new_exec.id.clone());
    receipts
        .create_run(
            &run("run-3", &repo, &state, Value::Null),
            &[follower3.clone()],
        )
        .await
        .unwrap();
    receipts.save_request(&follower3).await.unwrap();

    let mut blocked = (*moved.request).clone();
    blocked.state =
        store::RequestState::pending(crate::types::RequestStatus::Blocked, None).unwrap();
    receipts.block_request(&blocked).await.unwrap();
    let second_status: String = db
        .query_row(
            "SELECT status FROM executions WHERE id=?",
            [&new_exec.id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(second_status, "ERROR");
    let moved3 = store::read_request(&state, &follower3.id).await.unwrap();
    assert_eq!(
        moved3.request.status(),
        crate::types::RequestStatus::Deferred
    );
    assert!(moved3.request.error().is_none());
    let third_exec = moved3
        .execution
        .as_ref()
        .expect("run-3 promoted to live execution");
    assert_ne!(third_exec.id, new_exec.id);
    assert_eq!(
        third_exec.status(),
        crate::types::ExecutionStatus::WaitingHuman
    );
    assert_eq!(third_exec.provenance.request_id, follower3.id);
    assert!(moved3.request.human_definition.is_some());
}
#[tokio::test]
async fn uninitialized_database_is_empty_until_the_writer_publishes_the_schema() {
    let root = crate::test_os::tempdir();
    let state = root.path().join("state");
    let repo = root.path().join("repo");
    fs::create_dir(&state).unwrap();
    fs::create_dir(&repo).unwrap();
    Connection::open(state.join(DATABASE)).unwrap();
    let mut reader = Reader::default();
    assert!(
        reader
            .snapshot_optional(&state, |_, _, _| -> Result<(), Error> {
                panic!("No schema has been published")
            })
            .unwrap()
            .is_none()
    );
    let receipts = OwnedReceipts::open(&state, &repo).await.unwrap();
    receipts
        .create_run(&run("run-0", &repo, &state, Value::Null), &[])
        .await
        .unwrap();
    let id = "run-0".parse().unwrap();
    assert!(read(&mut reader, &state, &id, 1).unwrap().1.is_empty());
}

#[tokio::test]
async fn failed_snapshot_cannot_suppress_the_next_accepted_changed_view() {
    let (_root, _repo, state, _receipts) = fixture(1, 2).await;
    let mut reader = Reader::default();
    let id = "run-0".parse().unwrap();
    read(&mut reader, &state, &id, 1);
    let db = Connection::open(state.join(DATABASE)).unwrap();
    db.execute(
        "UPDATE requests SET data=json_set(data,'$.title','Changed') WHERE id='run-0-a0'",
        [],
    )
    .unwrap();
    let failed = reader.snapshot(&state, |db, cache, state| -> Result<(), Error> {
        assert!(cache.selected(db, state, &id, false)?.is_some());
        Err(Error::Invalid("snapshot rejected after reading".into()))
    });
    assert!(failed.is_err());
    let views = read(&mut reader, &state, &id, 1).unwrap().1;
    assert_eq!(views[0].request.title, "Changed");
}

#[tokio::test]
async fn unreadable_state_identity_does_not_hide_saved_runtime_runs() {
    let (_root, _repo, state, _receipts) = fixture(1, 2).await;
    let db = Connection::open(state.join(DATABASE)).unwrap();
    db.execute("UPDATE state_meta SET value='' WHERE name='id'", [])
        .unwrap();
    let mut reader = Reader::default();
    assert!(
        reader
            .snapshot(&state, |db, cache, _| cache.identity(db))
            .unwrap()
            .is_none()
    );
    let id = "run-0".parse().unwrap();
    assert_eq!(read(&mut reader, &state, &id, 1).unwrap().1.len(), 2);
    db.execute("DELETE FROM state_meta WHERE name='id'", [])
        .unwrap();
    reader.reset();
    assert!(
        reader
            .snapshot(&state, |db, cache, _| cache.identity(db))
            .unwrap()
            .is_none()
    );
    assert_eq!(read(&mut reader, &state, &id, 1).unwrap().1.len(), 2);
}

/// Count the complete page read, including counting requests, on a fresh reader each time.
fn first_page_steps(state: &Path, paths: Option<&[PathBuf]>, expected: &str) -> usize {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let steps = Arc::new(AtomicUsize::new(0));
    let counter = steps.clone();
    let page = Reader::default()
        .snapshot(state, |db, cache, state| {
            db.progress_handler(
                1,
                Some(move || {
                    counter.fetch_add(1, Ordering::Relaxed);
                    false
                }),
            )?;
            cache.page(db, state, paths, 1, 0, None)
        })
        .unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].id.as_str(), expected);
    assert_eq!(page[0].counts[&crate::types::RequestStatus::Green], 1);
    steps.load(Ordering::Relaxed)
}

#[tokio::test]
async fn first_run_pages_do_not_step_through_unrelated_history() {
    let (root, repo, state, receipts) = fixture(1, 1).await;
    let other = root.path().join("other");
    fs::create_dir(&other).unwrap();
    let mut latest = run("latest", &other, &state, Value::Null);
    latest.created_at = "2026-01-01T00:00:00.900Z".parse().unwrap();
    receipts
        .create_run(&latest, &[request("latest", "a", "GREEN", &other)])
        .await
        .unwrap();
    let measure = || {
        [
            first_page_steps(&state, None, "latest"),
            first_page_steps(&state, Some(std::slice::from_ref(&repo)), "run-0"),
        ]
    };
    let small = measure();
    // Enough older Runs in this checkout and newer ones elsewhere to expose a scan
    // in either direction. The first page of each scope stays fixed.
    const BACKGROUND_RUNS: usize = 256;
    for n in 0..BACKGROUND_RUNS {
        let (path, created) = if n.is_multiple_of(2) {
            (&repo, "2025-12-31T23:59:59Z")
        } else {
            (&other, "2026-01-01T00:00:00.500Z")
        };
        let id = format!("extra-{n}");
        let mut saved = run(&id, path, &state, Value::Null);
        saved.created_at = created.parse().unwrap();
        receipts
            .create_run(&saved, &[request(&id, "a", "GREEN", path)])
            .await
            .unwrap();
    }
    for (before, after) in small.into_iter().zip(measure()) {
        // Allow setup variation, not even a doubling of work for 128 times the history.
        assert!(
            before > 0 && after < before * 2,
            "{before} -> {after} SQL steps"
        );
    }
}

#[tokio::test]
async fn scoped_pages_keep_pins_and_counts_inside_the_selected_checkouts() {
    use crate::types::RequestStatus::{Green, Red};
    let (root, repo, state, receipts) = fixture(2, 1).await;
    let other = root.path().join("other");
    fs::create_dir(&other).unwrap();
    let mut saved = run("run-2", &other, &state, Value::Null);
    saved.comment = Some("Other checkout".parse().unwrap());
    receipts
        .create_run(
            &saved,
            &[
                request("run-2", "a", "GREEN", &other),
                request("run-2", "b", "RED", &other),
                request("run-2", "c", "RED", &other),
            ],
        )
        .await
        .unwrap();
    let page = |paths: &[PathBuf], pin: &str| {
        Reader::default()
            .snapshot(&state, |db, cache, state| {
                cache.page(db, state, Some(paths), 1, 0, Some(&pin.parse().unwrap()))
            })
            .unwrap()
    };
    assert!(page(&[], "run-2").is_empty());
    let single = page(std::slice::from_ref(&repo), "run-2");
    assert_eq!(single.len(), 1);
    assert_eq!(single[0].id.as_str(), "run-1");
    let both = [repo, other];
    let visible = page(&both, "run-2");
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].id.as_str(), "run-2");
    assert_eq!(visible[0].comment, saved.comment);
    assert_eq!(visible[0].counts, BTreeMap::from([(Green, 1), (Red, 2)]));
    let pinned = page(&both, "run-0");
    assert_eq!(pinned.len(), 2);
    assert_eq!(pinned[1].id.as_str(), "run-0");
}

#[tokio::test]
async fn older_state_reads_before_upgrade_and_bad_status_is_local_to_its_page() {
    let (_root, repo, state, receipts) = fixture(2, 1).await;
    drop(receipts);
    {
        // Reproduce a schema-15 store written before Run page indexes existed.
        let db = Connection::open(state.join(DATABASE)).unwrap();
        db.execute_batch(
            "DROP INDEX run_page; DROP INDEX run_page_repo;
            UPDATE requests SET status='UNKNOWN' WHERE run_id='run-0';",
        )
        .unwrap();
    }
    let check = async || {
        let catalog = store::read_catalog(&state).await.unwrap();
        assert_eq!(catalog.len(), 2);
        assert_eq!(catalog[0].id.as_str(), "run-0");
        let latest = store::read_runs(&state, Some(&repo), 1, 0).await.unwrap();
        assert_eq!(latest[0].id.as_str(), "run-1");
        assert!(
            store::read_runs(&state, None, 1, 1)
                .await
                .unwrap_err()
                .contains("UNKNOWN")
        );
    };
    check().await;
    let _writer = OwnedReceipts::open(&state, &repo).await.unwrap();
    check().await;
}

#[tokio::test]
async fn pinned_newer_run_preserves_visible_created_time_and_rowid_tie_order() {
    let (_root, _repo, state, _receipts) = fixture(5, 1).await;
    let mut reader = Reader::default();
    let pinned = "run-4".parse().unwrap();
    let ids = reader
        .snapshot(&state, |db, cache, state| {
            Ok(cache
                .page(db, state, None, 2, 2, Some(&pinned))?
                .into_iter()
                .map(|run| run.id)
                .collect::<Vec<_>>())
        })
        .unwrap();
    assert_eq!(
        ids.iter().map(|id| id.as_str()).collect::<Vec<_>>(),
        ["run-4", "run-2", "run-1"]
    );
}
#[tokio::test]
async fn a_run_saved_again_keeps_its_definitions_as_saved_with_the_run() {
    // A long Run saves its state on every execution it starts. Its definitions, the largest part
    // of it, were written once with the Run: no save rewrites them, and the reader that opened
    // the Run decodes them once and shares them with every later snapshot.
    let (_root, _repo, state, receipts) = fixture(2, 1).await;
    let mut reader = Reader::default();
    let id = "run-0".parse().unwrap();
    let first = read(&mut reader, &state, &id, 2).unwrap().0;
    let mut saved = first.run.clone();
    saved.jobs = Some(7);
    saved.definitions =
        serde_json::from_value(json!({"artifacts":{"web":{"path":"web"}},"evals":[]})).unwrap();
    receipts.save_run(&saved).await.unwrap();
    let second = read(&mut reader, &state, &id, 2).unwrap().0;
    assert_eq!(second.run.jobs, Some(7));
    let artifacts = second
        .run
        .definitions
        .graph()
        .unwrap()
        .artifacts
        .value()
        .unwrap();
    assert!(artifacts.contains_key("app") && !artifacts.contains_key("web"));
    let fresh = store::read_run_snapshot(&state, "run-0").await.unwrap();
    let artifacts = fresh
        .run
        .definitions
        .graph()
        .unwrap()
        .artifacts
        .value()
        .unwrap();
    assert!(artifacts.contains_key("app") && !artifacts.contains_key("web"));
}
#[tokio::test]
async fn refreshing_a_changed_request_keeps_the_old_snapshot_and_other_requests_intact() {
    let (_root, repo, state, receipts) = fixture(0, 0).await;
    let names = ["a0", "a1", "a2"];
    let saved = run(
        "run-1",
        &repo,
        &state,
        json!({
            "artifacts":names.map(|name| (name, json!({"path":name}))).into_iter().collect::<std::collections::BTreeMap<_, _>>(),
            "evals":names.map(|name| json!({"id":format!("{name}/check"),"target":name,"declaration":{"title":name}})),
        }),
    );
    let requests = names.map(|name| request("run-1", name, "GREEN", &repo));
    receipts.create_run(&saved, &requests).await.unwrap();
    let mut reader = Reader::default();
    let id = "run-1".parse().unwrap();
    let (_, shown) = read(&mut reader, &state, &id, 1).unwrap();
    let db = Connection::open(state.join(DATABASE)).unwrap();
    db.execute(
        "UPDATE requests SET data=json_set(data,'$.title','Changed') WHERE id='run-1-a1'",
        [],
    )
    .unwrap();
    let (run, next) = read(&mut reader, &state, &id, 1).unwrap();
    let titles: Vec<_> = run
        .requests
        .iter()
        .map(|request| request.title.as_str())
        .collect();
    assert_eq!(titles, ["Title", "Changed", "Title"]);
    assert_eq!(shown[1].request.title, "Title");
    for (view, name) in next.iter().zip(names) {
        let definition = view.definition.as_ref().unwrap();
        assert_eq!(definition.eval().id.as_str(), format!("{name}/check"));
        assert_eq!(
            definition.artifact().path.value().unwrap().local(),
            Some(Path::new(name))
        );
    }
}
