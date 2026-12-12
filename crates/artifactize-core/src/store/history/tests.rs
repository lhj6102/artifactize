use super::{Caps, collect_within, list};
use crate::store::{DATABASE, OwnedReceipts};
use serde_json::json;
use std::path::{Path, PathBuf};

/// A reusable GREEN record of `eval` in `checkout`, completed and last used at second `at`.
fn record(db: &rusqlite::Connection, n: u32, checkout: &Path, eval: &str, human: bool, at: u32) {
    let key = format!("{n:064x}");
    let hash = format!("{:064x}", 1000 + n);
    let completed = format!("2026-01-01T00:00:{at:02}Z");
    let profile = if human {
        json!({"kind": "human"})
    } else {
        json!({"kind": "runtime", "command": "true", "args": []})
    };
    let data = json!({
        "id": format!("execution-{n}"), "key": key, "fingerprint": null, "evalDefHash": hash,
        "ownerPid": 0, "ownerStartTime": 0, "status": "GREEN", "result": {"verdict": "GREEN"},
        "error": null, "errorCode": null, "profile": profile, "options": {}, "usage": null,
        "provenance": {"repoPath": crate::platform::path_text(checkout), "runId": "run-1", "requestId": format!("run-1-{n}"),
            "evalId": eval, "evalDefHash": hash, "completedAt": completed},
        "startedAt": completed, "completedAt": completed,
    })
    .to_string();
    db.execute(
        "INSERT INTO executions(id,key,eval_def_hash,status,owner_pid,owner_start_time,completed_at,bytes,last_used,data) VALUES (?,?,?,'GREEN',0,0,?,?,?,?)",
        rusqlite::params![format!("execution-{n}"), key, hash, completed, data.len() as i64, completed, data],
    )
    .unwrap();
}

#[tokio::test]
async fn a_large_project_evicts_neither_another_checkouts_newest_results_nor_its_own() {
    let root = crate::test_os::tempdir();
    let state = root.path().join("state");
    let (big, small, gone) = (
        root.path().join("big"),
        root.path().join("small"),
        root.path().join("gone"),
    );
    std::fs::create_dir(&big).unwrap();
    std::fs::create_dir(&small).unwrap();
    drop(OwnedReceipts::open(&state, &big).await.unwrap());
    let mut db = rusqlite::Connection::open(state.join(DATABASE)).unwrap();
    // The large project: five evals, two of them with older records a newer one replaced.
    for n in 0..5 {
        record(&db, n, &big, &format!("big{n}/check"), false, 30 + n);
    }
    record(&db, 5, &big, "big0/check", false, 10);
    record(&db, 6, &big, "big1/check", false, 11);
    // Another project, last used long ago: a sign-off and a machine result.
    record(&db, 7, &small, "small/approved", true, 1);
    record(&db, 8, &small, "small/check", false, 2);
    // A checkout that is gone: its sign-off and its machine result.
    record(&db, 9, &gone, "gone/approved", true, 3);
    record(&db, 10, &gone, "gone/check", false, 20);
    // Room for two records no checkout reuses now.
    collect_within(
        &mut db,
        Caps {
            entries: 2,
            bytes: u64::MAX,
        },
    )
    .unwrap();
    let kept: Vec<_> = list(&state, false)
        .await
        .unwrap()
        .into_iter()
        .map(|entry| entry.eval_id.to_string())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    // Every checkout's newest results stay, however few the caps allow; of the rest, the
    // gone checkout's sign-off stays before anything, then the most recently used record.
    assert_eq!(
        kept,
        [
            "big0/check",
            "big1/check",
            "big2/check",
            "big3/check",
            "big4/check",
            "gone/approved",
            "gone/check",
            "small/approved",
            "small/check",
        ]
    );
    let records = list(&state, true).await.unwrap();
    let ids: std::collections::BTreeSet<_> = records
        .iter()
        .map(|entry| entry.execution_id.to_string())
        .collect();
    assert!(
        !ids.contains("execution-5") && !ids.contains("execution-6"),
        "the replaced records left: {ids:?}"
    );
    assert!(ids.contains("execution-9") && ids.contains("execution-10"));
}

async fn push_fixture(root: &Path) -> (PathBuf, PathBuf, rusqlite::Connection) {
    let checkout = root.join("repo");
    let state = root.join("state");
    std::fs::create_dir(&checkout).unwrap();
    drop(OwnedReceipts::open(&state, &checkout).await.unwrap());
    let db = rusqlite::Connection::open(state.join(DATABASE)).unwrap();
    (checkout, state, db)
}

