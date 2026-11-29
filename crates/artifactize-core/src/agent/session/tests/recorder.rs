//! Recorder references, persisted events and notifications expose its recording behavior.
use super::*;
use serde_json::json;
use std::{fs, time::Duration};

fn fixture() -> (tempfile::TempDir, Saving, Request, crate::types::SessionId) {
    let root = crate::test_os::tempdir();
    let saving = Saving {
        state: root.path().into(),
        state_id: "fixture-state".parse().unwrap(),
        producer: "fixture@host".parse().unwrap(),
    };
    let request = crate::monitor::tests::request(
        "app/check",
        "RUNNING",
        json!({"profile":{"kind":"agent","backend":"openai","model":"fixture"}}),
    )
    .request
    .as_ref()
    .clone();
    (root, saving, request, "fixture-session".parse().unwrap())
}

fn expected_reference(
    saving: &Saving,
    request: &Request,
    id: &crate::types::SessionId,
) -> SessionRef {
    SessionRef {
        producer: saving.producer.clone(),
        state: saving.state_id.clone(),
        run_id: request.run_id.clone(),
        request_id: request.id.clone(),
        session_id: id.clone(),
    }
}

#[test]
fn disabled_and_pending_recorders_do_not_create_files_or_references_before_start() {
    let (_root, saving, request, id) = fixture();
    let mut off = Recorder::new(None, &request, &id);
    off.start(Header::default());
    off.message(1, &Message::user("not saved"), false);
    off.event(Kind::End(End::default()));
    off.event(Kind::End(End::default()));
    assert!(off.reference().is_none());
    assert!(!directory(&saving.state).exists());
    let mut pending = Recorder::new(Some(&saving), &request, &id);
    pending.message(1, &Message::user("before header"), false);
    pending.event(Kind::Answer(Answer::Completed("before header".into())));
    pending.event(Kind::End(End::default()));
    assert!(pending.reference().is_none());
    assert!(!directory(&saving.state).exists());
    pending.start(Header::default());
    assert_eq!(
        pending.reference(),
        Some(&expected_reference(&saving, &request, &id))
    );
    let conversation = Conversation::load(&path(&saving.state, &id))
        .unwrap()
        .unwrap();
    assert_eq!(conversation.events().len(), 0);
    assert_eq!(conversation.wire_events()[0]["kind"], "review");
}

#[test]
fn initial_header_is_lazy_authoritative_and_repeated_end_preserves_saved_reference() {
    let (_root, saving, request, id) = fixture();
    let mut recorder = Recorder::new(Some(&saving), &request, &id);
    assert_eq!(recorder.id(), id.as_str());
    recorder.start(Header {
        version: Some(999),
        session_id: Some("wrong".parse().unwrap()),
        producer: Some("wrong@host".parse().unwrap()),
        model: Some("fixture-model".parse().unwrap()),
        ..Header::default()
    });
    let reference = expected_reference(&saving, &request, &id);
    assert_eq!(recorder.reference(), Some(&reference));
    recorder.start(Header {
        model: Some("ignored".parse().unwrap()),
        ..Header::default()
    });
    recorder.message(1, &Message::user("recorded"), false);
    recorder.event(Kind::End(End::Completed(
        serde_json::from_value(json!({"verdict":"GREEN"})).unwrap(),
    )));
    recorder.event(Kind::End(End::default()));
    recorder.event(Kind::Answer(Answer::Completed("after end".into())));
    assert_eq!(recorder.reference(), Some(&reference));
    let conversation = Conversation::load(&path(&saving.state, &id))
        .unwrap()
        .unwrap();
    assert_eq!(conversation.events().len(), 4);
    assert_eq!(conversation.header().version, Some(1));
    assert_eq!(conversation.header().session_id.as_ref(), Some(&id));
    assert_eq!(
        conversation.header().producer.as_ref(),
        Some(&saving.producer)
    );
    assert_eq!(
        conversation.header().model.as_deref(),
        Some("fixture-model")
    );
    assert_eq!(conversation.header().eval_id.as_deref(), Some("app/check"));
    assert!(
        conversation.header_at.is_some() && conversation.wire_events()[0].get("send").is_none()
    );
    assert!(
        conversation
            .events()
            .iter()
            .all(|event| event.at.is_some() && event.send.is_none())
    );
    assert!(matches!(
        &conversation.events()[0].kind,
        Kind::Message(message) if message.turn == 1 && message.message() == &Message::user("recorded")
    ));
    assert!(matches!(
        &conversation.events()[1].kind,
        Kind::End(End::Completed(verdict)) if verdict.verdict == crate::runtime::Verdict::Green
    ));
    assert!(matches!(&conversation.events()[2].kind, Kind::End(_)));
    assert!(matches!(
        &conversation.events()[3].kind,
        Kind::Answer(answer) if answer.text() == Some("after end")
    ));
}

