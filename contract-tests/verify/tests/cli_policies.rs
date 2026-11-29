use crate::support::{Project, artifact, json_output, runtime, until};
use serde_json::Value;
use std::{collections::BTreeSet, fs};

#[test]
fn released_selection_recursion_execution_cap_and_reuse_only() {
    let project = Project::new();
    let base = artifact("base", &runtime("check", "count"));
    let app = artifact(
        "app",
        &runtime("check", "count")
            .replace("title = \"check\"", "title = \"check\"\n deps = [base]"),
    );
    let other = artifact("unselected", &runtime("check", "red"));
    project.declare(&format!("{base}{app}{other}"));
    fs::write(project.repo.join("evals.txt"), "base/check\napp/check\n").unwrap();
    fs::write(project.repo.join("artifacts.json"), "[\"base\",\"app\"]").unwrap();
    let run = |args: &[&str], exit| {
        let command: Vec<_> = ["verify", "--wait", "--json"]
            .into_iter()
            .chain(args.iter().copied())
            .collect();
        let output = project.run(&command);
        assert_eq!(
            output.status.code(),
            Some(exit),
            "CLI-RELEASED / VE-UNCHANGED: {args:?}: {output:?}"
        );
        json_output(&output)
    };
    let miss = run(&["app/check"], 4);
    assert_eq!(
        miss["status"], "INCOMPLETE",
        "CLI-RELEASED: a single Eval does not execute its prerequisites by default"
    );
    let marker = project.repo.join("runtime-count");
    assert!(!marker.exists());
    let capped = run(
        &[
            "app/check",
            "--recursive",
            "--fingerprint-jobs",
            "1",
            "--max-executions",
            "1",
        ],
        4,
    );
    assert_eq!(request(&capped, "base/check")["status"], "GREEN");
    assert_eq!(request(&capped, "app/check")["status"], "BUDGET_EXHAUSTED");
    assert_eq!(
        fs::read_to_string(&marker).unwrap(),
        "ran\n",
        "CLI-RELEASED: only one fresh execution was allowed"
    );
    let warm = run(&["app/check", "--recursive", "--max-executions", "1"], 0);
    assert_eq!(
        request(&warm, "base/check")["source"]["runId"],
        capped["id"]
    );
    assert_eq!(request(&warm, "app/check")["status"], "GREEN");
    assert_eq!(
        fs::read_to_string(&marker).unwrap(),
        "ran\nran\n",
        "VE-UNCHANGED: a cache hit is not an execution against the cap"
    );
    for selectors in [
        ["--evals", "base/check,app/check"],
        ["--evals-file", "evals.txt"],
        ["--artifacts", "base,app"],
        ["--artifacts-file", "artifacts.json"],
    ] {
        let audit = run(
            &[
                selectors[0],
                selectors[1],
                "--reuse-only",
                "runtime",
                "--max-executions",
                "0",
            ],
            0,
        );
        let selected: BTreeSet<_> = audit["requests"]
            .as_array()
            .unwrap()
            .iter()
            .map(|request| request["evalId"].as_str().unwrap())
            .collect();
        assert_eq!(
            selected,
            BTreeSet::from(["base/check", "app/check"]),
            "CLI-RELEASED: {selectors:?}"
        );
        assert_eq!(request(&audit, "app/check")["source"]["runId"], warm["id"]);
    }
    fs::write(
        project.repo.join("content.txt"),
        "new inputs missing reusable evidence",
    )
    .unwrap();
    let cold = run(&["app/check", "--recursive", "--reuse-only", "runtime"], 4);
    assert_eq!(cold["status"], "INCOMPLETE");
    assert_eq!(
        fs::read_to_string(&marker).unwrap(),
        "ran\nran\n",
        "CLI-RELEASED: reuse-only misses never execute"
    );
}

#[tokio::test]
async fn explicit_jobs_cap_limits_live_execution_but_default_has_no_run_wide_cap() {
    for cap in [None, Some("1")] {
        let project = Project::new();
        let first = artifact("one", &runtime("check", "gate-cli"));
        let second = artifact("two", &runtime("check", "gate-library"));
        project.declare(&format!("{first}{second}"));
        let mut args = vec!["verify", "--all", "--json"];
        if let Some(cap) = cap {
            args.extend(["--jobs", cap]);
        }
        let submission = project.json("CLI-RELEASED", &args);
        let run = submission["run"].as_str().unwrap();
        until(|| async {
            let ready = ["ready-cli", "ready-library"]
                .iter()
                .filter(|marker| {
                    fs::read_to_string(project.repo.join(marker)).is_ok_and(|s| s == "ready")
                })
                .count();
            (ready == if cap.is_some() { 1 } else { 2 }).then_some(())
        })
        .await;
        let audit = project.json("CLI-RELEASED", &["run", "show", run]);
        let states: BTreeSet<_> = audit["requests"]
            .as_array()
            .unwrap()
            .iter()
            .map(|request| request["status"].as_str().unwrap())
            .collect();
        if cap.is_some() {
            assert_eq!(
                states,
                BTreeSet::from(["QUEUED", "RUNNING"]),
                "CLI-RELEASED: the cap queues an otherwise ready eval"
            );
        } else {
            assert_eq!(
                states,
                BTreeSet::from(["RUNNING"]),
                "CLI-RELEASED: both ready evals run by default"
            );
        }
        project.release();
        let outcome = project.json("CLI-RELEASED", &["run", "show", run, "--wait"]);
        assert_eq!(outcome["status"], "GREEN");
        assert!(
            project.repo.join("ready-cli").is_file()
                && project.repo.join("ready-library").is_file(),
            "VE-UNCHANGED: queued work is later started rather than dropped"
        );
    }
}

#[tokio::test]
async fn speculation_starts_runtime_work_before_a_gated_dependency_finishes() {
    let project = Project::new();
    let base = artifact("base", &runtime("check", "gate-cli"));
    let dependent = artifact(
        "app",
        &runtime("check", "gate-library")
            .replace("title = \"check\"", "title = \"check\"\n deps = [base]"),
    );
    project.declare(&format!("{base}{dependent}"));
    let submission = project.json(
        "CLI-RELEASED",
        &["verify", "--all", "--speculate", "--json"],
    );
    let run = submission["run"].as_str().unwrap();
    until(|| async {
        ["ready-cli", "ready-library"]
            .into_iter()
            .all(|marker| fs::read_to_string(project.repo.join(marker)).is_ok_and(|s| s == "ready"))
            .then_some(())
    })
    .await;
    let active = project.json("CLI-RELEASED", &["run", "show", run]);
    for id in ["base/check", "app/check"] {
        assert_eq!(
            request(&active, id)["status"],
            "RUNNING",
            "CLI-RELEASED: {id} starts before the prerequisite settles"
        );
    }
    project.release();
    let settled = project.json("VE-UNCHANGED", &["run", "show", run, "--wait"]);
    assert_eq!(
        settled["status"], "GREEN",
        "VE-UNCHANGED: speculation keeps valid results after the dependency passes"
    );
}

fn request<'a>(run: &'a Value, eval: &str) -> &'a Value {
    run["requests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|request| request["evalId"] == eval)
        .unwrap_or_else(|| panic!("CLI-RELEASED: missing {eval} in {run}"))
}
