use super::*;
use crate::monitor::live::Project;

fn day(text: &str) -> Date {
    Date::parse(text, &time::format_description::well_known::Iso8601::DATE).unwrap()
}

fn run(on: &str, project: &str, tokens: Option<u64>) -> RunSpent {
    RunSpent {
        day: day(on),
        project: Label {
            project: project.into(),
            project_key: Some(Project::Git(format!("/work/{project}/.git").into())),
            branch: "main".into(),
        },
        tokens,
    }
}

fn counters(pairs: &[(&str, u64)]) -> BTreeMap<String, u64> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), *value))
        .collect()
}

#[test]
fn spent_tokens_prefer_the_reported_total() {
    assert_eq!(
        spent_tokens(&counters(&[("totalTokens", 30), ("inputTokens", 10)])),
        Some(30)
    );
    assert_eq!(
        spent_tokens(&counters(&[("inputTokens", 10), ("outputTokens", 5)])),
        Some(15)
    );
    assert_eq!(spent_tokens(&counters(&[("outputTokens", 5)])), Some(5));
    assert_eq!(spent_tokens(&counters(&[("cacheReadTokens", 5)])), None);
}

#[test]
fn runs_sum_per_day_newest_first_and_per_project() {
    let runs = [
        run("2026-12-04", "shop", Some(100)),
        run("2026-12-05", "shop", Some(40)),
        run("2026-12-05", "docs", None),
        run("2026-12-05", "shop", Some(2)),
    ];
    let usage = sum(&runs, day("2026-12-05"));
    assert_eq!(usage.today, day("2026-12-05"));
    let days: Vec<_> = usage
        .days
        .iter()
        .map(|each| (each.day, each.spent.clone()))
        .collect();
    assert_eq!(
        days,
        [
            (
                day("2026-12-05"),
                EvalSpent {
                    runs: 3,
                    tokens: Some(42)
                }
            ),
            (
                day("2026-12-04"),
                EvalSpent {
                    runs: 1,
                    tokens: Some(100)
                }
            ),
        ]
    );
    let named = |projects: &[EvalProject]| {
        let mut named: Vec<_> = projects
            .iter()
            .map(|project| (project.project.clone(), project.spent.clone()))
            .collect();
        named.sort_by(|a, b| a.0.cmp(&b.0));
        named
    };
    assert_eq!(
        named(&usage.days[0].projects),
        [
            (
                "docs".into(),
                EvalSpent {
                    runs: 1,
                    tokens: None
                }
            ),
            (
                "shop".into(),
                EvalSpent {
                    runs: 2,
                    tokens: Some(42)
                }
            ),
        ],
        "a project whose Runs reported no tokens has none"
    );
    assert_eq!(
        named(&usage.projects),
        [
            (
                "docs".into(),
                EvalSpent {
                    runs: 1,
                    tokens: None
                }
            ),
            (
                "shop".into(),
                EvalSpent {
                    runs: 3,
                    tokens: Some(142)
                }
            ),
        ]
    );
    let none = sum(&[], day("2026-12-05"));
    assert!(none.days.is_empty() && none.projects.is_empty());
}

fn fixture_run(
    id: &str,
    repo: &Path,
    state: &Path,
    status: &str,
    created_at: &str,
) -> crate::store::Run {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "repoPath": repo,
        "stateDir": state,
        "commonDir": repo.join(".git"),
        "worktreePath": repo,
        "branch": "main",
        "status": status,
        "createdAt": created_at,
        "completedAt": if status == "RUNNING" { serde_json::Value::Null } else { serde_json::json!(created_at) },
        "selection": {"kind": "all"},
        "definitions": {},
        "validation": null
    }))
    .unwrap()
}

fn agent_request(
    run_id: &str,
    eval: &str,
    repo: &Path,
    reused_from: Option<(&str, &str)>,
    attempts: Vec<serde_json::Value>,
) -> crate::store::Request {
    let req_id = format!("{run_id}-{}", eval.replace('/', "-"));
    let (prov_run, prov_req) = reused_from.unwrap_or((run_id, req_id.as_str()));
    let exec_id = format!("exec-{prov_req}");
    crate::test_request::request(
        eval,
        "GREEN",
        serde_json::json!({
            "id": req_id,
            "runId": run_id,
            "cwd": repo,
            "profile": {"kind": "agent", "backend": "codex", "model": "gpt-6"},
            "requestedProfile": {"kind": "agent", "backend": "codex", "model": "gpt-6"},
            "executionId": exec_id,
            "provenance": {
                "repoPath": repo,
                "runId": prov_run,
                "requestId": prov_req,
                "evalId": eval,
                "evalDefHash": "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
                "completedAt": "2026-12-05T12:00:00Z"
            },
            "usage": if reused_from.is_some() { serde_json::Value::Null } else { serde_json::Value::Array(attempts) },
            "reusedUsage": if reused_from.is_some() { serde_json::Value::Array(vec![]) } else { serde_json::Value::Null },
        }),
    )
    .request
    .as_ref()
    .clone()
}

