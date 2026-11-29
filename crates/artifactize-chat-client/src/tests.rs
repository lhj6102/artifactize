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
