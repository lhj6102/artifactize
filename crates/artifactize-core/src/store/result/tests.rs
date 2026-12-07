use super::*;

#[test]
fn tagged_results_round_trip_and_reject_unknown_fields() {
    for value in [
        json!({"verdict":"RED","kind":"agent","issues":[{"priority":"P1","reason":"r"}]}),
        json!({"verdict":"GREEN","kind":"human","issues":[]}),
        json!({"verdict":"RED","kind":"human","issues":[{"reason":"fix the title"}]}),
        json!({"verdict":"RED","kind":"runtime","issues":[{"exitCode":2,"reason":"boom"}],"durationMs":12}),
    ] {
        let result = ExecutionResult::try_from(value.clone()).unwrap();
        assert_eq!(result.to_json(), value);
    }
    for invalid in [
        json!({"verdict":"GREEN","kind":"human","issues":[],"approved":true}),
        json!({"verdict":"GREEN","kind":"robot","issues":[]}),
        json!({"verdict":"RED","kind":"runtime","issues":[{"exitCode":"2","reason":"x"}]}),
        json!({"verdict":"GREEN","kind":"runtime","issues":[{"exitCode":1,"reason":"boom"}]}),
        json!({"verdict":"RED","kind":"runtime","issues":[]}),
        json!({"verdict":"RED","kind":"runtime","issues":[{"exitCode":0,"reason":"ok"}]}),
    ] {
        assert!(ExecutionResult::try_from(invalid).is_err());
    }
}

#[test]
fn records_from_before_kinds_read_as_issues() {
    let agent = ExecutionResult::try_from(
            json!({"verdict":"RED","findings":[{"priority":"P2","reason":"a"},{"priority":"P0","reason":"b"}]}),
        )
        .unwrap();
    assert_eq!(
        agent
            .issues()
            .iter()
            .map(|issue| issue.reason.as_str())
            .collect::<Vec<_>>(),
        ["b", "a"]
    );
    let runtime = ExecutionResult::try_from(
            json!({"verdict":"RED","exitCode":7,"durationMs":5,"stdout":"out","stderr":"","truncated":false}),
        )
        .unwrap();
    assert_eq!(
        runtime.to_json(),
        json!({"verdict":"RED","kind":"runtime","issues":[{"exitCode":7,"reason":"out"}],"durationMs":5})
    );
    let human = ExecutionResult::try_from(json!({"verdict":"RED","change":["one","two"]})).unwrap();
    assert_eq!(human.issues().len(), 2);
    let approved = ExecutionResult::try_from(json!({"verdict":"GREEN","approved":true})).unwrap();
    assert_eq!(
        approved,
        ExecutionResult::Human {
            verdict: Verdict::Green,
            issues: Vec::new()
        }
    );
    assert!(ExecutionResult::try_from(json!({"verdict":"RED","stdout":"x"})).is_err());
}

#[test]
fn summaries_keep_exit_codes_and_drop_output() {
    let result =
        RuntimeResult::exited(3, || "secret path /home/x".into(), Duration::from_millis(9));
    assert_eq!(
        ExecutionResult::Runtime(result.summary()).to_json(),
        json!({"verdict":"RED","kind":"runtime","issues":[{"exitCode":3,"reason":"Process exited with code 3."}],"durationMs":9})
    );
    assert_eq!(
        RuntimeResult::exited(0, || unreachable!(), Duration::ZERO).issues(),
        &[]
    );
}

#[test]
fn tails_keep_the_last_whole_lines() {
    assert_eq!(tail("one\ntwo\nthree\n", 100), "one\ntwo\nthree");
    assert_eq!(tail("alpha\nbeta\ngamma", 9), "gamma");
}
