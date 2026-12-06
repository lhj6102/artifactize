use super::{
    AgentId, DECOY_IMAGE, Inventory, Path, SessionEvent, State, agent_answer, agent_answer_with,
    copy_image, copy_native, executable_name, make_directory, observations, run_catalog_case_with,
    trust, verify_launch,
};
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
};

use artifactize_acp::{
    ConfigCategory, ConfigSelection, ContentBlock, MessageRole, PromptCapabilities, ToolContent,
    ToolLink, catalog,
    transport::{Connection, McpServer, PromptFrame, QuestionAnswer, StopReason},
};
use serde_json::{Value, json};

mod platform;

const THREAD: &str = "018f28e9-2608-70c4-9db2-a0cefbe2b101";
const QUESTION: &str = "What did we decide from the terminal?";
const REPLY: &str = "The terminal chose the shared app server.";
const CONTINUATION: &str = "Continued the same daemon-owned conversation.";
const FIXTURE_SECRET: &str = "fixture-history-credential";

#[test]
fn codex_reopens_saved_sessions_without_reusing_an_unproven_daemon() {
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
            "toolResult": {"content":[
                {"type":"text", "text":"See the saved guide."},
                {"type":"resource_link", "uri":"notes:saved%2Fguide", "name":"guide",
                 "title":format!("Guide ({FIXTURE_SECRET})")},
                {"type":"resource_link", "uri":format!("notes:private?key={FIXTURE_SECRET}"), "name":"Private"},
            ], "structuredContent":null, "_meta":null},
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
        details("codex-shared-connect").next().is_none(),
        "the terminal daemon cannot prove its startup inputs and must not be reused",
    );
    // Linux has a kernel peer PID for the Unix socket. Elsewhere without that proof
    // the same saved conversation is opened through the admitted stdio process instead.
    let service = if cfg!(target_os = "linux") {
        "codex-owned-socket"
    } else {
        "codex-private-connect"
    };
    assert!(
        details(service).any(|detail| detail == THREAD),
        "ACP-SAVED-SESSIONS: use the admissible shared app server when present, otherwise the verified private process"
    );
    assert_eq!(
        details("codex-attach").collect::<Vec<_>>(),
        [THREAD, "another-saved-thread", "active-terminal-thread"],
        "ACP-SAVED-SESSIONS: only continuation attaches to the native thread"
    );
    assert_eq!(
        details("codex-history").collect::<Vec<_>>(),
        [THREAD, THREAD],
        "ACP-SAVED-SESSIONS: replay reads the boundary and one older page; resume reads neither"
    );
    assert_eq!(
        details("codex-question-cancelled").collect::<Vec<_>>(),
        ["dismiss-question", "stop-question"],
        "ACP-AGENT-QUESTIONS: both actions cancel the specific native request without answers"
    );
    assert_eq!(
        details("codex-native-mcp-decision").collect::<Vec<_>>(),
        ["approved by guardian"],
        "ACP-CODEX-MCP: Codex can decide an eligible tool call without the ACP client"
    );
    assert_eq!(
        details("codex-appended-during-load").collect::<Vec<_>>(),
        ["Appended after replay began"],
        "ACP-SAVED-SESSIONS: the native conversation advances while replay still reads its frozen cursor"
    );
    let recorded = |op| {
        entries
            .iter()
            .filter(move |record| record["operation"] == op)
            .map(|record| &record["detail"])
    };
    let resumed = recorded("codex-attach-process")
        .find(|record| record["id"] == THREAD)
        .unwrap();
    assert_eq!(
        resumed["transport"], service,
        "ACP-SAVED-SESSIONS: attachment goes through the already available, verified shared socket when the host can attest it"
    );
    assert!(
        recorded("codex-history-process").all(|process| *process == resumed["pid"]),
        "ACP-SAVED-SESSIONS: replay and the later attach share the same live, adapter-owned app server"
    );
    assert_mode_requests(workspace.as_path(), &entries);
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

