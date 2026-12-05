use super::*;
use crate::agent::session::{Kind, Recorder, Send};
use artifactize_foundation::platform::private;
use artifactize_provider::auth::providers::{Custom, KeyChange, save_custom};
use client::{Client, Follow, Target, Task, TaskStatus, TurnState, settings::Plugin};
use futures_util::poll;
use rmcp::model;
use serde_json::json;
use std::net::Ipv4Addr;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

/// Shorter than production, but still longer than the periodic state check.
const IDLE: Duration = Duration::from_secs(4);
/// Watchdog against a broken fixture, not a latency assertion.
const WATCHDOG: Duration = Duration::from_secs(15);

fn sessions() -> Request {
    Request::Sessions {
        worktree: None,
        query: None,
        with_archived: false,
    }
}

fn workspace(root: &Path) -> PathBuf {
    let workspace = root.join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    workspace
}

#[tokio::test]
async fn idle_exit_retires_endpoint_and_releases_lease_for_a_successor() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("chat");
    let profile = root.path().join("verify-profile");
    let (daemon, listener) = Daemon::open(&state, Some(&profile)).await.unwrap();
    time::pause();
    let serving = daemon.run(listener, IDLE, pending());
    tokio::pin!(serving);
    assert!(poll!(&mut serving).is_pending());
    time::advance(IDLE - STATE_CHECK).await;
    assert!(poll!(&mut serving).is_pending());
    time::advance(STATE_CHECK).await;
    time::resume();
    time::timeout(WATCHDOG, serving).await.unwrap().unwrap();

    let client = Client::local(state.clone());
    assert!(client.call_if_running(sessions()).await.unwrap().is_none());
    let (successor, listener) = Daemon::open(&state, Some(&profile)).await.unwrap();
    let stop = CancellationToken::new();
    let serving = successor.run(listener, IDLE_LIMIT, stop_on(&stop));
    tokio::pin!(serving);
    assert!(matches!(
        while_serving(&mut serving, client.call_if_running(sessions())).await.unwrap(),
        Some(Reply::Sessions(rows)) if rows.is_empty()
    ));
    stop.cancel();
    time::timeout(WATCHDOG, serving).await.unwrap().unwrap();
}

#[tokio::test]
async fn connected_client_at_idle_deadline_is_served() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("chat");
    let profile = root.path().join("verify-profile");
    let (daemon, listener) = Daemon::open(&state, Some(&profile)).await.unwrap();
    // Connect while the listener is live but before it can poll acceptance. With an
    // already-due idle timer, an available connection gets admitted ahead of shutdown.
    let mut stream = ipc::Endpoint::for_state(&state)
        .unwrap()
        .connect()
        .await
        .unwrap();
    wire::write(
        &mut stream,
        &Hello {
            minimum: wire::REVISION,
            maximum: wire::REVISION,
        },
    )
    .await
    .unwrap();
    let serving = daemon.run(listener, Duration::ZERO, pending());
    tokio::pin!(serving);
    while_serving(&mut serving, async {
        let welcome: Welcome = wire::read(&mut stream).await.unwrap();
        assert_eq!(welcome.revision, Some(wire::REVISION));
        wire::write(&mut stream, &sessions()).await.unwrap();
        assert!(matches!(wire::read::<Reply>(&mut stream).await.unwrap(), Reply::Sessions(rows) if rows.is_empty()));
    }).await;
    drop(stream);
    time::timeout(WATCHDOG, serving).await.unwrap().unwrap();
}

#[tokio::test]
async fn removed_state_retires_the_daemon_even_with_a_client_attached() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("chat");
    let profile = root.path().join("verify-profile");
    let (daemon, listener) = Daemon::open(&state, Some(&profile)).await.unwrap();
    let client = Client::local(state.clone());
    let session = daemon
        .chat
        .create_for_branch(&workspace(root.path()), None, None)
        .await
        .unwrap();
    let serving = daemon.run(listener, IDLE, pending());
    tokio::pin!(serving);
    let mut attachment = while_serving(
        &mut serving,
        client.attach(session.id.as_str().parse().unwrap()),
    )
    .await
    .unwrap();
    assert!(matches!(
        while_serving(&mut serving, attachment.next())
            .await
            .unwrap(),
        Follow::Replay { .. }
    ));
    time::pause();
    time::advance(IDLE * 2).await;
    assert!(poll!(&mut serving).is_pending());
    time::resume();
    assert!(matches!(
        while_serving(&mut serving, client.call_if_running(sessions())).await.unwrap(),
        Some(Reply::Sessions(rows)) if rows.len() == 1
    ));
    time::pause();
    private::remove_tree(&state).unwrap();
    time::advance(STATE_CHECK).await;
    time::resume();
    time::timeout(WATCHDOG, serving).await.unwrap().unwrap();
    assert!(
        time::timeout(WATCHDOG, attachment.next())
            .await
            .unwrap()
            .is_err()
    );
    assert!(!state.exists());
}

