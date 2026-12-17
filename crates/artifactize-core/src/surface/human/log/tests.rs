use super::*;
use crate::review::log::{End, Kind, channel};
use serde_json::json;

#[test]
fn artifact_logs_do_not_share_entries_when_only_the_branch_differs() {
    use crate::monitor::live::{Head, Place};
    let reviews = crate::surface::human::Reviews::default();
    let mut events = reviews.take_events().unwrap();
    for name in ["main", "other"] {
        let branch = Place::Git {
            common: "repository".into(),
            head: Head::Branch(name.to_owned().try_into().unwrap()),
        };
        let run = reviews.log().start(
            Key::Artifact {
                repo: "same-worktree".into(),
                branch,
                artifact: "notes".parse().unwrap(),
            },
            "read",
            "notes",
        );
        run.text(Stream::Stdout, name);
        run.end(End::Done);
    }
    let updates = reviews.logged(std::iter::from_fn(|| events.try_recv().ok()).collect());
    assert_eq!(updates.len(), 2);
    for (shown, name) in updates.into_iter().zip(["main", "other"]) {
        let shown = serde_json::to_value(shown).unwrap();
        assert_eq!(shown["key"]["branch"]["branch"], name);
        assert_eq!(shown["entries"].as_array().unwrap().len(), 1);
        assert_eq!(shown["entries"][0]["lines"][0]["text"], name);
    }
}

#[test]
fn a_submission_clears_the_review_log_and_drops_delayed_tool_output() {
    let reviews = crate::surface::human::Reviews::default();
    let mut events = reviews.take_events().unwrap();
    let request: crate::types::RequestId = "run-1-1".parse().unwrap();
    let launched = reviews.log().start(&request, "open", "notes");
    let visible = reviews.logged(vec![events.try_recv().unwrap()]);
    assert_eq!(visible[0].entries.len(), 1);
    let cleared = reviews.clear_log(&request).unwrap();
    assert_eq!(cleared.key, visible[0].key);
    assert!(cleared.entries.is_empty());
    launched.text(Stream::Stdout, "late output\n");
    let _queued = reviews.log().start(&request, "render", "notes");
    assert!(
        reviews
            .logged(vec![events.try_recv().unwrap(), events.try_recv().unwrap()])
            .is_empty()
    );
}

#[test]
fn a_review_log_reaches_the_frontend_with_each_run_its_lines_and_end() {
    let (sink, mut events) = channel();
    let request: crate::types::RequestId = "run-1-1".parse().unwrap();
    let run = sink.start(&request, "open", "notes");
    run.text(Stream::Stdout, "out\n");
    run.text(Stream::Stderr, "err\n");
    run.end(End::Failed("gone".into()));
    let mut log = ToolLog::default();
    while let Ok(mut event) = events.try_recv() {
        // Check the wire timestamp against a fixed instant, not the machine's clock.
        if let Kind::Start { at, .. } = &mut event.kind {
            *at = time::OffsetDateTime::from_unix_timestamp_nanos(1_234_567_890).unwrap();
        }
        log.apply(event);
    }
    let sent = serde_json::to_value(keyed_log(&Key::from(&request), &log)).unwrap();
    assert_eq!(sent["key"], json!({"kind": "review", "request": "run-1-1"}));
    let [entry] = sent["entries"].as_array().unwrap().as_slice() else {
        panic!("{sent}");
    };
    assert_eq!(entry["at"], json!(1234.0));
    assert_eq!(
        (entry["operation"].clone(), entry["artifact"].clone()),
        (json!("open"), json!("notes"))
    );
    assert_eq!(
        entry["lines"],
        json!([{"text": "out", "error": false}, {"text": "err", "error": true}])
    );
    assert_eq!(
        entry["end"],
        json!({"text": "■ error: gone", "error": true})
    );
}
