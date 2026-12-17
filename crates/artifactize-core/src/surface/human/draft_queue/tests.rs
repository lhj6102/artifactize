use super::*;

#[tokio::test]
async fn quit_drains_already_accepted_draft_writes_before_closing_admission() {
    let queue = DraftQueue::default();
    let owner: RequestId = "run-owner-1".parse().unwrap();
    let edit = queue
        .enter(async { Ok(vec![owner.clone()]) })
        .await
        .unwrap();
    let mut quit = Box::pin(queue.drain());
    assert!(poll_fn(|cx| Poll::Ready(quit.as_mut().poll(cx).is_pending())).await);
    let mut later = Box::pin(queue.enter(async { Ok(vec![owner.clone()]) }));
    assert!(poll_fn(|cx| Poll::Ready(later.as_mut().poll(cx).is_pending())).await);
    drop(edit);
    let quitting = quit.await;
    assert!(poll_fn(|cx| Poll::Ready(later.as_mut().poll(cx).is_pending())).await);
    drop(quitting);
    assert_eq!(later.await.unwrap().owners, [owner]);
}

#[tokio::test]
async fn submission_waits_for_an_already_admitted_edit_of_its_original_request() {
    let queue = DraftQueue::default();
    let owner: RequestId = "run-owner-1".parse().unwrap();
    let other: RequestId = "run-other-1".parse().unwrap();
    let saved = std::sync::Mutex::new("previous text");
    // The follower's resolution is in flight while another window tries to submit
    // the original. The two references name the same queue after resolution.
    let resolved = tokio::sync::Notify::new();
    let mut edit = Box::pin(queue.enter(async {
        resolved.notified().await;
        Ok(vec![owner.clone()])
    }));
    assert!(poll_fn(|cx| Poll::Ready(edit.as_mut().poll(cx).is_pending())).await);
    let mut submit = Box::pin(queue.enter(async { Ok(vec![owner.clone()]) }));
    assert!(poll_fn(|cx| Poll::Ready(submit.as_mut().poll(cx).is_pending())).await);
    resolved.notify_one();
    let edit = edit.await.unwrap();
    assert!(poll_fn(|cx| Poll::Ready(submit.as_mut().poll(cx).is_pending())).await);
    let independent = queue
        .enter(async { Ok(vec![other.clone()]) })
        .await
        .unwrap();
    assert_eq!(independent.owners, [other]);
    *saved.lock().unwrap() = "text from the pet";
    drop(edit);
    let submit = submit.await.unwrap();
    assert_eq!(submit.owners, [owner]);
    assert_eq!(*saved.lock().unwrap(), "text from the pet");
}
