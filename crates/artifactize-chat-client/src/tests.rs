use super::*;
use std::{cell::Cell, future::Future};
use tokio::sync::Notify;

#[tokio::test]
async fn retries_a_lost_handshake_and_a_launch_that_races_lease_release() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("chat");
    let predecessor = platform::Owner::take(&state, None).unwrap();
    let mut old = predecessor.listen().unwrap();
    let first_launch = Notify::new();
    let launches = Cell::new(0);
    let hello = wire::Hello {
        minimum: wire::REVISION,
        maximum: wire::REVISION,
    };
    let connecting = connect_or_start(&state, hello, true, || {
        launches.set(launches.get() + 1);
        match platform::Owner::take(&state, None) {
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                assert_eq!(launches.get(), 1);
                first_launch.notify_one();
                Ok(tokio::spawn(async {}))
            }
            Err(error) => Err(error.into()),
            Ok(owner) => {
                let mut listener = owner.listen()?;
                Ok(tokio::spawn(async move {
                    let (_, mut stream) = listener.accept().await.unwrap();
                    let hello: wire::Hello = wire::read(&mut stream).await.unwrap();
                    wire::write(
                        &mut stream,
                        &wire::Welcome {
                            minimum: hello.minimum,
                            maximum: hello.maximum,
                            revision: Some(wire::REVISION),
                        },
                    )
                    .await
                    .unwrap();
                    assert!(matches!(
                        wire::read::<Request>(&mut stream).await.unwrap(),
                        Request::StopAll
                    ));
                    wire::write(&mut stream, &Reply::Accepted).await.unwrap();
                }))
            }
        }
    });
    tokio::pin!(connecting);
    let closing = async {
        let (_, mut stream) = old.accept().await.unwrap();
        let _: wire::Hello = wire::read(&mut stream).await.unwrap();
        // The endpoint disappeared after connect succeeded but before admitting a request.
        drop(old);
        drop(stream);
        first_launch.notified().await;
    };
    tokio::select! {
        () = closing => {}
        _ = &mut connecting => panic!("connected before the predecessor released its lease"),
    }
    drop(predecessor);
    time::pause();
    time::advance(RELAUNCH_INTERVAL).await;
    time::resume();

    let (mut stream, welcome) = connecting.await.unwrap().unwrap();
    assert_eq!(welcome.revision, Some(wire::REVISION));
    assert_eq!(launches.get(), 2);
    let request = async {
        wire::write(&mut stream, &Request::StopAll).await.unwrap();
        assert!(matches!(
            wire::read::<Reply>(&mut stream).await.unwrap(),
            Reply::Accepted
        ));
    };
    watchdog(request).await;
}

async fn watchdog<T>(test: impl Future<Output = T>) -> T {
    time::timeout(READY_LIMIT, test)
        .await
        .expect("test handshake or reply did not finish")
}

/// A daemon at either revision from before attachments still takes a message, but one
/// that carries attachments is refused before it is written, so nothing is dropped silently.
#[tokio::test]
async fn an_older_daemon_never_receives_a_message_with_attachments() {
    for daemon_revision in [1, 2] {
        attachments_are_refused_by_the_client(daemon_revision).await;
    }
}

async fn attachments_are_refused_by_the_client(daemon_revision: u16) {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("chat");
    let owner = platform::Owner::take(&state, None).unwrap();
    let mut listener = owner.listen().unwrap();
    let old_daemon = tokio::spawn(async move {
        let mut received = Vec::new();
        for _ in 0..2 {
            let (_, mut stream) = listener.accept().await.unwrap();
            let hello: wire::Hello = wire::read(&mut stream).await.unwrap();
            // Older daemons answered with their one revision, if the client spoke it.
            let revision = (hello.minimum..=hello.maximum)
                .contains(&daemon_revision)
                .then_some(daemon_revision);
            let welcome = wire::Welcome {
                minimum: daemon_revision,
                maximum: daemon_revision,
                revision,
            };
            wire::write(&mut stream, &welcome).await.unwrap();
            match wire::read::<Request>(&mut stream).await {
                Ok(request) => {
                    received.push(request);
                    wire::write(&mut stream, &Reply::Accepted).await.unwrap();
                }
                Err(_) => continue,
            }
        }
        received
    });
    let client = Client::local(state);
    let send = |attachments| Request::Send {
        id: "chat-1".parse().unwrap(),
        text: "Look at this".into(),
        target: None,
        attachments,
    };
    let image = ContentBlock::Image {
        mime_type: "image/png".into(),
        data: Some("iVBORw0KGgo=".into()),
        uri: None,
    };
    let refused = watchdog(client.call(send(vec![image]))).await;
    assert!(matches!(&refused, Err(Error::Version(reason)) if reason.contains("older")));
    assert!(matches!(
        watchdog(client.call(send(Vec::new()))).await,
        Ok(Reply::Accepted)
    ));
    let received = watchdog(old_daemon).await.unwrap();
    assert_eq!(
        received.len(),
        1,
        "only the message without attachments reached it"
    );
    assert!(matches!(&received[0], Request::Send { attachments, .. } if attachments.is_empty()));
    drop(owner);
}
