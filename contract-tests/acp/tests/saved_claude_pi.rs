//! Built-in saved-session guarantees through an admitted, typed ACP Connection.

#[path = "support/saved_process.rs"]
mod platform;

use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use artifactize_acp::{
    AgentId, ContentBlock, Inventory, MessageRole, PromptCapabilities, State, catalog,
    transport::{
        Connection, McpServer, PromptFrame, SessionEvent, StopReason, VerifiedAcpLaunch,
        verify_launch,
    },
    trust,
};
use serde_json::{Value, json};

const LIVE: &str = "bd0b530e-49df-4209-bf94-eab342a728f9";
const COLD: &str = "cd2b0a3c-da51-4b34-a71c-a6310ca96eac";
const FOREIGN: &str = "f3afbe6a-1129-4c6a-b9dd-93c1e862f7ea";
const PI: &str = "77f9b228-35b4-4aef-a272-fa46c5d3ddf4";
const LONG_PI: &str = "a25012a1-31a7-43a5-98ef-f0f429ad6e54";
const DEADLINE: Duration = Duration::from_secs(30);

#[test]
fn claude_forks_a_live_terminal_session_and_resumes_a_cold_one() {
    native_case("claude");
}

#[test]
fn pi_reopens_its_native_session_and_cold_resume_does_not_replay() {
    native_case("pi");
}

