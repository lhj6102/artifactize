use super::*;
use client::{
    Block, Head, Link, Place, Session, Turn, TurnState, View,
    platform::{Listener, Owner, Stream},
    wire::{self, Hello, Welcome},
};
use tokio::{sync::mpsc, time::timeout};

/// Bound a test if the desktop stops reading or emitting notifications.
const DEADLINE: Duration = Duration::from_secs(10);

fn daemon(root: &Path) -> (Chat, Listener) {
    let state = root.join("chat");
    let listener = Owner::take(&state, None).unwrap().listen().unwrap();
    let mut chat = Chat::new(&root.join("verify"), Some(&state));
    chat.client = Ok(client::Client::local(state));
    chat.plugin.set(()).unwrap();
    (chat, listener)
}

async fn request(listener: &mut Listener) -> (Request, Stream) {
    let (_, mut stream) = listener.accept().await.unwrap();
    let hello: Hello = wire::read(&mut stream).await.unwrap();
    assert!((hello.minimum..=hello.maximum).contains(&wire::REVISION));
    wire::write(
        &mut stream,
        &Welcome {
            minimum: wire::REVISION,
            maximum: wire::REVISION,
            revision: Some(wire::REVISION),
        },
    )
    .await
    .unwrap();
    (wire::read(&mut stream).await.unwrap(), stream)
}

async fn replay(mut stream: Stream, view: View, cursor: u64) -> Stream {
    wire::write(
        &mut stream,
        &Reply::ReplayStart {
            session: Box::new(view.session),
            live_config_options: view.live_config_options,
            agent: view.agent,
            handoff_from: view.handoff_from,
            cursor,
        },
    )
    .await
    .unwrap();
    for turn in view.turns {
        wire::write(&mut stream, &Reply::ReplayTurn(Box::new(turn)))
            .await
            .unwrap();
    }
    wire::write(&mut stream, &Reply::ReplayEnd).await.unwrap();
    stream
}

fn session(root: &Path, branch: &str) -> Session {
    Session {
        id: "chat-session".parse().unwrap(),
        title: "Release notes".into(),
        name: None,
        shelf: client::Shelf::Listed,
        worktree: root.join(branch),
        repository: None,
        branch: Place::Git {
            common: root.join("repository"),
            head: Head::Branch(branch.into()),
        },
        label: client::Label::default(),
        target: None,
        view: client::SessionView::Conversation,
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
        running: false,
        waiting_permission: false,
        outcome: None,
        unseen: false,
        unavailable: None,
        mcp: None,
        side_of: None,
    }
}

fn view(session: Session, state: TurnState, blocks: Vec<Block>) -> View {
    View {
        session,
        turns: vec![Turn {
            attachments: Vec::new(),
            user: "Verify release notes".into(),
            blocks,
            state,
        }],
        live_config_options: Vec::new(),
        agent: Default::default(),
        handoff_from: None,
    }
}

#[tokio::test]
async fn a_failed_default_plugin_setup_refuses_send_but_keeps_chat_readable() {
    let root = tempfile::tempdir().unwrap();
    let (mut chat, mut listener) = daemon(root.path());
    chat.plugin = tokio::sync::OnceCell::new();
    chat.cli = Ok(root.path().join("artifactize"));
    let shown = session(root.path(), "main");
    let id = shown.id.clone();
    let server = async {
        let (call, mut stream) = request(&mut listener).await;
        assert!(matches!(call, Request::Plugins));
        wire::write(&mut stream, &Reply::Plugins(Vec::new()))
            .await
            .unwrap();
        let (call, mut stream) = request(&mut listener).await;
        let Request::ConfigurePlugins { plugins } = call else {
            panic!("expected plugin setup")
        };
        assert!(
            plugins
                .iter()
                .any(|plugin| plugin.name == super::super::plugin::NAME)
        );
        wire::write(
            &mut stream,
            &Reply::Failed("Plugin configuration is not writable.".into()),
        )
        .await
        .unwrap();
        // No Send reaches the daemon; the next operation is a transcript read.
        let (call, stream) = request(&mut listener).await;
        assert!(matches!(call, Request::Read { id: asked } if asked == id));
        replay(stream, view(shown, TurnState::Completed, Vec::new()), 1).await;
    };
    let desktop = async {
        let error = chat
            .call(Request::Send {
                id: id.clone(),
                text: "Check this".into(),
                target: None,
                attachments: Vec::new(),
            })
            .await
            .err()
            .expect("Send must be refused");
        assert!(
            error.contains("Artifactize plugin") && error.contains("not writable"),
            "{error}"
        );
        assert_eq!(chat.open(id.clone()).await.unwrap().session.id, id);
    };
    timeout(DEADLINE, async { tokio::join!(server, desktop) })
        .await
        .unwrap();
}