fn assert_mode_requests(workspace: &Path, entries: &[Value]) {
    let records = |operation| {
        entries
            .iter()
            .filter(move |entry| entry["operation"] == operation)
            .map(|entry| &entry["detail"])
    };
    let first = json!({"cwd":workspace, "cursor":null});
    let second = json!({"cwd":workspace, "cursor":"page-two"});
    assert_eq!(
        records("codex-profile-list").collect::<Vec<_>>(),
        [
            &first, &second, &first, &second, &first, &second, &first, &second, &first, &second,
            &first, &second
        ],
        "ACP-CODEX-MODES: discover every profile page for the actual session cwd"
    );
    let configs: Vec<_> = records("codex-config-read").collect();
    assert_eq!(configs.len(), 6);
    assert!(
        configs
            .iter()
            .all(|params| params["cwd"] == json!(workspace))
    );
    let active: Vec<_> = records("codex-probe-start").collect();
    let [active] = active.as_slice() else {
        panic!("a single configured profile start")
    };
    assert_eq!(active["permissions"], "probe-only");
    assert_eq!(active["approvalsReviewer"], "auto_review");
    assert_eq!(
        active["approvalPolicy"],
        json!({"granular":{
            "sandbox_approval":true, "rules":false, "skill_approval":true,
            "request_permissions":true, "mcp_elicitations":false,
        }})
    );
    assert!(active.get("sandbox").is_none());
    assert_eq!(active["runtimeWorkspaceRoots"], json!([active["cwd"]]));
    let probe = entries
        .iter()
        .find(|entry| entry["operation"] == "codex-probe-start")
        .unwrap();
    assert!(
        super::in_allocated_probe(probe, workspace),
        "ACP-PROBES-ISOLATED: Codex discovers models from its allocated probe directory"
    );
    let start: Vec<_> = records("codex-start-settings").collect();
    let [start, selected] = start.as_slice() else {
        panic!("one default start and one start with an allowed active profile")
    };
    assert_eq!(
        selected["permissions"], "fresh-project",
        "ACP-CODEX-MODES: start the workspace in the allowed active profile"
    );
    assert!(selected.get("sandbox").is_none());
    assert_eq!(selected["approvalPolicy"], "on-request");
    assert_eq!(
        selected["approvalsReviewer"], "user",
        "ACP-CODEX-MODES: active profile startup uses the configured approval reviewer before any turn"
    );
    assert_eq!(start["sandbox"], "workspace-write");
    assert_eq!(start["approvalPolicy"], "on-request");
    assert_eq!(start["approvalsReviewer"], "auto_review");
    assert_eq!(
        start["config"]["sandbox_workspace_write"],
        json!({
            "writable_roots": [], "network_access": false,
            "exclude_tmpdir_env_var": false, "exclude_slash_tmp": false,
        })
    );
    assert!(
        records("codex-resume-settings").all(|params| [
            "sandbox",
            "permissions",
            "approvalPolicy",
            "approvalsReviewer"
        ]
        .into_iter()
        .all(|key| params.get(key).is_none())),
        "ACP-CODEX-MODES: no override masks the saved native profile"
    );

    let first_turn = records("codex-turn-settings").next().unwrap();
    let input = first_turn["input"].as_array().unwrap();
    assert_eq!(input.len(), 3);
    assert_eq!(input[0]["text"], "Continue from Chat");
    assert_eq!(
        input[1],
        json!({"type":"image","url":"data:image/png;base64,aW1n"})
    );
    assert_eq!(
        input[2]["text"], "notes.txt\n<context ref=\"notes.txt\">\nAttached notes\n</context>",
        "ACP-PROMPT-CONTENT: Codex receives the image and embedded file as native input"
    );
    let turn_modes: Vec<_> = records("codex-turn-settings")
        .filter(|params| !matches!(params["input"][0]["text"].as_str(), Some("dismiss-question" | "stop-question" | "native-mcp-auto-review")))
        .map(|params| json!({
            "threadId": params["threadId"], "approvalPolicy": params["approvalPolicy"],
            "approvalsReviewer": params["approvalsReviewer"], "sandboxPolicy": params["sandboxPolicy"],
            "permissions": params["permissions"], "runtimeWorkspaceRoots": params["runtimeWorkspaceRoots"],
        }))
        .collect();
    let workspace_write = json!({"type":"workspaceWrite", "writableRoots":[], "networkAccess":false,
        "excludeTmpdirEnvVar":false, "excludeSlashTmp":false});
    let preset = json!({"threadId":"another-saved-thread", "approvalPolicy":"on-request",
        "approvalsReviewer":"auto_review", "sandboxPolicy":workspace_write});
    assert_eq!(
        records("codex-resume-preset").collect::<Vec<_>>(),
        [&preset],
        "ACP-CODEX-MODES: an unavailable saved profile falls back to Auto review on resume"
    );
    let expected = [
        (
            THREAD,
            "untrusted",
            "guardian_subagent",
            Value::Null,
            Some("terminal-project"),
        ),
        (
            "new-thread",
            "on-request",
            "auto_review",
            workspace_write.clone(),
            None,
        ),
        (
            "new-thread",
            "on-request",
            "user",
            json!({"type":"readOnly", "networkAccess":false}),
            None,
        ),
        (
            "new-thread",
            "on-request",
            "user",
            workspace_write.clone(),
            None,
        ),
        (
            "new-thread",
            "never",
            "user",
            json!({"type":"dangerFullAccess"}),
            None,
        ),
        (
            "new-thread",
            "on-request",
            "user",
            Value::Null,
            Some("fresh-project"),
        ),
        (
            "new-thread",
            "on-request",
            "auto_review",
            workspace_write.clone(),
            None,
        ),
        (
            "another-saved-thread",
            "on-request",
            "auto_review",
            workspace_write.clone(),
            None,
        ),
    ]
    .map(|(thread, approval, reviewer, sandbox, profile)| {
        json!({
            "threadId":thread, "approvalPolicy":approval, "approvalsReviewer":reviewer,
            "sandboxPolicy":sandbox, "permissions":profile,
            "runtimeWorkspaceRoots":profile.map(|_| [workspace]),
        })
    });
    assert_eq!(
        turn_modes, expected,
        "ACP-CODEX-MODES: each turn applies its selected mode"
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
    let availability = catalog::probe_agent(&id, state, Some(workspace), true).await;
    let catalog::AgentAvailability::Ready {
        config_options,
        prompt,
        ..
    } = availability
    else {
        panic!("Codex model probe did not succeed: {availability:?}");
    };
    assert_eq!(
        prompt,
        PromptCapabilities {
            image: true,
            audio: false,
            embedded_context: true
        },
        "ACP-PROMPT-CONTENT: Codex advertises images and files in the agent listing"
    );
    assert!(
        config_options
            .iter()
            .any(|option| option.category == ConfigCategory::Model)
    );
    let probe_mode = config_options
        .iter()
        .find(|option| option.category == ConfigCategory::Mode)
        .unwrap();
    assert!(
        probe_mode.current_value.is_empty(),
        "ACP-CODEX-MODES: the isolated workspace cannot pick a workspace session’s mode"
    );
    assert_eq!(
        probe_mode
            .choices
            .iter()
            .map(|choice| choice.value.as_str())
            .collect::<Vec<_>>(),
        ["read-only", "workspace-write", "agent", "agent-full-access"],
        "ACP-CODEX-MODES: presets remain selectable before opening, but not isolated profiles"
    );
    let inventory = Inventory::new([FIXTURE_SECRET.to_owned()]);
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
        .session_replay(&saved.id, workspace, &[])
        .await
        .unwrap();
    assert_eq!(
        loaded.opened.session_id, THREAD,
        "ACP-SAVED-SESSIONS: the replay identifies the original Codex thread"
    );
    assert!(loaded.pending_fork.is_none());
    assert!(!loaded.truncated);
    connection
        .session_close(&loaded.opened.session_id)
        .await
        .unwrap();
    assert!(
        matches!(loaded.history.as_slice(), [
            SessionEvent::UserMessageChunk { text: question },
            SessionEvent::MessageContent { role: MessageRole::User, content: ContentBlock::Image { mime_type, data: Some(image), uri: None } },
            SessionEvent::ToolCall { content, links, .. },
            SessionEvent::AgentMessageChunk { text: answer },
            SessionEvent::NewMessage { role: MessageRole::Agent },
            SessionEvent::AgentMessageChunk { text: follow_up },
        ] if question == QUESTION && answer == REPLY && follow_up == "A separate saved reply"
            && mime_type == "image/png" && image == "aW1n"
            && matches!(content.as_slice(), [
                ToolContent::Content { content: ContentBlock::Text { text, .. } },
                ToolContent::Content { content: ContentBlock::ResourceLink(link) },
            ] if text == "See the saved guide." && links == std::slice::from_ref(link))
            && links == &[ToolLink { uri: "notes:saved%2Fguide".into(), label: Some("Guide ([REDACTED])".into()) }]),
        "ACP-MESSAGE-CONTENT / ACP-REDACTED: replay keeps the user's image, separate replies, and the safe link without the secret-bearing URI: {:?}",
        loaded.history,
    );
    // The first private app server already established a fixed view; continue through it,
    // rather than connecting to the externally started terminal daemon or launching again.
    let resumed = connection
        .session_resume(THREAD, workspace, &[])
        .await
        .unwrap();
    assert_eq!(resumed.session_id, THREAD);
    assert_mode(
        &resumed.config_options,
        "permission-profile:terminal-project",
    );
    assert_eq!(
        agent_answer_with(
            &mut connection,
            THREAD,
            "Continue from Chat",
            &[
                ContentBlock::Image {
                    mime_type: "image/png".into(),
                    data: Some("aW1n".into()),
                    uri: None
                },
                ContentBlock::Resource {
                    uri: "notes.txt".into(),
                    mime_type: Some("text/plain".into()),
                    text: Some("Attached notes".into()),
                    blob: None,
                    truncated: false
                },
            ]
        )
        .await,
        CONTINUATION
    );
    drop(connection);
    process.terminate().await;

    let (mut connection, process) = launch.spawn(workspace, &inventory).await.unwrap();
    connection.initialize().await.unwrap();
    let mcp = McpServer::Stdio {
        name: "chat_fixture".into(),
        command: root.join("tools").join(executable_name("codex")),
        args: vec![],
        env: vec![],
    };
    let mut opened = connection
        .session_new(workspace, std::slice::from_ref(&mcp), None)
        .await
        .unwrap();
    assert_mode(&opened.config_options, "agent");
    for unavailable in [
        "permission-profile::workspace",
        "permission-profile:restricted",
        "permission-profile:other",
    ] {
        assert!(
            connection
                .apply_config_options(&opened, &[mode_selection(unavailable)])
                .await
                .is_err(),
            "ACP-CODEX-MODES: unavailable profiles are not selectable"
        );
    }
    agent_answer(&mut connection, &opened.session_id, "Default mode").await;
    for selected in [
        "read-only",
        "workspace-write",
        "agent-full-access",
        "permission-profile:fresh-project",
        "agent",
    ] {
        let applied = connection
            .apply_config_options(&opened, &[mode_selection(selected)])
            .await
            .unwrap();
        assert_mode(&applied.live_options, selected);
        opened.config_options = applied.live_options;
        mcp_turn(&mut connection, &opened.session_id, selected, root).await;
    }
    assert_eq!(
        agent_answer(
            &mut connection,
            &opened.session_id,
            "native-mcp-auto-review"
        )
        .await,
        CONTINUATION,
        "ACP-CODEX-MCP: a tool approval decided by Codex does not pause Chat for approval"
    );
    for (label, stop) in [("dismiss-question", false), ("stop-question", true)] {
        let turn = connection
            .start_prompt(&opened.session_id, label)
            .await
            .unwrap();
        let PromptFrame::Question(request) = connection
            .next_prompt_frame(turn, &opened.session_id)
            .await
            .unwrap()
        else {
            panic!("expected the pending native question");
        };
        if stop {
            connection.send_cancel(&opened.session_id).await;
        } else {
            assert!(
                connection
                    .send_question_response(request.id, None)
                    .await
                    .unwrap()
            );
        }
        loop {
            match connection
                .next_prompt_frame(turn, &opened.session_id)
                .await
                .unwrap()
            {
                PromptFrame::Finished(reason) => {
                    assert_eq!(
                        reason,
                        if stop {
                            StopReason::Cancelled
                        } else {
                            StopReason::EndTurn
                        }
                    );
                    break;
                }
                PromptFrame::QuestionWithdrawn(_) => {}
                frame => panic!("unexpected frame after dismissing the question: {frame:?}"),
            }
        }
        connection.clear_active_prompt();
    }
    drop(connection);
    process.terminate().await;

    let (mut connection, process) = launch.spawn(workspace, &inventory).await.unwrap();
    connection.initialize().await.unwrap();
    std::fs::write(root.join("preferred-profile"), "").unwrap();
    let preferred = connection.session_new(workspace, &[], None).await.unwrap();
    assert_mode(
        &preferred.config_options,
        "permission-profile:fresh-project",
    );
    std::fs::remove_file(root.join("preferred-profile")).unwrap();
    drop(connection);
    process.terminate().await;

    let (mut connection, process) = launch.spawn(workspace, &inventory).await.unwrap();
    connection.initialize().await.unwrap();
    let resumed = connection
        .session_resume("another-saved-thread", workspace, &[])
        .await
        .unwrap();
    assert_mode(&resumed.config_options, "agent");
    agent_answer(
        &mut connection,
        &resumed.session_id,
        "Resume with an unavailable profile",
    )
    .await;
    drop(connection);
    process.terminate().await;

    let (mut connection, process) = launch.spawn(workspace, &inventory).await.unwrap();
    connection.initialize().await.unwrap();
    let active = connection
        .session_resume("active-terminal-thread", workspace, &[])
        .await
        .unwrap();
    assert_eq!(active.session_id, "active-terminal-thread");
    drop(connection);
    process.terminate().await;

    std::fs::write(root.join("mcp-name-collision"), "").unwrap();
    let (mut connection, process) = launch.spawn(workspace, &inventory).await.unwrap();
    connection.initialize().await.unwrap();
    let collision = connection.session_new(workspace, &[mcp], None).await;
    assert!(
        matches!(&collision, Err(artifactize_acp::Problem::Rpc(error))
        if error.code == -32602
            && error.failure.message.contains("chat_fixture")
            && error.failure.message.contains("both Codex and Chat")),
        "ACP-CODEX-MCP: a native configured server collision is named before opening the thread: {collision:?}"
    );
    drop(connection);
    process.terminate().await;
}

async fn mcp_turn(connection: &mut Connection, session: &str, mode: &str, root: &Path) {
    let turn = connection.start_prompt(session, mode).await.unwrap();
    let mut text = String::new();
    let mut permissions = 0;
    let mut questions = 0;
    let mut withdrawn = None;
    loop {
        match connection.next_prompt_frame(turn, session).await.unwrap() {
            PromptFrame::Permission(request) => {
                permissions += 1;
                assert_eq!(request.title, "Chat Fixture · inspect_workspace");
                let option = match mode {
                    "read-only" | "permission-profile:fresh-project" => "allow_once",
                    "workspace-write" => "reject_once",
                    _ => panic!("ACP-CODEX-MCP: {mode} must not use a Chat MCP permission prompt"),
                };
                connection
                    .send_permission_selected(request.rpc_id, option)
                    .await
                    .unwrap();
            }
            PromptFrame::Question(request) => {
                questions += 1;
                if request.fields[0].question == "Which scope?" {
                    assert!(
                        connection
                            .send_question_response(
                                request.id,
                                Some(&[QuestionAnswer {
                                    choices: vec![],
                                    text: "This checkout".into(),
                                }])
                            )
                            .await
                            .unwrap()
                    );
                } else {
                    assert_eq!(
                        request.fields[0].question,
                        "Should I reuse the previous scope?"
                    );
                    withdrawn = Some(request.id);
                    std::fs::write(root.join("question-shown"), "").unwrap();
                }
            }
            PromptFrame::QuestionWithdrawn(id) => {
                assert_eq!(withdrawn.take(), Some(id));
                assert!(
                    !connection
                        .send_question_response(
                            id,
                            Some(&[QuestionAnswer {
                                choices: vec![],
                                text: "Reply too late".into(),
                            }])
                        )
                        .await
                        .unwrap(),
                    "ACP-AGENT-QUESTIONS: a withdrawn request cannot be answered"
                );
            }
            PromptFrame::Update(SessionEvent::AgentMessageChunk { text: delta }) => {
                text.push_str(&delta)
            }
            PromptFrame::Finished(StopReason::EndTurn) => break,
            other => panic!("unexpected prompt frame: {other:?}"),
        }
    }
    assert_eq!(text, CONTINUATION);
    assert_eq!(
        permissions,
        usize::from(matches!(
            mode,
            "read-only" | "workspace-write" | "permission-profile:fresh-project"
        )),
        "ACP-CODEX-MCP: only user modes received approval cards"
    );
    assert_eq!(
        questions,
        if mode == "workspace-write" { 2 } else { 0 },
        "ACP-AGENT-QUESTIONS: Codex user input is distinct from approval"
    );
    assert!(
        withdrawn.is_none(),
        "ACP-AGENT-QUESTIONS: the native request must settle before turn completion"
    );
}

fn mode_selection(value: &str) -> ConfigSelection {
    ConfigSelection {
        id: "mode".into(),
        category: Some(ConfigCategory::Mode),
        value: value.into(),
    }
}

fn assert_mode(options: &[artifactize_acp::ConfigOption], current: &str) {
    let mode = options
        .iter()
        .find(|option| option.category == ConfigCategory::Mode)
        .unwrap();
    assert_eq!(
        mode.current_value, current,
        "ACP-CODEX-MODES: active offered profile or Auto review"
    );
    let choices: std::collections::BTreeSet<_> = mode
        .choices
        .iter()
        .map(|choice| choice.value.as_str())
        .collect();
    assert_eq!(
        choices,
        [
            "read-only",
            "workspace-write",
            "agent",
            "agent-full-access",
            "permission-profile:fresh-project",
            "permission-profile:terminal-project"
        ]
        .into_iter()
        .collect(),
        "ACP-CODEX-MODES: the four presets and allowed profiles are offered"
    );
}