fn native_case(agent: &str) {
    let root = tempfile::tempdir().unwrap();
    let workspace = dir(&root.path().join("workspace"));
    let tools = dir(&root.path().join("tools"));
    let config = dir(&root.path().join("native-config"));
    let pi_store = dir(&workspace.join(".pi").join("visible-sessions"));
    let home = dir(&root.path().join("home"));
    let probes = dir(&root.path().join("probes"));
    copy_image(env!("CARGO_BIN_EXE_acp-contract-agent"), &tools, agent);
    // Give a separate adapter install or launch a canary to hit, not a network or real CLI.
    for name in [
        "claude-acp",
        "claude-agent-acp",
        "pi-acp",
        "fixture-relay",
        "npm",
        "npx",
        "bunx",
        "uvx",
    ] {
        copy_image(env!("CARGO_BIN_EXE_acp-contract-decoy"), &tools, name);
    }
    let mut child = Command::new(std::env::current_exe().unwrap());
    platform::isolated_home_and_temp(&mut child, &home, &probes);
    if agent == "pi" {
        let node = Command::new("node")
            .args(["-p", "process.execPath"])
            .output()
            .expect("Node is a declared test prerequisite");
        assert!(node.status.success());
        child.env(
            "CONTRACT_FIXTURE_NODE",
            String::from_utf8(node.stdout).unwrap().trim(),
        );
    }
    if agent == "claude" {
        let (field, token) = platform::claude_birth();
        child.env("CONTRACT_LIVE_PID", std::process::id().to_string());
        child.env("CONTRACT_LIVE_FIELD", field);
        child.env("CONTRACT_LIVE_TOKEN", token);
    }
    let output = child
        .args(["--ignored", "--exact", "saved_sessions_from_native_cli"])
        .current_dir(&workspace)
        .env("PATH", &tools)
        .env("CONTRACT_SAVED_AGENT", agent)
        .env("CONTRACT_SAVED_ROOT", root.path())
        .env("ARTIFACTIZE_STATE_HOME", root.path().join("verify-profile"))
        .env("CLAUDE_CONFIG_DIR", &config)
        .env("PI_CODING_AGENT_DIR", &config)
        .env_remove("PI_CODING_AGENT_SESSION_DIR")
        .env("CONTRACT_SAVED_STORE", &pi_store)
        .env("OBSERVATIONS", root.path().join("events.jsonl"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{agent} native saved sessions:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn dir(path: &Path) -> PathBuf {
    fs::create_dir_all(path).unwrap();
    path.to_owned()
}

fn copy_image(built: &str, directory: &Path, name: &str) {
    let built = Path::new(built);
    let path = if built.is_file() {
        built.to_owned()
    } else {
        // Cross-built fixture executables are shipped beside the runner, not at the host path.
        std::env::current_exe()
            .unwrap()
            .with_file_name(built.file_name().unwrap())
    };
    fs::copy(
        path,
        directory.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)),
    )
    .unwrap();
}

#[tokio::test]
#[ignore = "a subprocess isolates CLI lookup and each native configuration directory"]
async fn saved_sessions_from_native_cli() {
    tokio::time::timeout(DEADLINE, async {
        let root = PathBuf::from(std::env::var_os("CONTRACT_SAVED_ROOT").unwrap());
        let workspace = root.join("workspace");
        let config = root.join("native-config");
        let home = root.join("home");
        let tools = root.join("tools");
        let state = State::at(&root.join("state"));
        let agent: AgentId = std::env::var("CONTRACT_SAVED_AGENT").unwrap().parse().unwrap();
        let events = root.join("events.jsonl");

        match agent.as_str() {
            "claude" => create_claude_store(&config, &home, &workspace),
            "pi" => create_pi_store(&config, &workspace),
            _ => unreachable!("fixture case must name a built-in agent"),
        }
        let original = [&config, &home, &workspace].map(|path| snapshot(path));
        let installed_tools: Vec<_> = fs::read_dir(&tools).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        let admission = verify_launch(&state, &workspace, &agent).unwrap();
        let requirement = admission.err().expect(
            "ACP-SAVED-SESSIONS: existing native project trust cannot replace Workspace Trust",
        );
        assert!(!events.exists(), "ACP-TRUST: no CLI before explicit consent");
        trust::grant_trust(&state, Some(&workspace), agent.clone(), requirement.scope, requirement.fingerprint)
            .await.unwrap();
        let launch = verify_launch(&state, &workspace, &agent).unwrap().unwrap();
        match agent.as_str() {
            "claude" => claude(&launch, &workspace, &events).await,
            "pi" => pi(&launch, &workspace, &events, &workspace.join(".pi").join("visible-sessions")).await,
            _ => unreachable!("fixture case must name a built-in agent"),
        }
        let after = [&config, &home, &workspace].map(|path| snapshot(path));
        assert_eq!(original, after, "ACP-SAVED-SESSIONS: adapters do not write hook/configuration files");
        assert!(observations(&events).iter().all(|event| event["detail"] != "decoy fixture"),
            "ACP-BUILT-IN-CHAT: the bridge never starts a separate ACP adapter or invokes an installer");
        assert!(catalog::list_catalog(&state, Some(&workspace)).unwrap().iter().all(|entry| entry.registry.is_none()),
            "ACP-BUILT-IN-CHAT: opening the built-in does not install a Registry adapter");
        assert_eq!(
            fs::read_dir(tools).unwrap().map(|entry| entry.unwrap().file_name()).collect::<std::collections::BTreeSet<_>>(),
            installed_tools.into_iter().collect(),
            "ACP-BUILT-IN-CHAT: opening the built-in does not install another executable on PATH",
        );
    }).await.unwrap();
}

fn create_claude_store(config: &Path, home: &Path, cwd: &Path) {
    let trust = json!({"projects":{(cwd.to_str().unwrap()):{"hasTrustDialogAccepted":true}}});
    fs::write(config.join(".claude.json"), trust.to_string()).unwrap();
    fs::write(home.join(".claude.json"), trust.to_string()).unwrap();
    fs::write(
        config.join("settings.json"),
        r#"{"env":{"CONTRACT_NATIVE_SETTING":"keep"}}"#,
    )
    .unwrap();
    fs::write(
        dir(&cwd.join(".claude")).join("settings.local.json"),
        b"{}\n",
    )
    .unwrap();
    // Claude's on-disk project key replaces punctuation in the native cwd spelling with '-'.
    let slug: String = cwd
        .to_str()
        .unwrap()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect();
    let projects = dir(&config.join("projects").join(slug));
    let other = dir(&cwd.parent().unwrap().join("foreign"));
    for (id, directory, title) in [
        (LIVE, cwd, "Terminal Claude"),
        (COLD, cwd, "Cold Claude"),
        (FOREIGN, other.as_path(), "Other folder"),
    ] {
        jsonl(
            &projects.join(format!("{id}.jsonl")),
            [
                json!({"type":"user", "uuid":"root", "parentUuid":null, "cwd":directory, "sessionId":id, "message":{"content":[
                    {"type":"text", "text":"Earlier terminal question"},
                    {"type":"image", "source":{"type":"base64", "media_type":"image/png", "data":"aW1n"}},
                ]}}),
                json!({"type":"user", "uuid":"abandoned", "parentUuid":"root", "message":{"content":"Abandoned direction"}}),
                json!({"type":"assistant", "uuid":"abandoned-reply", "parentUuid":"abandoned", "message":{"id":"old-reply", "content":[{"type":"text", "text":"Abandoned reply"}]}}),
                json!({"type":"assistant", "uuid":"answer", "parentUuid":"root", "message":{"id":"active-reply", "content":[{"type":"text", "text":"Earlier terminal answer"}]}}),
                json!({"type":"assistant", "uuid":"follow-up", "parentUuid":"answer", "message":{"id":"active-follow-up", "content":[{"type":"text", "text":"A separate saved reply"}]}}),
                json!({"type":"system", "subtype":"compact_boundary", "uuid":"boundary", "parentUuid":null, "logicalParentUuid":"follow-up"}),
                json!({"type":"user", "uuid":"summary", "parentUuid":"boundary", "isCompactSummary":true, "message":{"content":"Internal summary"}}),
                json!({"type":"custom-title", "sessionId":id, "customTitle":title}),
            ],
        );
    }
    // A real kernel token sourced from this case's parent, which remains alive throughout it.
    let pid = std::env::var("CONTRACT_LIVE_PID")
        .unwrap()
        .parse::<u32>()
        .unwrap();
    let mut record = json!({"pid":pid, "cwd":cwd, "sessionId":LIVE, "status":"idle"});
    record[std::env::var("CONTRACT_LIVE_FIELD").unwrap()] =
        json!(std::env::var("CONTRACT_LIVE_TOKEN").unwrap());
    fs::write(
        dir(&config.join("sessions")).join(format!("{pid}.json")),
        record.to_string(),
    )
    .unwrap();
}

fn pi_path(directory: &Path, id: &str) -> PathBuf {
    directory.join(format!("2025-01-01T00-00-00-000Z_{id}.jsonl"))
}

fn create_pi_store(config: &Path, cwd: &Path) {
    fs::write(
        config.join("trust.json"),
        json!({(cwd.to_str().unwrap()):true}).to_string(),
    )
    .unwrap();
    fs::write(
        config.join("settings.json"),
        br#"{"sessionDir":"wrong-default"}"#,
    )
    .unwrap();
    let project = dir(&cwd.join(".pi"));
    fs::write(
        project.join("settings.json"),
        br#"{"sessionDir":".pi/visible-sessions"}"#,
    )
    .unwrap();
    // A competing worktree extension must not become the bridge's host-installed relay.
    fs::write(
        dir(&project.join("extensions")).join("chat-plugins.mjs"),
        "throw new Error('workspace extension canary');\n",
    )
    .unwrap();
    let store = project.join("visible-sessions");
    let other = dir(&cwd.parent().unwrap().join("foreign"));
    for (id, directory) in [(PI, cwd), (FOREIGN, other.as_path())] {
        jsonl(
            &pi_path(&store, id),
            [
                json!({"type":"session", "version":3, "cwd":directory, "id":id, "timestamp":"2025-01-01T00:00:00.000Z"}),
                json!({"type":"message", "id":"root", "parentId":null, "message":{"role":"user", "content":[
                    {"type":"text", "text":"Earlier terminal question"},
                    {"type":"image", "mimeType":"image/png", "data":"aW1n"},
                ]}}),
                json!({"type":"message", "id":"abandoned", "parentId":"root", "message":{"role":"user", "content":"Abandoned direction"}}),
                json!({"type":"compaction", "id":"compact", "parentId":"root", "summary":"Internal context"}),
                json!({"type":"message", "id":"answer", "parentId":"compact", "message":{"role":"assistant", "content":[
                    {"type":"text", "text":"Earlier terminal answer"}
                ]}}),
                json!({"type":"message", "id":"follow-up", "parentId":"answer", "message":{"role":"assistant", "content":[
                    {"type":"text", "text":"A separate saved reply"}
                ]}}),
                json!({"type":"session_info", "name":"Terminal Pi"}),
            ],
        );
    }
    let mut file = fs::File::create(pi_path(&store, LONG_PI)).unwrap();
    writeln!(
        file,
        "{}",
        json!({"type":"session", "version":3, "cwd":cwd, "id":LONG_PI})
    )
    .unwrap();
    // One native JSONL record alone is bigger than the ACP or Pi RPC frame limit.
    write!(file, r#"{{"type":"message","id":"giant","parentId":null,"message":{{"role":"assistant","content":[{{"type":"text","text":""#).unwrap();
    let chunk = vec![b'x'; 1024 * 1024];
    for _ in 0..33 {
        file.write_all(&chunk).unwrap();
    }
    writeln!(file, "\"}}]}}}}").unwrap();
    writeln!(file, "{}", json!({"type":"message", "id":"recent", "parentId":"giant", "message":{"role":"user", "content":"Earlier terminal question"}})).unwrap();
    writeln!(file, "{}", json!({"type":"message", "id":"reply", "parentId":"recent", "message":{"role":"assistant", "content":[{"type":"text", "text":"Earlier terminal answer"}]}})).unwrap();
}

fn jsonl(path: &Path, records: impl IntoIterator<Item = Value>) {
    let mut text = records
        .into_iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    text.push('\n');
    fs::write(path, text).unwrap();
}

fn snapshot(directory: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn read(root: &Path, directory: &Path, contents: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(directory).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            let bytes = if kind.is_dir() {
                read(root, &path, contents);
                Vec::new()
            } else {
                fs::read(&path).unwrap()
            };
            contents.insert(path.strip_prefix(root).unwrap().to_owned(), bytes);
        }
    }
    let mut contents = BTreeMap::new();
    read(directory, directory, &mut contents);
    contents
}

fn observations(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn operation(path: &Path, name: &str) -> Vec<Value> {
    observations(path)
        .into_iter()
        .filter_map(|entry| (entry["operation"] == name).then(|| entry["detail"].clone()))
        .collect()
}

async fn claude(launch: &VerifiedAcpLaunch, cwd: &Path, events: &Path) {
    let (mut connection, child) = launch.spawn(cwd, &Inventory::default()).await.unwrap();
    let initialized = connection.initialize().await.unwrap().capabilities;
    assert!(initialized.load_session && initialized.list_sessions && initialized.resume_session);
    assert_eq!(
        initialized.prompt,
        PromptCapabilities {
            image: true,
            audio: false,
            embedded_context: true
        },
        "ACP-PROMPT-CONTENT: the built-in bridge advertises images and files"
    );
    let first = connection.session_list(cwd, None).await.unwrap();
    let titles: BTreeMap<_, _> = first
        .sessions
        .iter()
        .map(|s| (s.id.as_str(), s.title.as_deref()))
        .collect();
    assert_eq!(
        titles,
        BTreeMap::from([(LIVE, Some("Terminal Claude")), (COLD, Some("Cold Claude"))]),
        "ACP-SAVED-SESSIONS: list native Claude sessions by their recorded working directory"
    );
    let loaded = connection.session_replay(LIVE, cwd, &[]).await.unwrap();
    assert_replayed(&loaded.history);
    assert!(!loaded.truncated);
    assert!(
        !events.exists(),
        "loading Claude never starts or forks the CLI"
    );
    let id = loaded.opened.session_id;
    connection.session_close(&id).await.unwrap();
    assert_ne!(
        id, LIVE,
        "ACP-SAVED-SESSIONS: live terminal owner keeps its original ID"
    );
    let fork = connection
        .session_continue(LIVE, loaded.pending_fork.as_deref(), cwd, &[])
        .await
        .unwrap();
    assert_eq!(fork.session_id, id);
    assert_eq!(
        answer(&mut connection, &id).await,
        "Answer from native Claude"
    );
    assert!(
        operation(events, "native-claude")
            .contains(&json!({"from":LIVE, "selected":id, "fork":true})),
        "ACP-SAVED-SESSIONS: the installed CLI forks the original into the reported session ID",
    );
    assert_eq!(
        operation(events, "claude-native-prompt")[0],
        json!({"session":id,"prompt":[
            {"type":"text", "text":"Continue from Chat"},
            {"type":"image", "source":{"type":"base64", "media_type":"image/png", "data":"aW1n"}},
            {"type":"text", "text":"notes.txt"},
            {"type":"text", "text":"\n<context ref=\"notes.txt\">\nAttached notes\n</context>"},
        ]}),
        "ACP-PROMPT-CONTENT: Claude Code receives the image and embedded file as native input"
    );
    drop(connection);
    child.terminate().await;

    let (mut connection, child) = launch.spawn(cwd, &Inventory::default()).await.unwrap();
    connection.initialize().await.unwrap();
    let reopened = connection.session_resume(COLD, cwd, &[]).await.unwrap();
    assert_eq!(
        reopened.session_id, COLD,
        "ACP-SAVED-SESSIONS: closed native conversation continues in place"
    );
    assert_eq!(
        operation(events, "native-claude").last().unwrap(),
        &json!({"from":COLD, "selected":null, "fork":false})
    );
    drop(connection);
    child.terminate().await;
}

async fn pi(launch: &VerifiedAcpLaunch, cwd: &Path, events: &Path, store: &Path) {
    let (mut connection, child) = launch.spawn(cwd, &Inventory::default()).await.unwrap();
    let initialized = connection.initialize().await.unwrap().capabilities;
    assert!(initialized.load_session && initialized.list_sessions && initialized.resume_session);
    assert_eq!(
        initialized.prompt,
        PromptCapabilities {
            image: true,
            audio: false,
            embedded_context: true
        },
        "ACP-PROMPT-CONTENT: the built-in bridge advertises images and files"
    );
    let first = connection.session_list(cwd, None).await.unwrap();
    assert_eq!(
        first.sessions.len(),
        2,
        "ACP-SAVED-SESSIONS: omit unrelated sessions in Pi's shared store"
    );
    let listed = first
        .sessions
        .iter()
        .find(|session| session.id == PI)
        .unwrap();
    assert_eq!(listed.title.as_deref(), Some("Terminal Pi"));
    assert_eq!(listed.cwd, *cwd);
    assert!(connection.session_replay(FOREIGN, cwd, &[]).await.is_err());
    let loaded = connection.session_replay(PI, cwd, &[]).await.unwrap();
    assert_eq!(loaded.opened.session_id, PI);
    assert_replayed(&loaded.history);
    assert!(!loaded.truncated);
    connection.session_close(PI).await.unwrap();
    let long = connection.session_replay(LONG_PI, cwd, &[]).await.unwrap();
    assert!(
        matches!(long.history.as_slice(),
            [SessionEvent::UserMessageChunk { text: user }, SessionEvent::AgentMessageChunk { text: answer }]
            if user == "Earlier terminal question" && answer == "Earlier terminal answer"
        ),
        "ACP-SAVED-SESSIONS: a truncated replay retains the messages that follow the oversized record"
    );
    assert!(
        long.truncated,
        "a skipped oversized native record is reported"
    );
    connection.session_close(LONG_PI).await.unwrap();
    assert!(
        !events.exists(),
        "loading Pi never launches the CLI or switches its session"
    );
    drop(connection);
    child.terminate().await;

    let (mut connection, child) = launch.spawn(cwd, &Inventory::default()).await.unwrap();
    connection.initialize().await.unwrap();
    assert!(
        connection.session_resume(FOREIGN, cwd, &[]).await.is_err(),
        "ACP-SAVED-SESSIONS: a foreign native ID cannot be resumed under the admitted directory"
    );
    assert!(
        operation(events, "pi-switch").is_empty(),
        "a foreign record cannot cause a native switch"
    );
    let program = cwd
        .parent()
        .unwrap()
        .join("tools")
        .join(format!("fixture-relay{}", std::env::consts::EXE_SUFFIX));
    let descriptor = |command, args| McpServer::Stdio {
        name: "workspace tools".into(),
        command,
        args,
        env: vec![artifactize_acp::transport::McpEnv {
            name: "FIXTURE_RELAY_MARKER".into(),
            value: "registered".into(),
        }],
    };
    let argument = "fixture-relay-argument";
    let relay = descriptor(program.clone(), vec![argument.into()]);
    let untrusted = descriptor(cwd.join(".pi/settings.json"), vec![argument.into()]);
    assert!(
        connection
            .session_resume(PI, cwd, &[untrusted])
            .await
            .is_err(),
        "ACP-NO-REPO-CONFIG: refusing a worktree MCP executable before opening Pi"
    );
    let unsupported = descriptor(
        program,
        vec![argument.into(), "fixture-relay-without-builtin-mcp".into()],
    );
    let fresh_unavailable = connection
        .session_new(cwd, std::slice::from_ref(&unsupported), None)
        .await
        .unwrap_err();
    assert!(
        fresh_unavailable
            .to_string()
            .contains("Chat plugins are unavailable in this Pi session"),
        "ACP-PI-PLUGINS: a fresh Pi session must also load its configured MCP integration"
    );
    drop(connection);
    child.terminate().await;
    assert_extensions_cleaned(events, 1);

    let (mut connection, child) = launch.spawn(cwd, &Inventory::default()).await.unwrap();
    connection.initialize().await.unwrap();
    let unavailable = connection
        .session_resume(PI, cwd, &[unsupported])
        .await
        .unwrap_err();
    assert!(
        unavailable
            .to_string()
            .contains("Chat plugins are unavailable in this Pi session"),
        "ACP-PI-PLUGINS: explicit compatibility error if Pi did not load the integration: {unavailable}"
    );
    drop(connection);
    child.terminate().await;

    assert_extensions_cleaned(events, 2);

    let (mut connection, child) = launch.spawn(cwd, &Inventory::default()).await.unwrap();
    connection.initialize().await.unwrap();
    let fresh = connection
        .session_new(cwd, std::slice::from_ref(&relay), None)
        .await
        .unwrap();
    assert_eq!(fresh.session_id, "fresh");
    let extensions = operation(events, "pi-mcp-extension");
    assert_eq!(
        extensions.len(),
        3,
        "ACP-PI-PLUGINS: the fresh session registers its supplied server"
    );
    assert!(Path::new(extensions[2].as_str().unwrap()).is_file());
    drop(connection);
    child.terminate().await;
    assert_extensions_cleaned(events, 3);

    let (mut connection, child) = launch.spawn(cwd, &Inventory::default()).await.unwrap();
    connection.initialize().await.unwrap();
    let reopened = connection.session_resume(PI, cwd, &[relay]).await.unwrap();
    assert_eq!(reopened.session_id, PI);
    assert_eq!(answer(&mut connection, PI).await, "Answer from saved Pi");
    assert!(
        operation(events, "pi-get-messages").is_empty(),
        "ACP-SAVED-SESSIONS: cold Pi resume does not fetch historical messages"
    );
    assert_eq!(
        operation(events, "pi-switch"),
        [json!({"id":PI,"path":pi_path(store, PI)})]
    );
    assert_eq!(
        operation(events, "pi-native-prompt")[0],
        json!({"session":PI,
            "prompt":"Continue from Chat\n[Embedded Context] notes.txt (text/plain)\nAttached notes",
            "images":[{"type":"image", "mimeType":"image/png", "data":"aW1n"}],
        }),
        "ACP-PROMPT-CONTENT: Pi receives the image and embedded file as native input"
    );
    drop(connection);
    child.terminate().await;
    assert_extensions_cleaned(events, 4);
}

fn assert_extensions_cleaned(events: &Path, count: usize) {
    let extensions = operation(events, "pi-mcp-extension");
    assert_eq!(
        extensions.len(),
        count,
        "ACP-PI-PLUGINS: only admitted plugin descriptors reach Pi's extension"
    );
    assert!(
        extensions
            .iter()
            .all(|path| !Path::new(path.as_str().unwrap()).exists()),
        "ACP-PI-PLUGINS: the extension ends with its own child, before another child starts"
    );
}

fn assert_replayed(history: &[SessionEvent]) {
    assert!(
        matches!(history,
        [SessionEvent::UserMessageChunk { text: user },
         SessionEvent::MessageContent { role: MessageRole::User, content: ContentBlock::Image { data: Some(pixels), .. } },
         SessionEvent::AgentMessageChunk { text: answer },
         SessionEvent::NewMessage { role: MessageRole::Agent },
         SessionEvent::AgentMessageChunk { text: follow_up }]
        if user == "Earlier terminal question" && pixels == "aW1n" && answer == "Earlier terminal answer" && follow_up == "A separate saved reply"),
        "ACP-MESSAGE-CONTENT: load retains the user's image and distinct consecutive Claude or Pi replies: {history:?}"
    );
}

async fn answer(connection: &mut Connection, session_id: &str) -> String {
    let prompt = connection
        .start_prompt_with(
            session_id,
            "Continue from Chat",
            &[
                ContentBlock::Image {
                    mime_type: "image/png".into(),
                    data: Some("aW1n".into()),
                    uri: None,
                },
                ContentBlock::Resource {
                    uri: "notes.txt".into(),
                    mime_type: Some("text/plain".into()),
                    text: Some("Attached notes".into()),
                    blob: None,
                    truncated: false,
                },
            ],
        )
        .await
        .unwrap();
    let mut answer = String::new();
    loop {
        match connection
            .next_prompt_frame(prompt, session_id)
            .await
            .unwrap()
        {
            PromptFrame::Update(SessionEvent::AgentMessageChunk { text }) => answer.push_str(&text),
            // What the CLI reports about its session may come with a turn (ACP-SESSION-STATE).
            PromptFrame::Update(
                SessionEvent::CommandsUpdated { .. }
                | SessionEvent::UsageUpdated { .. }
                | SessionEvent::TitleUpdated { .. },
            ) => {}
            PromptFrame::Finished(StopReason::EndTurn) => {
                connection.clear_active_prompt();
                return answer;
            }
            frame => panic!("expected a typed native CLI reply, got {frame:?}"),
        }
    }
}