#[tokio::test]
async fn running_turn_outlives_the_idle_limit_after_its_client_disconnects() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("chat");
    let profile = root.path().join("verify-profile");
    let provider = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let name: crate::config::CustomBackendName = "idle-test".parse().unwrap();
    save_custom(
        &crate::credentials(&state).unwrap(),
        name.clone(),
        Custom::Endpoint {
            api: crate::llm::EndpointApi::Gemini,
            url: format!("http://{}", provider.local_addr().unwrap())
                .parse()
                .unwrap(),
            key: None,
        },
        KeyChange::None,
    )
    .await
    .unwrap();
    let (arrived, waiting) = oneshot::channel();
    let (release, released) = oneshot::channel();
    let provider = tokio::spawn(gemini_fixture(provider, arrived, released));
    let (daemon, listener) = Daemon::open(&state, Some(&profile)).await.unwrap();
    let stop = CancellationToken::new();
    let serving = daemon.run(listener, IDLE, stop_on(&stop));
    tokio::pin!(serving);
    let client = Client::local(state);
    let id = while_serving(&mut serving, async {
        let Reply::Session(session) = client
            .call(Request::Create {
                workspace: workspace(root.path()),
                branch: None,
                target: Some(Target::Direct {
                    backend: crate::config::DirectBackend::Custom { name },
                    model: "gemini-2.5-flash".parse().unwrap(),
                    effort: None,
                }),
            })
            .await
            .unwrap()
        else {
            panic!("expected a session")
        };
        assert!(matches!(
            client
                .call(Request::Send {
                    id: session.id.clone(),
                    text: "Finish after the gate opens.".into(),
                    target: None,
                    attachments: Vec::new(),
                })
                .await
                .unwrap(),
            Reply::Accepted
        ));
        waiting.await.unwrap();
        session.id
    })
    .await;
    time::pause();
    assert!(poll!(&mut serving).is_pending());
    time::advance(IDLE * 2).await;
    assert!(poll!(&mut serving).is_pending());
    time::resume();
    while_serving(&mut serving, async {
        let Some(Reply::Sessions(rows)) = client.call_if_running(sessions()).await.unwrap() else {
            panic!("the daemon exited during an accepted turn");
        };
        assert!(rows.iter().any(|row| row.id == id && row.running));
        let mut attachment = client.attach(id.clone()).await.unwrap();
        release.send(()).unwrap();
        loop {
            let state = match attachment.next().await.unwrap() {
                Follow::Replay { view, .. } => Some(view.session.running),
                Follow::State { session, .. } => Some(session.running),
                _ => None,
            };
            if state == Some(false) {
                break;
            }
        }
        let Reply::View(view) = client.call(Request::Read { id }).await.unwrap() else {
            panic!("expected conversation")
        };
        assert_eq!(view.turns[0].state, TurnState::Completed);
    })
    .await;
    provider.await.unwrap();
    stop.cancel();
    time::timeout(WATCHDOG, serving).await.unwrap().unwrap();
}

