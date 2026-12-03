use super::{
    AgentId, DECOY_IMAGE, Inventory, Path, SessionEvent, State, agent_answer, copy_image,
    copy_native, executable_name, make_directory, observations, run_catalog_case_with, trust,
    verify_launch,
};
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
};

use serde_json::json;

mod platform;

const THREAD: &str = "018f28e9-2608-70c4-9db2-a0cefbe2b101";
const QUESTION: &str = "What did we decide from the terminal?";
const REPLY: &str = "The terminal chose the shared app server.";
const CONTINUATION: &str = "Continued the same daemon-owned conversation.";

#[test]
fn codex_saved_sessions_use_the_installed_cli_and_shared_app_server() {
    let root = platform::root();
    let root = root.path();
    let workspace = make_directory(root.join("workspace"));
    let tools = make_directory(root.join("tools"));
    let codex = copy_native("codex", &tools);
    copy_image(&tools.join(executable_name("codex-acp")), DECOY_IMAGE);
    let home = root;
    let log = root.join("events.jsonl");
    artifactize_acp::platform::create_private_dir_all(&home.join("app-server-control")).unwrap();
    let trusted = serde_json::to_string(&workspace).unwrap();
    let config = format!("[projects.{trusted}]\ntrust_level = \"trusted\"\n");
    let hooks = r#"{"hooks":{}}"#;
    std::fs::write(home.join("config.toml"), &config).unwrap();
    std::fs::write(home.join("hooks.json"), hooks).unwrap();
    std::fs::write(
        home.join("terminal-session.json"),
        json!({
            "id": THREAD, "cwd": workspace, "title": "Terminal decision",
            "question": QUESTION, "reply": REPLY, "continuation": CONTINUATION,
        })
        .to_string(),
    )
    .unwrap();

    let mut daemon = Daemon::start(&codex, home, &log);
    run_catalog_case_with(
        "bundled-codex-saved",
        &[&tools],
        root,
        &[
            ("CODEX_HOME", home.to_str().unwrap().into()),
            ("ARTIFACTIZE_ACP_REGISTRY_URL", "http://127.0.0.1:0/".into()),
        ],
    );

    assert!(
        daemon.0.try_wait().unwrap().is_none(),
        "the shared Codex daemon remains running after both Chat connections close"
    );
    let entries = observations(&log);
    let details = |operation| {
        entries
            .iter()
            .filter(move |entry| entry["operation"] == operation)
            .filter_map(|entry| entry["detail"].as_str())
    };
    assert!(
        !details("entry").any(|detail| detail == "decoy fixture"),
        "ACP-BUILT-IN-CHAT: the separate ACP adapter on PATH was not started",
    );
    assert!(
        details("codex-shared-connect").any(|detail| detail == THREAD),
        "ACP-SAVED-SESSIONS: Codex conversations use the terminal's shared control socket",
    );
    assert_eq!(
        details("codex-attach").collect::<Vec<_>>(),
        [THREAD, THREAD]
    );
    assert_eq!(
        details("codex-history").collect::<Vec<_>>(),
        [THREAD],
        "ACP-SAVED-SESSIONS: fresh resume must not replay the history again"
    );
    assert_eq!(details("codex-turn").collect::<Vec<_>>(), [THREAD]);
    assert_eq!(
        std::fs::read_to_string(home.join("config.toml")).unwrap(),
        config,
        "ACP-SAVED-SESSIONS: leave Codex configuration alone"
    );
    assert_eq!(
        std::fs::read_to_string(home.join("hooks.json")).unwrap(),
        hooks,
        "ACP-SAVED-SESSIONS: leave native hooks alone"
    );
    assert!(
        !workspace.join(".codex").join("hooks.json").exists(),
        "ACP-SAVED-SESSIONS: do not install workspace hooks either"
    );
}

struct Daemon(Child);

impl Daemon {
    fn start(codex: &Path, home: &Path, log: &Path) -> Self {
        let mut daemon = Self(
            Command::new(codex)
                .arg("serve-fixture-codex-daemon")
                .current_dir(home)
                .env("CODEX_HOME", home)
                .env("OBSERVATIONS", log)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let mut ready = String::new();
        BufReader::new(daemon.0.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        assert_eq!(
            ready.trim(),
            "ready",
            "the fixture has bound the Codex control socket"
        );
        daemon
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) async fn exercise(root: &Path, workspace: &Path, state: &State) {
    let id: AgentId = "codex".parse().unwrap();
    let consent = verify_launch(state, workspace, &id).unwrap().err().expect(
        "ACP-SAVED-SESSIONS: a trusted native workspace does not grant artifactize Workspace Trust",
    );
    assert_eq!(
        consent
            .fingerprint
            .resolved_executable
            .canonicalize()
            .unwrap(),
        root.join("tools")
            .join(executable_name("codex"))
            .canonicalize()
            .unwrap(),
        "ACP-BUILT-IN-CHAT: consent is for the installed native CLI",
    );
    trust::grant_trust(
        state,
        Some(workspace),
        id.clone(),
        consent.scope,
        consent.fingerprint,
    )
    .await
    .unwrap();
    let launch = verify_launch(state, workspace, &id).unwrap().unwrap();
    let inventory = Inventory::default();
    let (mut connection, process) = launch.spawn(workspace, &inventory).await.unwrap();
    connection.initialize().await.unwrap();
    let listed = connection.session_list(workspace, None).await.unwrap();
    assert_eq!(
        listed.sessions.len(),
        1,
        "ACP-SAVED-SESSIONS: list only the admitted workspace"
    );
    let saved = &listed.sessions[0];
    assert_eq!(saved.id, THREAD);
    assert_eq!(saved.title.as_deref(), Some("Terminal decision"));
    assert_eq!(saved.updated_at.unwrap().unix_timestamp(), 1_700_000_000);
    let more = connection
        .session_list(workspace, listed.next_cursor.as_deref())
        .await
        .unwrap();
    assert_eq!(more.sessions.len(), 1);
    assert_eq!(
        more.sessions[0].title.as_deref(),
        Some("A different terminal session")
    );
    assert!(more.next_cursor.is_none());

    let loaded = connection
        .session_replay(&saved.id, workspace)
        .await
        .unwrap();
    assert_eq!(
        loaded.opened.session_id, THREAD,
        "ACP-SAVED-SESSIONS: attach, do not fork the Codex thread"
    );
    assert!(loaded.pending_fork.is_none());
    assert!(
        matches!(loaded.history.as_slice(), [SessionEvent::UserMessageChunk { text: question }, SessionEvent::AgentMessageChunk { text: answer }] if question == QUESTION && answer == REPLY),
        "ACP-SAVED-SESSIONS: load returns the terminal's typed conversation in order: {:?}",
        loaded.history,
    );
    drop(connection);
    process.terminate().await;

    // Use a fresh ACP connection to make a wire resume observable (not a cached attachment).
    let (mut connection, process) = launch.spawn(workspace, &inventory).await.unwrap();
    connection.initialize().await.unwrap();
    let resumed = connection
        .session_resume(THREAD, workspace, &[])
        .await
        .unwrap();
    assert_eq!(resumed.session_id, THREAD);
    assert_eq!(
        agent_answer(&mut connection, THREAD, "Continue from Chat").await,
        CONTINUATION
    );
    drop(connection);
    process.terminate().await;
}