#[test]
fn open_failure_disables_future_events_and_append_does_not_create_missing_files() {
    let (_root, saving, request, id) = fixture();
    fs::write(directory(&saving.state), "directory blocked").unwrap();
    let mut recorder = Recorder::new(Some(&saving), &request, &id);
    recorder.start(Header::default());
    assert!(recorder.reference().is_none());
    assert_eq!(
        fs::read_to_string(directory(&saving.state)).unwrap(),
        "directory blocked"
    );
    fs::remove_file(directory(&saving.state)).unwrap();
    recorder.start(Header::default());
    recorder.message(1, &Message::user("after open failure"), false);
    recorder.event(Kind::End(End::default()));
    recorder.event(Kind::End(End::default()));
    assert!(recorder.reference().is_none());
    assert!(!directory(&saving.state).exists());
    let missing = path(&saving.state, &id);
    assert!(Recorder::append(&saving.state, &missing, &id, 1).is_err());
    assert!(!missing.exists());
}

#[test]
fn followup_has_send_number_no_new_header_and_no_new_saved_review_reference() {
    let (_root, saving, request, id) = fixture();
    let mut review = Recorder::new(Some(&saving), &request, &id);
    review.start(Header::default());
    let reference = review.reference().unwrap().clone();
    review.event(Kind::End(End::default()));
    drop(review);
    let path = path(&saving.state, &id);
    let mut follow = Recorder::append(&saving.state, &path, &id, 7).unwrap();
    follow.start(Header::default());
    follow.event(Kind::Send(Send {
        text: Some("follow".into()),
        ..Send::default()
    }));
    follow.message(2, &Message::user("follow-up message"), false);
    follow.event(Kind::Answer(Answer::Completed("answer".into())));
    assert!(follow.reference().is_none());
    let conversation = Conversation::load(&path).unwrap().unwrap();
    assert_eq!(conversation.events().len(), 4);
    assert_eq!(
        conversation.header().request_id.as_ref(),
        Some(&reference.request_id)
    );
    assert!(conversation.wire_events()[0].get("send").is_none());
    assert!(
        conversation.events()[..1]
            .iter()
            .all(|event| event.send.is_none())
    );
    assert!(
        conversation.events()[1..]
            .iter()
            .all(|event| event.send == Some(7))
    );
}

fn fail_file() -> (tempfile::TempDir, std::path::PathBuf, File) {
    let root = crate::test_os::tempdir();
    let path = root.path().join("read-only-writer");
    fs::write(&path, "unchanged").unwrap();
    let file = File::open(&path).unwrap();
    (root, path, file)
}

#[test]
fn first_header_write_failure_never_promotes_reference_and_later_failure_retains_it() {
    let (_root, saving, request, id) = fixture();
    let mut recorder = Recorder::new(Some(&saving), &request, &id);
    let (_bad_root, bad_path, file) = fail_file();
    recorder.start_file(
        file,
        expected_reference(&saving, &request, &id),
        Header::default(),
    );
    assert!(recorder.reference().is_none());
    recorder.start(Header::default());
    recorder.message(1, &Message::user("after header failure"), false);
    recorder.event(Kind::End(End::default()));
    recorder.event(Kind::End(End::default()));
    assert!(recorder.reference().is_none());
    assert_eq!(fs::read_to_string(&bad_path).unwrap(), "unchanged");
    assert!(!directory(&saving.state).exists());

    let mut review = Recorder::new(Some(&saving), &request, &id);
    review.start(Header::default());
    let reference = expected_reference(&saving, &request, &id);
    let path = path(&saving.state, &id);
    let saved = fs::read(&path).unwrap();
    // Inject an unwritable handle at the I/O boundary; only saved effects are asserted.
    review.state = Recording::Review {
        file: File::open(&path).unwrap(),
        reference: reference.clone(),
    };
    review.event(Kind::End(End::default()));
    assert_eq!(review.reference(), Some(&reference));
    review.start(Header::default());
    review.message(2, &Message::user("after append failure"), false);
    review.event(Kind::End(End::default()));
    review.event(Kind::Answer(Answer::Completed(
        "after append failure".into(),
    )));
    assert_eq!(review.reference(), Some(&reference));
    assert_eq!(fs::read(&path).unwrap(), saved);
    assert_eq!(
        Conversation::load(&path).unwrap().unwrap().events().len(),
        0
    );
    drop(review);

    let mut follow = Recorder::append(&saving.state, &path, &id, 3).unwrap();
    // The follow-up gets the same controlled write fault as the original review.
    follow.state = Recording::FollowUp {
        file: File::open(&path).unwrap(),
        send: 3,
    };
    follow.event(Kind::Answer(Answer::Completed("failed follow-up".into())));
    follow.start(Header::default());
    follow.message(3, &Message::user("after follow-up failure"), false);
    follow.event(Kind::End(End::default()));
    follow.event(Kind::End(End::default()));
    assert!(follow.reference().is_none());
    assert_eq!(fs::read(&path).unwrap(), saved);
}

