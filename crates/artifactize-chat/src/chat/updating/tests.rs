use super::*;
use futures_util::poll;

#[tokio::test]
async fn waiting_update_gets_the_agent_after_active_readers_but_before_later_readers() {
    let root = tempfile::tempdir().unwrap();
    let owner = Chat::take_owner(&root.path().join("chat"), None).unwrap();
    let chat = Chat::at(owner);
    let claude = "claude".parse().unwrap();
    let alias = "claude-acp".parse().unwrap();
    let pi = "pi".parse().unwrap();
    let active = chat.agent_read(&alias).await.unwrap();
    let lock = chat.agent_access.for_agent(&claude).unwrap();
    let update = lock.write();
    tokio::pin!(update);
    assert!(
        poll!(&mut update).is_pending(),
        "an active turn excludes an update through either name"
    );
    let next = chat.agent_read(&claude);
    let unrelated = chat.agent_read(&pi);
    tokio::pin!(next, unrelated);
    assert!(
        poll!(&mut unrelated).is_ready(),
        "another CLI is not blocked"
    );
    assert!(
        poll!(&mut next).is_pending(),
        "a new turn cannot starve the updater"
    );
    drop(active);
    let updating = update.await;
    assert!(
        poll!(&mut next).is_pending(),
        "no turn begins while the CLI is updating"
    );
    drop(updating);
    assert!(
        poll!(&mut next).is_ready(),
        "turns resume after the updater exits"
    );
}

#[tokio::test]
async fn daemon_shutdown_cancels_an_update_waiting_for_a_live_turn() {
    let root = tempfile::tempdir().unwrap();
    let owner = Chat::take_owner(&root.path().join("chat"), None).unwrap();
    let chat = Chat::at(owner);
    let agent = "claude".parse().unwrap();
    let _active = chat.agent_read(&agent).await.unwrap();
    let shutdown = CancellationToken::new();
    let update = chat.update_agent(&agent, None, &shutdown);
    tokio::pin!(update);
    assert!(poll!(&mut update).is_pending());
    shutdown.cancel();
    assert!(
        matches!(poll!(&mut update), std::task::Poll::Ready(Err(error)) if error.contains("Chat stopped"))
    );
}
