use super::{Error, Owner, Receipts};
use std::{io, time::Duration};

#[tokio::test]
async fn cancelled_await_keeps_owner_until_queued_sqlite_write_finishes() {
    const WATCHDOG: Duration = Duration::from_secs(10);
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let state = root.path().join("chat");
    let owner = Owner::take(&state).unwrap();
    let receipts = Receipts::open(&owner, &workspace).await.unwrap();
    let (started, writing) = tokio::sync::oneshot::channel();
    let (release, released) = std::sync::mpsc::channel();
    let rpc = tokio::spawn(async move {
        receipts
            .connection
            .call(move |db| {
                let write = db.transaction()?;
                started.send(()).unwrap();
                if released.recv().is_ok() {
                    write.execute_batch("CREATE TABLE lease_test (committed INTEGER)")?;
                    write.commit()?;
                }
                Ok::<_, Error>(())
            })
            .await
    });
    tokio::time::timeout(WATCHDOG, writing)
        .await
        .unwrap()
        .unwrap();
    rpc.abort();
    assert!(rpc.await.unwrap_err().is_cancelled());
    drop(owner);
    assert!(matches!(Owner::take(&state), Err(error) if error.kind() == io::ErrorKind::AddrInUse));
    release.send(()).unwrap();
    tokio::time::timeout(WATCHDOG, async {
        loop {
            match Owner::take(&state) {
                Ok(_owner) => break,
                Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                    tokio::task::yield_now().await
                }
                Err(error) => panic!("unexpected ownership failure: {error}"),
            }
        }
    })
    .await
    .unwrap();
}
