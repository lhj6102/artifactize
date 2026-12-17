use super::*;

#[tokio::test]
async fn release_and_quit_can_cancel_a_submission_in_another_window() {
    let jobs = Jobs::default();
    let id = "run-pet-1".parse::<RequestId>().unwrap();
    let job = |number: &str| serde_json::from_str(number).unwrap();
    let submit = jobs
        .begin(
            Caller("pet".into()),
            job("1"),
            vec![id.clone()],
            Action::Finish,
        )
        .unwrap();
    let quit = jobs
        .begin(Caller("main".into()), job("2"), vec![id], Action::Quit)
        .unwrap();
    assert!(submit.cancel.is_cancelled());
    let mut ready = std::pin::pin!(quit.ready());
    assert!(futures_pending(ready.as_mut()).await);
    drop(submit);
    assert!(ready.await.is_ok());
}

#[tokio::test]
async fn cancelling_an_artifact_tool_while_its_checkout_is_resolved_prevents_execution() {
    let reviews = crate::surface::human::Reviews::default();
    let job = serde_json::from_str("1").unwrap();
    let work = reviews.start_artifact(Caller("main".into()), job).unwrap();
    let mut lookup = std::pin::pin!(work.prepare(std::future::pending::<Result<(), Failure>>()));
    assert!(futures_pending(lookup.as_mut()).await);
    reviews.jobs.cancel(Caller("main".into()), job);
    assert_eq!(
        lookup.await,
        Err(Failure::Action("Review action cancelled.".into()))
    );
}

async fn futures_pending(mut future: std::pin::Pin<&mut impl Future>) -> bool {
    std::future::poll_fn(|cx| std::task::Poll::Ready(future.as_mut().poll(cx).is_pending())).await
}

#[tokio::test]
async fn cancel_during_owner_lookup_prevents_admission_and_leaves_the_tool_running() {
    let jobs = Jobs::default();
    let id: RequestId = "run-a-1".parse().unwrap();
    let tool_job: JobId = serde_json::from_str("1").unwrap();
    let submit_job: JobId = serde_json::from_str("2").unwrap();
    let tool = jobs
        .begin(
            Caller("detail".into()),
            tool_job,
            vec![id.clone()],
            Action::Tool,
        )
        .unwrap();
    let mut submit = jobs
        .register(Caller("pet".into()), submit_job, Action::Finish)
        .unwrap();
    jobs.cancel(Caller("pet".into()), submit_job);
    assert!(submit.admit(vec![id.clone()]).is_err());
    assert!(!tool.cancel.is_cancelled());
    drop(submit);
    drop(tool);
    let next = jobs
        .begin(Caller("pet".into()), submit_job, vec![id], Action::Finish)
        .unwrap();
    assert!(next.ready().await.is_ok());
}