#[tokio::test]
async fn push_pages_count_only_the_latest_local_verdict_per_key() {
    let root = crate::test_os::tempdir();
    let (checkout, state, db) = push_fixture(root.path()).await;
    for n in 1..=7 {
        record(&db, n, &checkout, "app/check", false, n);
    }
    // The RED wins a tie on key 2. A subsequently stored older result and a
    // newer mirror must both lose to it.
    for (n, at) in [(20, 2), (21, 1), (22, 3)] {
        record(&db, n, &checkout, "app/check", false, at);
    }
    db.execute(
        "UPDATE executions SET key=?1, data=json_set(data,'$.key',?1)
         WHERE id IN ('execution-20','execution-21','execution-22')",
        [format!("{:064x}", 2)],
    )
    .unwrap();
    db.execute_batch(
        "UPDATE executions SET status='RED',
             data=json_set(data,'$.status','RED','$.result.verdict','RED','$.result.exitCode',1)
         WHERE id='execution-20';
         UPDATE executions SET completed_at=NULL,bytes=NULL,last_used=NULL WHERE id='execution-3';
         UPDATE executions SET data=json_set(data,'$.origin',json_object(
             'store','https://reviews.example/','publisher','alice','publishedAt','2026-01-01T00:00:03Z'))
         WHERE id IN ('execution-1','execution-5','execution-7','execution-22');",
    )
    .unwrap();
    drop(db);

    assert!(super::local(&state, None, 0).await.unwrap().is_empty());
    let first = super::local(&state, None, 2).await.unwrap();
    // The network round trip between pages must not keep the reader open.
    assert!(crate::test_os::database_released(&state.join(DATABASE)).unwrap());
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].1.id.as_str(), "execution-20");
    assert_eq!(first[0].1.status(), crate::types::ExecutionStatus::Red);
    assert_eq!(first[1].1.id.as_str(), "execution-4");
    let last = super::local(&state, Some(first[1].0.clone()), 2)
        .await
        .unwrap();
    assert_eq!(last.len(), 1);
    assert_eq!(last[0].1.id.as_str(), "execution-6");
    assert!(
        super::local(&state, Some(last[0].0.clone()), 2)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn push_page_work_does_not_grow_with_keys_outside_the_page() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let root = crate::test_os::tempdir();
    let (checkout, _, mut db) = push_fixture(root.path()).await;
    // Keep the first and middle pages fixed as history grows on both sides of the cursor.
    const CURSOR: u32 = 512;
    for n in (1..=3).chain(CURSOR..=CURSOR + 3) {
        record(&db, n, &checkout, "app/check", false, 1);
    }
    let measure = |db: &rusqlite::Connection| {
        let steps = Arc::new(AtomicUsize::new(0));
        let counter = steps.clone();
        db.progress_handler(
            1,
            Some(move || {
                counter.fetch_add(1, Ordering::Relaxed);
                false
            }),
        )
        .unwrap();
        let read = |after, expected: [&str; 2]| {
            steps.store(0, Ordering::Relaxed);
            let page = super::local_page(db, after, expected.len()).unwrap();
            let ids: Vec<_> = page
                .iter()
                .map(|(_, execution)| execution.id.as_str())
                .collect();
            assert_eq!(ids, expected);
            steps.load(Ordering::Relaxed)
        };
        let cursor = format!("{CURSOR:064x}").parse().unwrap();
        let counts = [
            read(None, ["execution-1", "execution-2"]),
            read(Some(&cursor), ["execution-513", "execution-514"]),
        ];
        db.progress_handler(0, None::<fn() -> bool>).unwrap();
        counts
    };
    let before = measure(&db);
    let transaction = db.transaction().unwrap();
    for n in (4..CURSOR).chain(CURSOR + 4..2 * CURSOR) {
        record(&transaction, n, &checkout, "app/check", false, 1);
    }
    transaction.commit().unwrap();
    for (before, after) in before.into_iter().zip(measure(&db)) {
        // Allow small planner variations, but not twice the work for 100 times the history.
        assert!(
            before > 0 && after < before * 2,
            "{before} -> {after} SQL steps"
        );
    }
}

#[tokio::test]
async fn local_push_page_refuses_missing_or_mismatched_payload_keys() {
    let root = crate::test_os::tempdir();
    let (checkout, state, db) = push_fixture(root.path()).await;
    record(&db, 1, &checkout, "app/check", false, 1);
    assert_eq!(super::local(&state, None, 10).await.unwrap().len(), 1);
    for payload_key in [None, Some("a".repeat(64))] {
        db.execute(
            "UPDATE executions SET data = json_set(data, '$.key', ?)",
            [payload_key],
        )
        .unwrap();
        let error = super::local(&state, None, 10).await.unwrap_err();
        assert!(
            error.contains("Cached execution execution-1 does not have its indexed reuse key"),
            "{error}"
        );
    }
}

#[tokio::test]
async fn a_saved_size_that_is_no_size_leaves_the_history_instead_of_overflowing() {
    let root = crate::test_os::tempdir();
    let state = root.path().join("state");
    let checkout = root.path().join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    drop(OwnedReceipts::open(&state, &checkout).await.unwrap());
    let mut db = rusqlite::Connection::open(state.join(DATABASE)).unwrap();
    record(&db, 0, &checkout, "app/check", false, 30);
    record(&db, 1, &checkout, "app/check", false, 20);
    record(&db, 2, &checkout, "app/check", false, 10);
    // A corrupt row: a negative count would pass an upper bound and wrap the running total.
    db.execute(
        "UPDATE executions SET bytes=? WHERE id='execution-1'",
        [i64::MIN],
    )
    .unwrap();
    collect_within(
        &mut db,
        Caps {
            entries: 10,
            bytes: u64::MAX,
        },
    )
    .unwrap();
    let ids: std::collections::BTreeSet<_> = list(&state, true)
        .await
        .unwrap()
        .into_iter()
        .map(|entry| entry.execution_id.to_string())
        .collect();
    assert_eq!(
        ids,
        ["execution-0", "execution-2"]
            .map(String::from)
            .into_iter()
            .collect()
    );
}

#[tokio::test]
async fn the_history_lists_the_checkout_a_record_saved_not_its_spelling() {
    let root = crate::test_os::tempdir();
    let state = root.path().join("state");
    // A name that is not Unicode is saved in a reversible spelling, which is not the name.
    #[cfg(unix)]
    let checkout = root
        .path()
        .join(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"check\xffout"));
    #[cfg(not(unix))]
    let checkout = root.path().join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    drop(OwnedReceipts::open(&state, &checkout).await.unwrap());
    let db = rusqlite::Connection::open(state.join(DATABASE)).unwrap();
    record(&db, 0, &checkout, "app/check", false, 30);
    let entries = list(&state, false).await.unwrap();
    assert_eq!(entries[0].repo_path, checkout);
}