#[tokio::test]
async fn only_successful_flushed_events_notify_ipc_and_failed_writes_never_notify() {
    use crate::changes::Change;
    use futures_util::FutureExt;
    // A stalled notification is a fixture failure, not an absence/ordering oracle.
    const NOTIFICATION_BOUND: Duration = Duration::from_secs(4);
    let (_root, saving, request, id) = fixture();
    let state = saving.state.clone();
    crate::changes::test_support::subscribed(&state, move |subscription| {
        Box::pin(async move {
            // Retain one publisher so the barrier covers every batch, including transport errors.
            let publisher = crate::changes::Publisher::new(&saving.state);
            assert_eq!(
                tokio::time::timeout(NOTIFICATION_BOUND, subscription.next())
                    .await
                    .unwrap(),
                Change::Resync
            );
            let mut recorder = Recorder::new(Some(&saving), &request, &id);
            recorder.start(Header::default());
            crate::changes::drain().await;
            assert_eq!(
                tokio::time::timeout(NOTIFICATION_BOUND, subscription.next())
                    .await
                    .unwrap(),
                Change::SessionInvalidated(id.clone())
            );
            let path = path(&saving.state, &id);
            assert_eq!(
                Conversation::load(&path).unwrap().unwrap().events().len(),
                0
            );
            recorder.event(Kind::Answer(Answer::Completed("flushed".into())));
            crate::changes::drain().await;
            assert_eq!(
                tokio::time::timeout(NOTIFICATION_BOUND, subscription.next())
                    .await
                    .unwrap(),
                Change::SessionInvalidated(id.clone())
            );
            assert!(matches!(
                &Conversation::load(&path).unwrap().unwrap().events()[0].kind,
                Kind::Answer(answer) if answer.text() == Some("flushed")
            ));
            let reference = expected_reference(&saving, &request, &id);
            let saved = fs::read(&path).unwrap();
            // Inject the failed append without using the recorder's state as a test oracle.
            recorder.state = Recording::Review {
                file: File::open(&path).unwrap(),
                reference: reference.clone(),
            };
            recorder.event(Kind::End(End::default()));
            recorder.event(Kind::End(End::default()));
            assert_eq!(recorder.reference(), Some(&reference));
            assert_eq!(fs::read(&path).unwrap(), saved);

            let mut pending = Recorder::new(Some(&saving), &request, &id);
            pending.event(Kind::End(End::default()));
            let mut off = Recorder::new(None, &request, &id);
            off.start(Header::default());
            off.event(Kind::End(End::default()));
            let (_bad_root, bad_path, file) = fail_file();
            pending.start_file(file, reference, Header::default());
            pending.event(Kind::End(End::default()));
            assert!(pending.reference().is_none());
            assert!(off.reference().is_none());
            assert_eq!(fs::read_to_string(&bad_path).unwrap(), "unchanged");
            assert_eq!(fs::read(&path).unwrap(), saved);
            tokio::time::timeout(
                NOTIFICATION_BOUND,
                crate::changes::test_support::delivered(&publisher),
            )
            .await
            .unwrap();
            // Every earlier batch has its hub Delivered ACK before this separate marker is
            // submitted. Receiving it proves that the subscriber consumed every earlier frame.
            let sentinel: crate::types::SessionId = "after-failed-writes".parse().unwrap();
            publisher.notify(Change::SessionInvalidated(sentinel.clone()));
            tokio::time::timeout(
                NOTIFICATION_BOUND,
                crate::changes::test_support::delivered(&publisher),
            )
            .await
            .unwrap();
            let mut notifications = Vec::new();
            tokio::time::timeout(NOTIFICATION_BOUND, async {
                loop {
                    let change = subscription.next().await;
                    let marker = change == Change::SessionInvalidated(sentinel.clone());
                    notifications.push(change);
                    if marker {
                        break;
                    }
                }
            })
            .await
            .unwrap();
            // Dirty sessions are sorted, not FIFO: the marker can be yielded before an earlier
            // fixture-session notification. Inspect the complete already-delivered set, too.
            while let Some(change) = subscription.next().now_or_never() {
                notifications.push(change);
            }
            assert_eq!(notifications, [Change::SessionInvalidated(sentinel)]);
        })
    })
    .await;
}