#[tokio::test]
async fn reader_matches_run_spent_of_and_persists_cache_across_restarts() {
    let root = crate::test_os::tempdir();
    let repo = root.path().join("shop");
    let state = root.path().join("state");
    std::fs::create_dir(&repo).unwrap();
    let receipts = crate::store::OwnedReceipts::open(&state, &repo)
        .await
        .unwrap();

    // Run 1: executed agent evals (multi-attempt + fallback input+output tokens)
    let r1 = fixture_run("run-1", &repo, &state, "GREEN", "2026-12-05T03:00:00Z");
    let req1 = agent_request(
        "run-1",
        "app/check",
        &repo,
        None,
        vec![
            serde_json::json!({"model": "gpt-6", "usage": {"totalTokens": 120}}),
            serde_json::json!({"model": "gpt-6", "usage": {"inputTokens": 30, "outputTokens": 15}}),
        ],
    );
    receipts.create_run(&r1, &[req1]).await.unwrap();

    // Run 2: reused-only agent eval -> must NOT be counted as executed
    let r2 = fixture_run("run-2", &repo, &state, "GREEN", "2026-12-05T04:00:00Z");
    let req2 = agent_request(
        "run-2",
        "app/check",
        &repo,
        Some(("run-1", "run-1-app-check")),
        vec![],
    );
    receipts.create_run(&r2, &[req2]).await.unwrap();

    // Run 3: open RUNNING run -> counted live, NOT persisted into run_eval_usage
    let r3 = fixture_run("run-3", &repo, &state, "RUNNING", "2026-12-05T05:00:00Z");
    let req3 = agent_request(
        "run-3",
        "docs/check",
        &repo,
        None,
        vec![
            serde_json::json!({"model": "gpt-6", "usage": {"inputTokens": 10, "outputTokens": 5}}),
        ],
    );
    receipts.create_run(&r3, &[req3]).await.unwrap();

    // Run 4: runtime-only run -> executed.agent == 0 -> excluded
    let r4 = fixture_run("run-4", &repo, &state, "GREEN", "2026-12-05T06:00:00Z");
    let req4 = crate::test_request::request(
        "app/lint",
        "GREEN",
        serde_json::json!({"id": "run-4-app-lint", "runId": "run-4", "cwd": repo}),
    )
    .request
    .as_ref()
    .clone();
    receipts.create_run(&r4, &[req4]).await.unwrap();
    drop(receipts);

    let now = time::OffsetDateTime::parse(
        "2026-12-05T12:00:00Z",
        &time::format_description::well_known::Rfc3339,
    )
    .unwrap();
    let expected = {
        let mut items = Vec::new();
        for id in ["run-1", "run-2", "run-3", "run-4"] {
            let view = crate::store::read_run_snapshot(&state, id).await.unwrap();
            if let Some(spent) = RunSpent::of(&view, now) {
                items.push(spent);
            }
        }
        sum(&items, crate::platform::local_day(now))
    };

    let reader1 = EvalUsageReader::default();
    let first = reader1.read(&state, now, 30).await.unwrap();
    assert_eq!(first, expected);

    // Check SQLite cache contents: terminal runs 1, 2, 4 cached; open run 3 NOT cached.
    let db = rusqlite::Connection::open(state.join(crate::store::DATABASE)).unwrap();
    let mut cached_ids: Vec<String> = db
        .prepare("SELECT run_id FROM run_eval_usage ORDER BY run_id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    cached_ids.sort();
    assert_eq!(cached_ids, vec!["run-1", "run-2", "run-4"]);
    drop(db);

    // Fresh reader (simulating app restart) reads identically from cache + open run.
    let reader2 = EvalUsageReader::default();
    let second = reader2.read(&state, now, 30).await.unwrap();
    assert_eq!(second, expected);
}

#[tokio::test]
async fn reader_succeeds_when_state_database_is_read_only() {
    let root = crate::test_os::tempdir();
    let repo = root.path().join("shop");
    let state = root.path().join("state");
    std::fs::create_dir(&repo).unwrap();
    let receipts = crate::store::OwnedReceipts::open(&state, &repo)
        .await
        .unwrap();
    let r1 = fixture_run("run-ro-1", &repo, &state, "GREEN", "2026-12-05T03:00:00Z");
    let req1 = agent_request(
        "run-ro-1",
        "app/check",
        &repo,
        None,
        vec![serde_json::json!({"model": "gpt-6", "usage": {"totalTokens": 77}})],
    );
    receipts.create_run(&r1, &[req1]).await.unwrap();
    drop(receipts);

    let db_path = state.join(crate::store::DATABASE);
    let mut perms = std::fs::metadata(&db_path).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&db_path, perms).unwrap();

    let now = time::OffsetDateTime::parse(
        "2026-12-05T12:00:00Z",
        &time::format_description::well_known::Rfc3339,
    )
    .unwrap();
    let reader = EvalUsageReader::default();
    let usage = reader.read(&state, now, 30).await.unwrap();
    assert_eq!(usage.projects.len(), 1);
    assert_eq!(usage.projects[0].spent.runs, 1);
    assert_eq!(usage.projects[0].spent.tokens, Some(77));

    #[expect(
        clippy::permissions_set_readonly_false,
        reason = "restore temp file permissions before TempDir cleanup"
    )]
    {
        let mut restore = std::fs::metadata(&db_path).unwrap().permissions();
        restore.set_readonly(false);
        let _ = std::fs::set_permissions(&db_path, restore);
    }
}
