use super::*;

#[tokio::test]
async fn a_late_lookup_cannot_publish_an_earlier_review_selection() {
    let sessions = Sessions::default();
    let generation = Generation::default();
    let applied = Arc::new(Mutex::new(Vec::new()));
    let observed = applied.clone();
    assert!(
        sessions
            .1
            .set(Box::new(move |event| {
                observed
                    .lock()
                    .unwrap()
                    .push(event.request.unwrap().into_inner());
            }))
            .is_ok()
    );
    let first = "run-first-1".parse::<RequestId>().unwrap();
    let latest = "run-latest-1".parse::<RequestId>().unwrap();
    let review = |id: &RequestId| {
        Some(ActiveReview {
            shown: id.clone(),
            owner: id.clone(),
            addresses: Vec::new(),
        })
    };
    let (entered, wait_for_older) = tokio::sync::oneshot::channel();
    let (finish, wait_for_newer) = tokio::sync::oneshot::channel();
    let older = sessions.activate(&generation, Some(&first), async {
        entered.send(()).unwrap();
        wait_for_newer.await.unwrap();
        Ok(review(&first))
    });
    let newer = async {
        wait_for_older.await.unwrap();
        sessions
            .activate(
                &generation,
                Some(&latest),
                std::future::ready(Ok(review(&latest))),
            )
            .await
            .unwrap();
        finish.send(()).unwrap();
    };
    let (stale, ()) = tokio::join!(older, newer);
    stale.unwrap();
    assert_eq!(sessions.active().unwrap().shown, latest);
    assert_eq!(applied.lock().unwrap().as_slice(), &[latest]);
}

fn place(worktree: &str, target: &str, viewer: &str) -> Place {
    Place {
        address: Address {
            worktree: PathBuf::from(worktree),
            checkout: Default::default(),
            artifact: "checkout".parse().unwrap(),
            target: serde_json::from_value(serde_json::json!(target)).unwrap(),
        },
        viewer: viewer.into(),
        scope: viewer::Scope::default(),
    }
}

#[test]
fn a_session_shows_the_same_place_only_for_the_same_worktree_target_and_viewer() {
    let sessions = Sessions::default();
    let first = sessions.remember(place("/work/one", "checkout", "files"));
    let other_worktree = sessions.remember(place("/work/two", "checkout", "files"));
    let again = sessions.remember(place("/work/one", "checkout", "files"));
    let other_viewer = sessions.remember(place("/work/one", "checkout", "markdown"));
    assert!(
        !sessions.same_place(first, other_worktree),
        "a same-named Artifact of another worktree is another place"
    );
    assert!(sessions.same_place(first, again));
    assert!(!sessions.same_place(first, other_viewer));
    sessions.drop_session(again);
    assert!(
        !sessions.same_place(first, again),
        "an ended session shows nothing"
    );
}

#[test]
fn a_detail_viewer_prepared_on_another_branch_is_refused() {
    let worktree = PathBuf::from("checkout");
    let common = PathBuf::from("git-common");
    let requested = live::Place::Git {
        common: common.clone(),
        head: live::Head::Branch("requested".to_owned().try_into().unwrap()),
    };
    let detail = Source::Artifact(requested);
    let mut checkout = crate::repository::Identity {
        common_dir: Some(common),
        worktree_path: Some(worktree.clone()),
        branch: Some("other".into()),
    };
    assert!(matches!(
        detail.check(&worktree, &checkout),
        Err(Failure::Action(_))
    ));
    checkout.branch = Some("requested".into());
    assert_eq!(detail.check(&worktree, &checkout), Ok(()));
}

#[test]
fn a_cancelled_viewer_handoff_never_opens_a_native_window() {
    let (sink, mut events) = log::channel();
    let review: RequestId = "run-1-1".parse().unwrap();
    let run = sink.start(&review, "view", "notes");
    let reviews = crate::surface::human::Reviews::default();
    let job = reviews
        .start_artifact(
            crate::surface::human::Caller::test_main(),
            serde_json::from_str("1").unwrap(),
        )
        .unwrap();
    job.cancel.cancel();
    let pending = PendingLaunch {
        log: run,
        review: Some(review),
        job,
    };
    assert!(
        pending
            .open(|_| panic!("cancelled before opening"))
            .is_err()
    );
    let start = events.try_recv().unwrap();
    let end = events.try_recv().unwrap();
    assert_eq!(end.run, start.run);
    assert_eq!(end.kind, log::Kind::End(log::End::Cancelled));
}

#[test]
fn a_viewer_handoff_reports_the_native_launch_result_on_the_same_log_run() {
    let (sink, mut events) = log::channel();
    let id: RequestId = "run-1-1".parse().unwrap();
    let failure = Failure::Action("Window could not be created.".into());
    for (result, end) in [
        (Err(failure.clone()), log::End::Failed(failure.to_string())),
        (Ok(()), log::End::Launched),
    ] {
        let run = sink.start(&id, "view", "notes");
        let started = events.try_recv().unwrap();
        assert!(matches!(started.kind, log::Kind::Start { .. }));
        assert!(
            events.try_recv().is_err(),
            "preparation never logs a launch"
        );
        assert_eq!(finish_launch(Some(run), result.clone()), result);
        let ended = events.try_recv().unwrap();
        assert_eq!(ended.run, started.run);
        assert_eq!(ended.kind, log::Kind::End(end));
    }
}