#[tokio::test]
async fn recovered_mcp_task_keeps_daemon_alive_without_a_turn_or_a_client() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("chat");
    let profile = root.path().join("verify-profile");
    let (daemon, listener) = Daemon::open(&state, Some(&profile)).await.unwrap();
    let session = daemon
        .chat
        .create_for_branch(&workspace(root.path()), None, None)
        .await
        .unwrap();
    let mut recorder = Recorder::chat(daemon.chat.owner(), &session.id, 1).unwrap();
    recorder.event(Kind::Send(Send {
        text: Some("Earlier turn".into()),
        ..Send::default()
    }));
    recorder.check_saved().unwrap();
    drop(recorder);
    let shown = Task {
        id: "task-record".into(),
        tool: "fixture_tool".into(),
        status: TaskStatus::Working,
        message: None,
        links: Vec::new(),
        result: None,
    };
    let recorded = "2026-01-01T00:00:00Z";
    let native = model::Task::new("remote-id", model::TaskStatus::Working, recorded, recorded);
    let plugin = Plugin {
        name: "fixture".into(),
        command: root.path().join("temporarily-unavailable"),
        args: Vec::new(),
        env: BTreeMap::new(),
        skills: Vec::new(),
    };
    let journal = daemon
        .chat
        .owner()
        .directory()
        .create_child("mcp-tasks".as_ref())
        .unwrap();
    crate::plugins::save_file(
        &journal,
        "task-record.json".as_ref(),
        &json!({
            "session": session.id,
            "send": 1,
            "workspace": ipc::path_text(&root.path().join("workspace")),
            "plugin": plugin,
            "native": native,
            "shown": shown,
        }),
    )
    .unwrap();
    drop(journal);
    daemon
        .run(listener, IDLE_LIMIT, async { Ok(()) })
        .await
        .unwrap();

    let (daemon, listener) = Daemon::open(&state, Some(&profile)).await.unwrap();
    let stop = CancellationToken::new();
    let serving = daemon.run(listener, IDLE, stop_on(&stop));
    tokio::pin!(serving);
    time::pause();
    assert!(poll!(&mut serving).is_pending());
    time::advance(IDLE * 2).await;
    assert!(poll!(&mut serving).is_pending());
    time::resume();
    let client = Client::local(state);
    let Some(Reply::View(view)) = while_serving(
        &mut serving,
        client.call_if_running(Request::Read {
            id: session.id.as_str().parse().unwrap(),
        }),
    )
    .await
    .unwrap() else {
        panic!("the daemon exited while recovering the Task");
    };
    assert!(!view.session.running);
    assert!(view.turns[0].blocks.iter().any(
        |block| matches!(block, client::Block::Task { task } if task.status == TaskStatus::Working)
    ));
    stop.cancel();
    time::timeout(WATCHDOG, serving).await.unwrap().unwrap();
}

async fn stop_on(stop: &CancellationToken) -> io::Result<()> {
    stop.cancelled().await;
    Ok(())
}

async fn while_serving<T>(
    serving: impl Future<Output = Result<(), String>>,
    action: impl Future<Output = T>,
) -> T {
    tokio::select! {
        result = serving => panic!("daemon shut down during a request: {result:?}"),
        result = time::timeout(WATCHDOG, action) => result.expect("test request stalled"),
    }
}

/// Minimal local provider: list one model, then hold its answer until the test releases it.
async fn gemini_fixture(
    listener: TcpListener,
    arrived: oneshot::Sender<()>,
    released: oneshot::Receiver<()>,
) {
    let mut gate = Some((arrived, released));
    loop {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        let mut line = String::new();
        stream.read_line(&mut line).await.unwrap();
        let models = line.starts_with("GET ");
        let mut length = 0;
        loop {
            line.clear();
            assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
        }
        stream.read_exact(&mut vec![0; length]).await.unwrap();
        let (kind, body) = if models {
            ("application/json", json!({ "models": [{"name": "models/gemini-2.5-flash", "displayName": "Fixture model", "supportedGenerationMethods": ["generateContent"]}] }).to_string())
        } else {
            let (arrived, released) = gate.take().expect("only one completion request");
            arrived.send(()).unwrap();
            released.await.unwrap();
            let response = json!({
                "candidates": [{"content": {"role": "model", "parts": [{"text": "Finished"}]}, "finishReason": "STOP", "index": 0}],
                "usageMetadata": {"promptTokenCount": 6, "candidatesTokenCount": 4, "totalTokenCount": 10},
                "modelVersion": "gemini-2.5-flash",
            });
            ("text/event-stream", format!("data: {response}\n\n"))
        };
        stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        stream.shutdown().await.unwrap();
        if !models {
            return;
        }
    }
}