#[tokio::test]
async fn an_attach_replay_refreshes_a_turn_that_finished_after_the_read() {
    let root = tempfile::tempdir().unwrap();
    let (chat, mut listener) = daemon(root.path());
    let finished = session(root.path(), "main");
    let id = finished.id.clone();
    let (send, mut changed) = mpsc::unbounded_channel();
    chat.on_change(move |key| {
        let _ = send.send(key);
    });

    let server = async {
        let mut running = finished.clone();
        running.running = true;
        let (call, stream) = request(&mut listener).await;
        assert!(matches!(call, Request::Read { id: asked } if asked == id));
        replay(stream, view(running, TurnState::Running, Vec::new()), 1).await;

        // The turn settled before Attach took its snapshot. With no later event, the only
        // sign of completion on the attachment is its first replay.
        let settled = view(
            finished,
            TurnState::Completed,
            vec![Block::Text {
                text: "Verification finished.".into(),
            }],
        );
        let (call, stream) = request(&mut listener).await;
        assert!(matches!(call, Request::Attach { id: asked } if asked == id));
        let _attachment = replay(stream, settled.clone(), 3).await;
        let (call, stream) = request(&mut listener).await;
        assert!(matches!(call, Request::Read { id: asked } if asked == id));
        replay(stream, settled, 3).await;
    };
    let desktop = async {
        let first = chat.open(id.clone()).await.unwrap();
        assert!(first.session.running);
        assert_eq!(first.turns[0].state, TurnState::Running);
        assert_eq!(changed.recv().await, Some(session_key(&id)));
        let final_view = chat.open(id.clone()).await.unwrap();
        assert!(!final_view.session.running);
        assert_eq!(final_view.turns[0].state, TurnState::Completed);
        assert!(matches!(
            final_view.turns[0].blocks.as_slice(),
            [Block::Text { text }] if text == "Verification finished."
        ));
    };
    let result = timeout(DEADLINE, async { tokio::join!(server, desktop) }).await;
    chat.close();
    result.unwrap();
}

#[tokio::test]
async fn a_run_can_find_its_session_on_the_new_checkout_without_a_cached_origin() {
    let root = tempfile::tempdir().unwrap();
    let (chat, mut listener) = daemon(root.path());
    let moved = session(root.path(), "release");
    let mut original_checkout = session(root.path(), "main");
    original_checkout.id = "chat-unrelated".parse().unwrap();
    original_checkout.updated_at = "2026-01-02T00:00:00Z".into();
    let id = moved.id.clone();
    let run = "run-before-move".parse().unwrap();
    let server = async {
        let listed = vec![original_checkout.clone(), moved.clone()];
        let (call, mut stream) = request(&mut listener).await;
        assert!(matches!(
            call,
            Request::Sessions {
                worktree: None,
                query: None,
                with_archived: true,
            }
        ));
        wire::write(&mut stream, &Reply::Sessions(listed))
            .await
            .unwrap();

        for session in [original_checkout, moved] {
            let (call, stream) = request(&mut listener).await;
            assert!(matches!(call, Request::Read { id: asked } if asked == session.id));
            let blocks = if session.id == id {
                vec![Block::Links {
                    links: vec![Link {
                        uri: "artifactize:run/run-before-move".into(),
                        label: None,
                    }],
                }]
            } else {
                Vec::new()
            };
            replay(stream, view(session, TurnState::Completed, blocks), 3).await;
        }
    };
    let desktop = async {
        assert!(chat.known_origin(&run).is_none());
        assert!(matches!(
            chat.run_origin(&run).await,
            Some(RunOrigin::Chat { session_id, title })
                if session_id == session_key(&id) && title == "Release notes"
        ));
    };
    timeout(DEADLINE, async { tokio::join!(server, desktop) })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_runs_origin_follows_its_sessions_new_name_and_goes_once_it_is_removed() {
    let root = tempfile::tempdir().unwrap();
    let (chat, mut listener) = daemon(root.path());
    let origin = session(root.path(), "main");
    let id = origin.id.clone();
    let run = "run-of-the-session".parse().unwrap();
    let mut renamed = origin.clone();
    renamed.title = "Checkout rounding".into();
    renamed.name = Some("Checkout rounding".into());
    renamed.shelf = client::Shelf::Archived;
    let server = async {
        let (call, mut stream) = request(&mut listener).await;
        assert!(matches!(
            call,
            Request::Sessions {
                with_archived: true,
                ..
            }
        ));
        wire::write(&mut stream, &Reply::Sessions(vec![origin.clone()]))
            .await
            .unwrap();
        let (call, stream) = request(&mut listener).await;
        assert!(matches!(call, Request::Read { id: asked } if asked == id));
        let links = vec![Block::Links {
            links: vec![Link {
                uri: "artifactize:run/run-of-the-session".into(),
                label: None,
            }],
        }];
        replay(stream, view(origin, TurnState::Completed, links), 3).await;
        // Renamed and archived: listed under its new name, its conversation not read again.
        let (call, mut stream) = request(&mut listener).await;
        assert!(matches!(
            call,
            Request::Sessions {
                with_archived: true,
                ..
            }
        ));
        wire::write(&mut stream, &Reply::Sessions(vec![renamed]))
            .await
            .unwrap();
        // Removed: no session is listed, so none refers to the Run.
        let (call, mut stream) = request(&mut listener).await;
        assert!(matches!(call, Request::Sessions { .. }));
        wire::write(&mut stream, &Reply::Sessions(Vec::new()))
            .await
            .unwrap();
    };
    let desktop = async {
        assert!(matches!(
            chat.run_origin(&run).await,
            Some(RunOrigin::Chat { title, .. }) if title == "Release notes"
        ));
        assert!(matches!(
            chat.run_origin(&run).await,
            Some(RunOrigin::Chat { session_id, title })
                if session_id == session_key(&id) && title == "Checkout rounding"
        ));
        assert!(matches!(
            chat.known_origin(&run),
            Some(RunOrigin::Chat { title, .. }) if title == "Checkout rounding"
        ));
        assert!(chat.run_origin(&run).await.is_none());
        assert!(chat.known_origin(&run).is_none());
    };
    timeout(DEADLINE, async { tokio::join!(server, desktop) })
        .await
        .unwrap();
}
