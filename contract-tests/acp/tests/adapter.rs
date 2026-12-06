#[path = "support/platform.rs"]
mod platform;
#[path = "saved_codex/mod.rs"]
mod saved_codex;

use artifactize_acp::{
    AgentCommand, AgentId, ConfigCategory, ConfigKind, ConfigSelection, ContentBlock, ContextUsage,
    Inventory, LaunchError, MessageRole, PlanStepStatus, Problem, PromptCapabilities, State,
    ToolContent, ToolKind, ToolLink, ToolStatus, UsageCost,
    catalog::{self, AgentAvailability, AgentTier, CustomAgent, SecretEnvValue},
    sign_in,
    transport::{
        Connection, McpEnv, McpServer, PromptFrame, SessionEvent, StopReason, VerifiedAcpLaunch,
        verify_launch,
    },
    trust::{self, TrustRequirement},
};
use platform::{
    executable_name, python_runtime, redirect_temporary_directory, write_node_shim, write_npm_shim,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const SECRET: &str = "explicit-contract-secret-880fd";
const DECOY_SECRET: &str = "decoy-contract-secret-00469";
// A valid ACP frame with display fields large enough to exercise output clipping.
const WIDE_FIELD_BYTES: usize = 2 * 1024 * 1024;
// Room for both clipped tool outputs and metadata, but smaller than either raw output.
const MAX_STORED_BYTES: u64 = 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(30);
const SCRIPT_DEADLINE: Duration = Duration::from_secs(90);
const IMAGE: &str = env!("CARGO_BIN_EXE_acp-contract-agent");
const DECOY_IMAGE: &str = env!("CARGO_BIN_EXE_acp-contract-decoy");

fn fixture_image_pin(path: &Path) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(std::fs::read(path).unwrap())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

struct Fixture {
    root: tempfile::TempDir,
    workspace: PathBuf,
    state: PathBuf,
    observations: PathBuf,
    program: PathBuf,
    id: AgentId,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = make_directory(root.path().join("workspace"));
        let state = root.path().join("state");
        let observations = root.path().join("processes.jsonl");
        let tools = make_directory(root.path().join("tools"));
        copy_native("acp-contract-tool", &tools);
        let program = copy_native("contract-agent", root.path());
        let fixture = Self {
            root,
            workspace,
            state,
            observations,
            program,
            id: "contract-agent".parse().unwrap(),
        };
        fixture.save(&fixture.state, fixture.agent()).await;
        fixture
    }

    fn agent(&self) -> CustomAgent {
        let entries = [
            PathBuf::from("relative-entry"),
            self.root.path().join("tools"),
        ]
        .into_iter()
        .chain(parent_path());
        CustomAgent {
            id: self.id.clone(),
            name: "Fixture agent".into(),
            command: self.program.to_str().unwrap().into(),
            args: vec!["--agent=active".into()],
            env: BTreeMap::from([
                (
                    "OBSERVATIONS".into(),
                    self.observations.to_str().unwrap().into(),
                ),
                (
                    "PATH".into(),
                    std::env::join_paths(entries)
                        .unwrap()
                        .into_string()
                        .unwrap(),
                ),
                ("FIXTURE_TOOL".into(), executable_name("acp-contract-tool")),
                ("LAUNCH_CONFIG".into(), "from-user-state".into()),
            ]),
            secret_env_keys: vec![],
            registry: None,
            entrypoint_sha256: Some(fixture_image_pin(&self.program)),
        }
    }

    fn assert_workspace_spawn(&self, expected_turns: usize) {
        let entries = observations(&self.observations);
        let prompts: Vec<_> = entries
            .iter()
            .filter(|entry| entry["operation"] == "prompt")
            .collect();
        assert_eq!(
            prompts.len(),
            expected_turns,
            "ACP-WORKSPACE-SPAWN: observed turns"
        );
        let cwd = self.workspace.canonicalize().unwrap();
        let sessions: Vec<_> = entries
            .iter()
            .filter(|entry| entry["operation"] == "session/new")
            .collect();
        assert_eq!(
            sessions.len(),
            expected_turns,
            "ACP-WORKSPACE-SPAWN: observed session/new requests"
        );
        for session in sessions {
            assert_eq!(
                canonical_json_path(&session["detail"]),
                cwd,
                "ACP-WORKSPACE-SPAWN: session/new cwd"
            );
        }
        for launched in prompts {
            assert_eq!(
                canonical_json_path(&launched["cwd"]),
                cwd,
                "ACP-WORKSPACE-SPAWN: agent cwd"
            );
            assert_eq!(
                canonical_json_path(&launched["detail"]["nativeToolCwd"]),
                cwd,
                "ACP-WORKSPACE-SPAWN: native tool on PATH inherited workspace cwd"
            );
            let path = launched["detail"]["path"]
                .as_str()
                .expect("agent PATH observation");
            assert!(
                std::env::split_paths(std::ffi::OsStr::new(path)).all(|entry| entry.is_absolute()),
                "ACP-WORKSPACE-SPAWN: agent PATH contains a relative entry: {path}"
            );
        }
    }

    fn assert_scrubbed_state(&self) {
        // The authored credential file is input, not output.
        let mut remaining = MAX_STORED_BYTES;
        assert_scrubbed_state(
            &self.state,
            &self.state.join("acp/secrets.json"),
            &mut remaining,
        );
    }

    async fn save(&self, state: &Path, agent: CustomAgent) {
        self.save_with_secret(state, agent, SECRET).await;
    }

    async fn save_with_secret(&self, state: &Path, agent: CustomAgent, secret: &str) {
        catalog::save_custom_agent(
            &State::at(state),
            Some(&self.workspace),
            agent,
            [(
                "CHOSEN_SECRET".into(),
                SecretEnvValue::parse(secret).unwrap(),
            )]
            .into(),
            &[],
        )
        .await
        .unwrap();
    }

    fn requirement(&self, workspace: &Path, agent: &AgentId) -> TrustRequirement {
        verify_launch(&State::at(&self.state), workspace, agent)
            .unwrap()
            .err()
            .expect("ACP-TRUST: explicit consent required")
    }

    async fn grant(&self, requirement: TrustRequirement) {
        trust::grant_trust(
            &State::at(&self.state),
            Some(&self.workspace),
            requirement.agent_id,
            requirement.scope,
            requirement.fingerprint,
        )
        .await
        .unwrap();
    }

    async fn consent(&self) -> VerifiedAcpLaunch {
        let requirement = self.requirement(&self.workspace, &self.id);
        assert!(
            !self.observations.exists(),
            "ACP-TRUST: checking consent does not execute"
        );
        self.grant(requirement).await;
        self.launch()
    }

    fn launch(&self) -> VerifiedAcpLaunch {
        verify_launch(&State::at(&self.state), &self.workspace, &self.id)
            .unwrap()
            .expect("proved launch")
    }
}

fn parent_path() -> Vec<PathBuf> {
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default()
}

fn copy_native(name: &str, dir: &Path) -> PathBuf {
    let path = dir.join(executable_name(name));
    copy_image(&path, IMAGE);
    path
}

fn copy_image(destination: &Path, built: &str) {
    let built = Path::new(built);
    let source = if built.is_file() {
        built.to_owned()
    } else {
        // A cross-built suite runs with its Cargo-built fixture images beside the test binary,
        // since the target OS may not be able to see Cargo's original build-host path.
        std::env::current_exe()
            .unwrap()
            .with_file_name(built.file_name().unwrap())
    };
    std::fs::copy(source, destination).unwrap();
}

fn make_directory(path: PathBuf) -> PathBuf {
    std::fs::create_dir(&path).unwrap();
    path
}

fn observations(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

async fn session(connection: &mut Connection, cwd: &Path) -> String {
    connection.initialize().await.unwrap();
    connection
        .session_new(cwd, &[], None)
        .await
        .unwrap()
        .session_id
}

#[tokio::test]
async fn ordered_typed_updates_are_safe_to_display_and_store() {
    let fixture = Fixture::new().await;
    let launch = fixture.consent().await;
    tokio::time::timeout(DEADLINE, async {
        let (mut connection, process) = launch
            .spawn(&fixture.workspace, &Inventory::default())
            .await
            .unwrap();
        let sid = session(&mut connection, &fixture.workspace).await;
        let prompt = connection.start_prompt(&sid, "display").await.unwrap();
        let mut order = Vec::new();
        let mut text = String::new();
        let mut sizes = Vec::new();
        let mut records = Vec::new();
        loop {
            let frame = connection.next_prompt_frame(prompt, &sid).await.unwrap();
            let record = format!("{frame:?}");
            assert!(!record.contains(SECRET), "ACP-REDACTED: live frame");
            assert!(
                !record.contains("opaque-wire-only-field"),
                "ACP-TYPED-EDGE: wire-only fields do not escape"
            );
            records.push(record);
            match frame {
                PromptFrame::Update(SessionEvent::AgentMessageChunk { text: chunk }) => {
                    // Ordinary text on either side of the split secret identifies the chunks
                    // without depending on how the adapter represents the redaction.
                    order.push(if chunk.starts_with("one ") {
                        "one"
                    } else if chunk.ends_with(" second ") {
                        "second"
                    } else {
                        assert_eq!(chunk, "four", "ACP-ORDER: unexpected message chunk");
                        "four"
                    });
                    text.push_str(&chunk);
                }
                PromptFrame::Update(SessionEvent::Plan { steps }) => {
                    assert_eq!(steps.len(), 1, "ACP-TYPED-EDGE");
                    assert_eq!(steps[0].status, PlanStepStatus::Completed, "ACP-TYPED-EDGE");
                    assert!(steps[0].content.starts_with("two "), "ACP-TYPED-EDGE");
                    order.push("plan");
                }
                PromptFrame::Update(SessionEvent::ToolCall {
                    call_id,
                    title,
                    tool_kind,
                    status,
                    summary,
                    locations,
                    content,
                    ..
                }) => {
                    assert_eq!(title, "three", "ACP-TYPED-EDGE");
                    assert_eq!(summary, "three", "ACP-TYPED-EDGE");
                    assert_eq!(tool_kind, ToolKind::Read, "ACP-TYPED-EDGE");
                    assert_eq!(status, ToolStatus::Completed, "ACP-TYPED-EDGE");
                    assert_eq!(locations[0].line, Some(7), "ACP-TYPED-EDGE");
                    assert_eq!(
                        Path::new(&locations[0].path),
                        Path::new("source.rs"),
                        "ACP-TYPED-EDGE"
                    );
                    assert!(
                        content
                            .iter()
                            .all(|item| !matches!(item, ToolContent::Diff(_))),
                        "ACP-TYPED-EDGE"
                    );
                    let output = texts(&content);
                    assert!(
                        output.starts_with("tool detail"),
                        "ACP-REDACTED: preserve ordinary text"
                    );
                    sizes.push(output.len());
                    order.push(if call_id == "smaller" {
                        "smaller"
                    } else {
                        assert_eq!(call_id, "larger", "ACP-TYPED-EDGE");
                        "larger"
                    });
                }
                PromptFrame::Finished(StopReason::EndTurn) => {
                    order.push("finished");
                    break;
                }
                frame => panic!("unexpected typed frame {frame:?}"),
            }
        }
        assert_eq!(
            order,
            [
                "one", "second", "plan", "smaller", "larger", "four", "finished"
            ],
            "ACP-ORDER"
        );
        assert!(
            text.starts_with("one ") && text.ends_with("four") && !text.contains(SECRET),
            "ACP-REDACTED: reconstructed split text"
        );
        assert_eq!(
            sizes[0], sizes[1],
            "ACP-REDACTED: increasing raw tool output does not increase retained output"
        );
        let saved = fixture.root.path().join("consumer-output");
        std::fs::write(&saved, format!("{text}\n{}", records.join("\n"))).unwrap();
        assert!(
            std::fs::metadata(&saved).unwrap().len() <= MAX_STORED_BYTES,
            "ACP-REDACTED: persisted typed output is bounded"
        );
        let stored = std::fs::read_to_string(saved).unwrap();
        assert!(
            stored.contains("tool detail") && !stored.contains(SECRET),
            "ACP-REDACTED: a consumer can persist the typed output as delivered"
        );
        drop(connection);
        process.terminate().await;
        fixture.assert_scrubbed_state();
        fixture.assert_workspace_spawn(1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn wide_display_frames_follow_agent_order_and_scrub_credentials() {
    let fixture = Fixture::new().await;
    let launch = fixture.consent().await;
    // The fixture generates, transfers and scrubs dozens of MiB in a debug build.
    // Bound a hung process, not how much CPU the parallel suites give this test.
    const WIDE_FRAME_WATCHDOG: Duration = Duration::from_secs(90);
    tokio::time::timeout(WIDE_FRAME_WATCHDOG, async {
        let (mut connection, process) = launch
            .spawn(&fixture.workspace, &Inventory::default())
            .await
            .unwrap();
        let sid = session(&mut connection, &fixture.workspace).await;
        let prompt = connection
            .start_prompt(&sid, &format!("wide {WIDE_FIELD_BYTES}"))
            .await
            .unwrap();
        let mut order = Vec::new();
        let clipped = |field: &str, text: &str| {
            assert!(
                text.len() < WIDE_FIELD_BYTES,
                "ACP-REDACTED: {field} exceeds the display bound"
            );
        };
        let bounded = |field: &str, text: &str| {
            clipped(field, text);
            assert!(
                text.starts_with("fixture "),
                "ACP-TYPED-EDGE: {field} retains its ordinary text"
            );
        };
        let bounded_tool = |call_id: &str,
                            title: &str,
                            summary: &str,
                            locations: &[artifactize_acp::ToolLocation],
                            output: &str,
                            diff: &artifactize_acp::ToolDiff| {
            bounded("tool call ID", call_id);
            bounded("tool title", title);
            bounded("tool summary", summary);
            bounded("tool location", locations[0].path.to_str().unwrap());
            bounded("tool output", output);
            bounded("diff path", diff.path.to_str().unwrap());
            bounded("old diff text", diff.old_text.as_deref().unwrap());
            bounded("new diff text", &diff.new_text);
        };
        loop {
            let frame = connection.next_prompt_frame(prompt, &sid).await.unwrap();
            assert!(
                !format!("{frame:?}").contains(SECRET),
                "ACP-REDACTED: typed frame"
            );
            match frame {
                PromptFrame::Update(SessionEvent::AgentMessageChunk { text }) => {
                    bounded("message", &text);
                    order.push("message");
                }
                PromptFrame::Update(SessionEvent::AgentThoughtChunk { text }) => {
                    bounded("thought", &text);
                    order.push("thought");
                }
                PromptFrame::Update(SessionEvent::Plan { steps }) => {
                    bounded("plan content", &steps[0].content);
                    bounded("plan priority", steps[0].priority.as_deref().unwrap());
                    order.push("plan");
                }
                PromptFrame::Update(SessionEvent::ToolCall {
                    call_id,
                    title,
                    summary,
                    locations,
                    content,
                    ..
                }) => {
                    bounded_tool(
                        &call_id,
                        &title,
                        &summary,
                        &locations,
                        &texts(&content),
                        first_diff(&content),
                    );
                    order.push("tool call");
                }
                PromptFrame::Update(SessionEvent::ToolCallUpdate {
                    call_id,
                    title,
                    summary,
                    locations,
                    content,
                    ..
                }) => {
                    let content = content.unwrap();
                    bounded_tool(
                        &call_id,
                        &title.unwrap(),
                        &summary.unwrap(),
                        &locations.unwrap(),
                        &texts(&content),
                        first_diff(&content),
                    );
                    order.push("tool update");
                }
                PromptFrame::Update(SessionEvent::ConfigOptionsUpdated { options }) => {
                    for option in &options {
                        clipped("config ID", &option.id);
                        for choice in &option.choices {
                            clipped("config choice value", &choice.value);
                        }
                    }
                    let option = options.iter().find(|option| option.id == "mode").unwrap();
                    bounded("config name", &option.name);
                    bounded("config current value", &option.current_value);
                    let choice = option
                        .choices
                        .iter()
                        .find(|choice| choice.value == "visible")
                        .unwrap();
                    bounded("config choice name", &choice.name);
                    bounded(
                        "config choice description",
                        choice.description.as_deref().unwrap(),
                    );
                    order.push("config options");
                }
                PromptFrame::Update(SessionEvent::ModeChanged { mode_id }) => {
                    bounded("mode ID", &mode_id);
                    order.push("mode");
                }
                PromptFrame::Permission(request) => {
                    bounded("permission request label", request.rpc_id.label());
                    bounded("permission title", &request.title);
                    bounded("permission summary", &request.summary);
                    bounded("permission detail", request.detail.as_deref().unwrap());
                    for option in &request.options {
                        clipped("permission option ID", &option.option_id);
                    }
                    let choice = request
                        .options
                        .iter()
                        .find(|option| option.option_id == "no")
                        .unwrap();
                    bounded("permission option name", &choice.name);
                    order.push("permission");
                }
                PromptFrame::Finished(StopReason::EndTurn) => {
                    order.push("finished");
                    break;
                }
                frame => panic!("ACP-ORDER: unexpected prompt frame {frame:?}"),
            }
        }
        assert_eq!(
            order,
            [
                "message",
                "thought",
                "plan",
                "tool call",
                "tool update",
                "config options",
                "permission",
                "mode",
                "finished",
            ],
            "ACP-ORDER: events arrive in the agent's order before turn end"
        );
        drop(connection);
        process.terminate().await;
    })
    .await
    .unwrap();
}

/// The text of a tool call's content, joined.
fn texts(content: &[ToolContent]) -> String {
    content
        .iter()
        .filter_map(|item| match item {
            ToolContent::Content {
                content: ContentBlock::Text { text, .. },
            } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn first_diff(content: &[ToolContent]) -> &artifactize_acp::ToolDiff {
    content
        .iter()
        .find_map(|item| match item {
            ToolContent::Diff(diff) => Some(diff),
            _ => None,
        })
        .expect("a diff")
}

/// A diff of `path` from `old` to `new`, whole.
fn diff(path: &str, old: Option<&str>, new: &str) -> ToolContent {
    ToolContent::Diff(artifactize_acp::ToolDiff {
        path: path.into(),
        old_text: old.map(Into::into),
        new_text: new.into(),
        truncated: false,
    })
}

#[tokio::test]
async fn tool_content_reaches_the_caller_whole_ordered_and_redacted() {
    let fixture = Fixture::new().await;
    let launch = fixture.consent().await;
    tokio::time::timeout(DEADLINE, async {
        let (mut connection, process) = launch
            .spawn(&fixture.workspace, &Inventory::default())
            .await
            .unwrap();
        let sid = session(&mut connection, &fixture.workspace).await;
        let prompt = connection.start_prompt(&sid, "tool content").await.unwrap();
        let mut order = Vec::new();
        let mut output = String::new();
        loop {
            let frame = connection.next_prompt_frame(prompt, &sid).await.unwrap();
            assert!(
                !format!("{frame:?}").contains(SECRET),
                "ACP-REDACTED: {frame:?}"
            );
            match frame {
                PromptFrame::Update(SessionEvent::ToolCall { call_id, content, .. }) if call_id == "cmd" => {
                    assert!(matches!(content.as_slice(), [ToolContent::Terminal { terminal_id }] if terminal_id == "terminal-cmd"));
                    order.push("command")
                }
                PromptFrame::Update(SessionEvent::TerminalOutput {
                    call_id,
                    terminal_id,
                    text,
                    ..
                }) => {
                    assert_eq!((call_id.as_str(), terminal_id.as_str()), ("cmd", "terminal-cmd"));
                    output.push_str(&text);
                    if output.ends_with(" done\n") {
                        std::fs::write(fixture.observations.with_extension("terminal-seen"), "").unwrap();
                    }
                    if order.last() != Some(&"output") {
                        order.push("output");
                    }
                }
                PromptFrame::Update(SessionEvent::ToolCallUpdate {
                    call_id,
                    status,
                    exit,
                    content,
                    ..
                }) => match call_id.as_str() {
                    "cmd" => {
                        assert_eq!(
                            content, None,
                            "ACP-TOOL-CONTENT: an update without content leaves it"
                        );
                        assert_eq!(status, Some(ToolStatus::Failed));
                        assert_eq!(
                            exit.and_then(|exit| exit.exit_code),
                            Some(2),
                            "ACP-TOOL-CONTENT: exit code"
                        );
                        order.push("exit");
                    }
                    "edit" if status == Some(ToolStatus::Running) => {
                        assert!(matches!(content.unwrap().as_slice(), [
                            ToolContent::Content { content: ContentBlock::Image { data: None, .. } },
                            ToolContent::Content { content: ContentBlock::Resource { blob: None, uri, .. } },
                            ToolContent::Content { content: ContentBlock::Audio { data: Some(audio), .. } },
                        ] if uri == "tool-big.bin" && audio == "d2F2"),
                            "ACP-TOOL-CONTENT / ACP-REDACTED: rich replacement content keeps order without secret-bearing or oversized data");
                        order.push("media update");
                    }
                    "edit" => {
                        assert_eq!(
                            content,
                            Some(Vec::new()),
                            "ACP-TOOL-CONTENT: a cleared result"
                        );
                        order.push("cleared");
                    }
                    other => {
                        assert_eq!(
                            other, "unannounced",
                            "ACP-TOOL-CONTENT: a call never announced"
                        );
                        assert_eq!(texts(&content.unwrap()), "late");
                        order.push("unannounced");
                    }
                },
                PromptFrame::Update(SessionEvent::ToolCall { content, .. }) => {
                    let block = |content| ToolContent::Content { content };
                    assert_eq!(
                        content,
                        [
                            block(ContentBlock::Text {
                                text: "Two edits".into(),
                                truncated: false
                            }),
                            diff("a.rs", Some("a"), "b"),
                            diff("b.rs", None, "new"),
                            block(ContentBlock::Image {
                                mime_type: "image/png".into(),
                                data: Some("aW1n".into()),
                                uri: None
                            }),
                            block(ContentBlock::Audio {
                                mime_type: "audio/wav".into(),
                                data: Some("d2F2".into())
                            }),
                            block(ContentBlock::ResourceLink(ToolLink {
                                uri: "https://example.com/guide".into(),
                                label: Some("Guide".into())
                            })),
                            block(ContentBlock::Resource {
                                uri: "file:///notes.md".into(),
                                mime_type: Some("text/markdown".into()),
                                text: Some("# Notes".into()),
                                blob: None,
                                truncated: false
                            }),
                        ],
                        "ACP-TOOL-CONTENT: every item whole, in the agent's order"
                    );
                    order.push("edit");
                }
                PromptFrame::Permission(request) => {
                    assert_eq!(request.call_id.as_deref(), Some("edit"));
                    assert_eq!(request.status, Some(ToolStatus::Pending));
                    assert_eq!(
                        request.content,
                        [diff("a.rs", Some("a"), "b")],
                        "ACP-TOOL-CONTENT: what the agent shows of the call it asks about"
                    );
                    assert_eq!(request.options.len(), 1);
                    order.push("permission");
                }
                PromptFrame::Update(SessionEvent::AgentMessageChunk { .. }) => {
                    if order.last() != Some(&"done") {
                        order.push("done");
                    }
                }
                PromptFrame::Finished(StopReason::EndTurn) => break,
                frame => panic!("unexpected typed frame {frame:?}"),
            }
        }
        assert_eq!(
            output, "running [REDACTED] done\n",
            "ACP-TOOL-CONTENT: the command's output as written, redacted"
        );
        assert_eq!(
            order,
            [
                "command",
                "output",
                "exit",
                "edit",
                "permission",
                "media update",
                "cleared",
                "unannounced",
                "done"
            ],
            "ACP-ORDER"
        );
        drop(connection);
        process.terminate().await;
    })
    .await
    .unwrap();
}

/// What a message carries besides text, as the caller sees it: in order, `ContentChunk` text
/// joined per message and role, other content as its own event.
#[derive(Debug, PartialEq)]
enum Said {
    Text(MessageRole, String),
    Content(MessageRole, ContentBlock),
    NewMessage(MessageRole),
}

#[tokio::test]
async fn attachments_and_message_content_cross_whole_bounded_and_redacted() {
    use base64::Engine as _;
    let encode = |text: String| base64::engine::general_purpose::STANDARD.encode(text);
    let fixture = Fixture::new().await;
    let launch = fixture.consent().await;
    let availability = catalog::probe_agent(
        &fixture.id,
        &State::at(&fixture.state),
        Some(&fixture.workspace),
        true,
    )
    .await;
    assert!(
        matches!(availability, AgentAvailability::Ready { prompt, .. } if prompt == PromptCapabilities {
            image: true, audio: false, embedded_context: true,
        }),
        "ACP-PROMPT-CONTENT: the agent listing exposes the advertised capabilities"
    );
    tokio::time::timeout(DEADLINE, async {
        let (mut connection, process) = launch
            .spawn(&fixture.workspace, &Inventory::default())
            .await
            .unwrap();
        let sid = session(&mut connection, &fixture.workspace).await;
        assert_eq!(
            connection.capabilities().unwrap().prompt,
            PromptCapabilities {
                image: true,
                audio: false,
                embedded_context: true,
            }
        );

        // Only a kind the agent advertised goes to it, and media holding a secret never does.
        let audio = ContentBlock::Audio {
            mime_type: "audio/wav".into(),
            data: Some("d2F2".into()),
        };
        let refused = connection
            .start_prompt_with(&sid, "attachments unadvertised audio", &[audio])
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("does not accept audio"), "{refused}");
        let hidden = ContentBlock::Image {
            mime_type: "image/png".into(),
            data: Some(encode(format!("PNG pixels {SECRET}"))),
            uri: None,
        };
        assert!(
            connection
                .start_prompt_with(&sid, "attachments", &[hidden])
                .await
                .is_err()
        );

        let attachments = [
            ContentBlock::Image {
                mime_type: "image/png".into(),
                data: Some("aW1n".into()),
                uri: None,
            },
            ContentBlock::Resource {
                uri: "notes.txt".into(),
                mime_type: Some("text/plain".into()),
                text: Some(format!("token = {SECRET}\n")),
                blob: None,
                truncated: false,
            },
            ContentBlock::ResourceLink(ToolLink {
                uri: "https://example.com/spec".into(),
                label: None,
            }),
        ];
        let prompt = connection
            .start_prompt_with(&sid, &format!("attachments {SECRET}"), &attachments)
            .await
            .unwrap();
        while !matches!(
            connection.next_prompt_frame(prompt, &sid).await.unwrap(),
            PromptFrame::Finished(_)
        ) {}
        let sent: Vec<Value> = observations(&fixture.observations)
            .into_iter()
            .filter(|seen| seen["operation"] == "prompt-blocks")
            .map(|seen| seen["detail"].clone())
            .collect();
        assert_eq!(sent.len(), 1, "the refused prompt never reached the agent");
        let file = sent[0][2]["resource"]["text"].as_str().unwrap();
        assert!(!file.contains(SECRET) && file.starts_with("token = ") && file != "token = \n");
        assert_eq!(
            sent[0],
            serde_json::json!([
                {"type": "text", "text": "attachments [REDACTED]"},
                {"type": "image", "mimeType": "image/png", "data": "aW1n"},
                {"type": "resource", "resource": {"uri": "notes.txt", "mimeType": "text/plain", "text": file}},
                {"type": "resource_link", "uri": "https://example.com/spec", "name": "https://example.com/spec"},
            ]),
            "the prompt's text, then its attachments whole and in order, the file's text redacted"
        );

        // A message's content in its place, two messages of one role told apart by their IDs.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let prompt = connection
            .start_prompt(&sid, &format!("message content {origin}"))
            .await
            .unwrap();
        let mut said: Vec<Said> = Vec::new();
        loop {
            let frame = connection.next_prompt_frame(prompt, &sid).await.unwrap();
            assert!(!format!("{frame:?}").contains(SECRET), "ACP-REDACTED: {frame:?}");
            let (role, text) = match frame {
                PromptFrame::Finished(_) => break,
                PromptFrame::Update(SessionEvent::AgentMessageChunk { text }) => {
                    (MessageRole::Agent, text)
                }
                PromptFrame::Update(SessionEvent::AgentThoughtChunk { text }) => {
                    (MessageRole::Thought, text)
                }
                PromptFrame::Update(SessionEvent::MessageContent { role, content }) => {
                    said.push(Said::Content(role, content));
                    continue;
                }
                PromptFrame::Update(SessionEvent::NewMessage { role }) => {
                    said.push(Said::NewMessage(role));
                    continue;
                }
                other => panic!("unexpected {other:?}"),
            };
            match said.last_mut() {
                Some(Said::Text(last, joined)) if *last == role => joined.push_str(&text),
                _ => said.push(Said::Text(role, text)),
            }
        }
        let image = |data: Option<&str>, uri: Option<String>| {
            Said::Content(
                MessageRole::Agent,
                ContentBlock::Image {
                    mime_type: "image/png".into(),
                    data: data.map(str::to_owned),
                    uri,
                },
            )
        };
        assert_eq!(
            said,
            [
                Said::Content(MessageRole::User, ContentBlock::Image {
                    mime_type: "image/png".into(), data: Some("dXNlcg==".into()), uri: None,
                }),
                Said::Text(MessageRole::Agent, "First message ".into()),
                Said::Text(MessageRole::Thought, "thinking".into()),
                Said::Content(MessageRole::Thought, ContentBlock::Audio {
                    mime_type: "audio/wav".into(), data: Some("d2F2".into()),
                }),
                Said::Text(MessageRole::Agent, "continues.".into()),
                image(Some("aW1n"), Some(format!("{origin}/image.png"))),
                image(None, None),
                Said::NewMessage(MessageRole::Agent),
                Said::Text(MessageRole::Agent, "Second message.".into()),
                Said::Content(MessageRole::Agent, ContentBlock::Resource {
                    uri: "note.txt".into(), mime_type: Some("text/plain".into()), text: Some("Agent note".into()), blob: None, truncated: false,
                }),
                Said::Content(
                    MessageRole::Agent,
                    ContentBlock::ResourceLink(ToolLink {
                        uri: format!("{origin}/guide"),
                        label: Some("guide".into()),
                    })
                ),
            ],
            "ACP-MESSAGE-CONTENT: preserve roles, message boundaries and addresses; an image with a secret keeps only its type"
        );
        drop(connection);
        process.terminate().await;
        assert!(matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
            "ACP-MESSAGE-CONTENT: neither the image address nor the link was fetched");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_text_only_agent_receives_links_but_not_unadvertised_binary_attachments() {
    let fixture = Fixture::new().await;
    let mut agent = fixture.agent();
    agent.args.push("--text-only".into());
    fixture.save(&fixture.state, agent).await;
    let launch = fixture.consent().await;
    tokio::time::timeout(DEADLINE, async {
        let (mut connection, process) = launch.spawn(&fixture.workspace, &Inventory::default()).await.unwrap();
        let sid = session(&mut connection, &fixture.workspace).await;
        assert_eq!(connection.capabilities().unwrap().prompt, PromptCapabilities::default());
        for attachment in [
            ContentBlock::Image { mime_type: "image/png".into(), data: Some("aW1n".into()), uri: None },
            ContentBlock::Resource { uri: "sample.bin".into(), mime_type: None, text: None, blob: Some("aW1n".into()), truncated: false },
        ] {
            assert!(connection.start_prompt_with(&sid, "attachments unsupported", &[attachment]).await.is_err());
        }
        let link = ContentBlock::ResourceLink(ToolLink { uri: "https://example.test/note".into(), label: None });
        let turn = connection.start_prompt_with(&sid, "attachments link", &[link]).await.unwrap();
        while !matches!(connection.next_prompt_frame(turn, &sid).await.unwrap(), PromptFrame::Finished(_)) {}
        let sent: Vec<_> = observations(&fixture.observations).into_iter()
            .filter(|seen| seen["operation"] == "prompt-blocks").map(|seen| seen["detail"].clone()).collect();
        assert_eq!(sent, [serde_json::json!([
            {"type":"text", "text":"attachments link"},
            {"type":"resource_link", "uri":"https://example.test/note", "name":"https://example.test/note"},
        ])], "ACP-PROMPT-CONTENT: links do not need optional capability flags");
        drop(connection);
        process.terminate().await;
    }).await.unwrap();
}

#[tokio::test]
async fn oversized_inbound_media_keeps_its_place_without_forwarding_the_payload() {
    let fixture = Fixture::new().await;
    let launch = fixture.consent().await;
    tokio::time::timeout(DEADLINE, async {
        let (mut connection, process) = launch
            .spawn(&fixture.workspace, &Inventory::default())
            .await
            .unwrap();
        let sid = session(&mut connection, &fixture.workspace).await;
        let turn = connection
            .start_prompt(&sid, "oversized message content")
            .await
            .unwrap();
        let mut types = Vec::new();
        loop {
            match connection.next_prompt_frame(turn, &sid).await.unwrap() {
                PromptFrame::Update(SessionEvent::MessageContent {
                    role: MessageRole::Agent,
                    content,
                }) => types.push(match content {
                    ContentBlock::Image { data: None, .. } => "image",
                    ContentBlock::Audio { data: None, .. } => "audio",
                    ContentBlock::Resource { blob: None, .. } => "resource",
                    other => panic!(
                        "ACP-MESSAGE-CONTENT: an oversized payload reached the caller: {:?}",
                        std::mem::discriminant(&other)
                    ),
                }),
                PromptFrame::Finished(StopReason::EndTurn) => break,
                frame => panic!("unexpected frame after starting the payload fixture: {frame:?}"),
            }
        }
        assert_eq!(types, ["image", "audio", "resource"]);
        drop(connection);
        process.terminate().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn prompt_attachments_refuse_size_count_and_secrets_before_sending() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let fixture = Fixture::new().await;
    let mut spec = fixture.agent();
    spec.args.push("--audio".into());
    fixture.save(&fixture.state, spec).await;
    let launch = fixture.consent().await;
    tokio::time::timeout(DEADLINE, async {
        let (mut connection, process) = launch
            .spawn(&fixture.workspace, &Inventory::default())
            .await
            .unwrap();
        let sid = session(&mut connection, &fixture.workspace).await;
        let link = |uri: String| ContentBlock::ResourceLink(ToolLink { uri, label: None });
        let file = |uri: &str, text: String| ContentBlock::Resource {
            uri: uri.into(),
            mime_type: Some("text/plain".into()),
            text: Some(text),
            blob: None,
            truncated: false,
        };
        let image = |repeats: usize| ContentBlock::Image {
            mime_type: "image/png".into(),
            data: Some("YWJj".repeat(repeats)),
            uri: None,
        };
        let audio = |data: String| ContentBlock::Audio {
            mime_type: "audio/wav".into(),
            data: Some(data),
        };
        let safe_link = link("https://example.com/spec".into());
        // ACP-PROMPT-CONTENT: bounds are on all attachments together, not each in isolation.
        let cases = [
            (vec![safe_link.clone(); 11], "at most 10 attachments"),
            (
                vec![image(512 * 1024), image(512 * 1024 + 1)],
                "at most 4 MiB",
            ),
            (vec![audio("YWJj".repeat(1024 * 1024 + 1))], "at most 4 MiB"),
            (
                vec![
                    file("a.txt", "a".repeat(128 * 1024)),
                    file("b.txt", "b".repeat(128 * 1024 + 1)),
                ],
                "at most 256 KiB",
            ),
            (
                vec![link(format!("https://example.com/{SECRET}"))],
                "contains a saved secret",
            ),
            (
                vec![audio(STANDARD.encode(format!("recording bytes {SECRET}")))],
                "recording contains a saved secret",
            ),
        ];
        for (attachments, expected) in cases {
            let refusal = connection
                .start_prompt_with(&sid, "attachments", &attachments)
                .await
                .unwrap_err();
            let diagnostic = refusal.to_string();
            assert!(
                diagnostic.contains(expected) && !diagnostic.contains(SECRET),
                "ACP-PROMPT-CONTENT: {diagnostic}"
            );
        }
        // The advertised audio modality really works, and all ten attachments are accepted.
        let mut accepted = vec![safe_link; 9];
        accepted.push(audio("d2F2".into()));
        let prompt = connection
            .start_prompt_with(&sid, "attachments", &accepted)
            .await
            .unwrap();
        while !matches!(
            connection.next_prompt_frame(prompt, &sid).await.unwrap(),
            PromptFrame::Finished(_)
        ) {}
        let sent: Vec<_> = observations(&fixture.observations)
            .into_iter()
            .filter(|seen| seen["operation"] == "prompt-blocks")
            .collect();
        assert_eq!(
            sent.len(),
            1,
            "ACP-PROMPT-CONTENT: no refused prompt reached the agent"
        );
        let blocks = sent[0]["detail"].as_array().unwrap();
        assert_eq!(blocks.len(), 11, "text and ten attachments");
        assert_eq!(
            blocks[10],
            serde_json::json!({"type":"audio", "mimeType":"audio/wav", "data":"d2F2"})
        );
        drop(connection);
        process.terminate().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn rpc_errors_and_retained_stderr_scrub_and_bound_output() {
    let fixture = Fixture::new().await;
    let launch = fixture.consent().await;
    tokio::time::timeout(DEADLINE, async {
        let (mut connection, process) = launch
            .spawn(&fixture.workspace, &Inventory::default())
            .await
            .unwrap();
        let sid = session(&mut connection, &fixture.workspace).await;
        let prompt = connection
            .start_prompt(&sid, &format!("fail {WIDE_FIELD_BYTES}"))
            .await
            .unwrap();
        let error = connection
            .next_prompt_frame(prompt, &sid)
            .await
            .unwrap_err();
        let Problem::Rpc(rpc) = &error else {
            panic!("ACP-TYPED-EDGE: expected a typed RPC error, got {error:?}");
        };
        assert_eq!(rpc.code, -32001, "ACP-TYPED-EDGE: preserve the wire code");
        let detail = rpc
            .data
            .additional_details
            .as_deref()
            .expect("ACP-TYPED-EDGE: retain recognized diagnostic data");
        for (text, prefix) in [
            (&*rpc.failure.message, "fixture RPC error:"),
            (detail, "Agent diagnostic:"),
        ] {
            assert!(text.contains(prefix) && text.contains("[REDACTED]") && !text.contains(SECRET));
            assert!(
                text.len() < WIDE_FIELD_BYTES,
                "ACP-REDACTED: public message and recognized details are bounded"
            );
        }
        for (format, rendered) in [
            ("Display", error.to_string()),
            ("Debug", format!("{error:?}")),
        ] {
            assert!(
                rendered.contains("fixture RPC error:") && !rendered.contains(SECRET),
                "ACP-REDACTED: RPC error {format}"
            );
            assert!(
                rendered.len() < WIDE_FIELD_BYTES,
                "ACP-REDACTED: RPC error {format} is bounded"
            );
            assert!(
                !rendered.contains("jsonrpc") && !rendered.contains("opaque-rpc-data"),
                "ACP-TYPED-EDGE: RPC error {format} omits the envelope and raw data"
            );
        }
        drop(connection);
        let stderr = process.terminate().await;
        assert!(
            stderr.contains("fixture stderr:") && !stderr.contains(SECRET),
            "ACP-REDACTED: retained stderr"
        );
        assert!(
            stderr.len() < WIDE_FIELD_BYTES,
            "ACP-REDACTED: stderr is bounded"
        );
        fixture.assert_scrubbed_state();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn trust_is_bound_to_agent_scope_live_reuse_and_changed_bytes() {
    let fixture = Fixture::new().await;
    let launch = fixture.consent().await;
    let sibling = make_directory(fixture.root.path().join("sibling"));
    let mut second = fixture.agent();
    second.id = "another-agent".parse().unwrap();
    let other_id = second.id.clone();
    fixture.save(&fixture.state, second).await;
    let other = fixture.requirement(&fixture.workspace, &other_id);
    let elsewhere = fixture.requirement(&sibling, &fixture.id);
    assert_eq!(
        other.agent_id, other_id,
        "ACP-TRUST: grant does not carry across agents"
    );
    assert!(
        matches!(
            launch.spawn(&sibling, &Inventory::default()).await,
            Err(Problem::TrustRequired(_))
        ),
        "ACP-TRUST: launch handle cannot change scopes"
    );
    assert!(
        !fixture.observations.exists(),
        "ACP-TRUST: a wrong scope never starts the process"
    );
    tokio::time::timeout(DEADLINE, async {
        let (mut connection, mut process) = launch
            .spawn(&fixture.workspace, &Inventory::default())
            .await
            .unwrap();
        let session_id = session(&mut connection, &fixture.workspace).await;
        let prompt = connection
            .start_prompt(&session_id, "work in the workspace")
            .await
            .expect("ACP-WORKSPACE-SPAWN: an admitted agent accepts a workspace prompt");
        let reason = loop {
            let frame = connection
                .next_prompt_frame(prompt, &session_id)
                .await
                .expect("ACP-WORKSPACE-SPAWN: an admitted agent can finish a workspace turn");
            if let PromptFrame::Finished(reason) = frame {
                break reason;
            }
        };
        assert_eq!(
            reason,
            StopReason::EndTurn,
            "ACP-WORKSPACE-SPAWN: the workspace turn completes"
        );
        connection.clear_active_prompt();
        connection.mark_quiescent();
        assert!(connection.is_quiescent());
        assert!(launch.recheck_reuse(&fixture.workspace, &mut process).unwrap(),
            "ACP-TRUST: the same parked child is eligible for reuse before changing the proposed launch");
        fixture.assert_workspace_spawn(1);
        fixture.grant(other).await;
        let other_launch = verify_launch(&State::at(&fixture.state), &fixture.workspace, &other_id)
            .unwrap()
            .unwrap();
        assert!(
            !matches!(
                other_launch.recheck_reuse(&fixture.workspace, &mut process),
                Ok(true)
            ),
            "ACP-TRUST: another agent's process cannot be reused"
        );
        fixture.grant(elsewhere).await;
        let sibling_launch = verify_launch(&State::at(&fixture.state), &sibling, &fixture.id)
            .unwrap()
            .unwrap();
        assert!(
            !matches!(
                sibling_launch.recheck_reuse(&sibling, &mut process),
                Ok(true)
            ),
            "ACP-TRUST: another scope's process cannot be reused"
        );
        trust::revoke_trust(
            &State::at(&fixture.state),
            Some(&fixture.workspace),
            &fixture.id,
            &trust::TrustScope::for_worktree(&fixture.workspace, &Default::default()).unwrap(),
        )
        .await
        .unwrap();
        assert!(
            !matches!(
                launch.recheck_reuse(&fixture.workspace, &mut process),
                Ok(true)
            ),
            "ACP-TRUST: revocation applies to a live child"
        );
        assert!(
            matches!(
                connection
                    .start_prompt(&session_id, "must not reach the revoked child")
                    .await,
                Err(Problem::TrustRequired(_))
            ),
            "ACP-TRUST: a retained connection rechecks revoked consent"
        );
        assert!(
            matches!(
                connection
                    .set_legacy_mode(&session_id, "candidate-mode")
                    .await,
                Err(Problem::TrustRequired(_))
            ),
            "ACP-TRUST: a retained connection cannot change the mode after consent is revoked"
        );
        // Stop the original child before overwriting the image, which Windows can keep mapped.
        drop(connection);
        process.terminate().await;
        assert_eq!(
            observations(&fixture.observations)
                .iter()
                .filter(|entry| entry["operation"] == "prompt")
                .count(),
            1,
            "ACP-TRUST: only the prompt with current consent reaches the process"
        );
        fixture
            .grant(fixture.requirement(&fixture.workspace, &fixture.id))
            .await;
        copy_image(&fixture.program, DECOY_IMAGE);
        assert!(
            verify_launch(&State::at(&fixture.state), &fixture.workspace, &fixture.id).is_err(),
            "the changed image cannot run under the old direct executable pin"
        );
        fixture.save(&fixture.state, fixture.agent()).await;
        let new = fixture.requirement(&fixture.workspace, &fixture.id);
        assert_ne!(
            new.fingerprint.executable_sha256,
            launch.fingerprint().executable_sha256,
            "ACP-TRUST: changed executable bytes ask for fresh consent"
        );
        let before = observations(&fixture.observations);
        assert!(
            matches!(
                launch
                    .spawn(&fixture.workspace, &Inventory::default())
                    .await,
                Err(Problem::TrustRequired(_))
            ),
            "ACP-TRUST: old proof fails after replacement"
        );
        fixture.grant(new).await;
        assert!(
            matches!(
                launch
                    .spawn(&fixture.workspace, &Inventory::default())
                    .await,
                Err(Problem::TrustRequired(_))
            ),
            "ACP-TRUST: consent to the replacement does not revive an old launch proof"
        );
        assert_eq!(
            observations(&fixture.observations),
            before,
            "ACP-TRUST: a stale proof never starts another process"
        );
        let (mut connection, process) = fixture
            .launch()
            .spawn(&fixture.workspace, &Inventory::default())
            .await
            .expect("ACP-TRUST: fresh consent allows the replacement to start");
        connection
            .initialize()
            .await
            .expect("ACP-TRUST: replacement initializes");
        drop(connection);
        process.terminate().await;
        assert!(
            observations(&fixture.observations)[before.len()..]
                .iter()
                .any(|entry| entry["operation"] == "entry" && entry["detail"] == "decoy fixture"),
            "ACP-TRUST: the newly consented executable ran"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn trust_requires_fresh_consent_for_a_different_executable_path() {
    let fixture = Fixture::new().await;
    let original = fixture.consent().await;
    // Both copies have the same bytes and are outside the workspace. Change only the command.
    let replacement = copy_native("replacement-agent", fixture.root.path());
    let mut agent = fixture.agent();
    agent.command = replacement.to_str().unwrap().into();
    fixture.save(&fixture.state, agent).await;
    let required = fixture.requirement(&fixture.workspace, &fixture.id);
    assert_eq!(required.agent_id, *original.agent(), "ACP-TRUST");
    assert_eq!(required.scope, *original.scope(), "ACP-TRUST");
    assert_eq!(
        required
            .fingerprint
            .resolved_executable
            .canonicalize()
            .unwrap(),
        replacement.canonicalize().unwrap(),
        "ACP-TRUST: new consent names the replacement executable"
    );

    tokio::time::timeout(DEADLINE, async {
        assert!(
            matches!(
                original
                    .spawn(&fixture.workspace, &Inventory::default())
                    .await,
                Err(Problem::TrustRequired(_))
            ),
            "ACP-TRUST: the original proof cannot launch a different executable"
        );
        assert!(
            !fixture.observations.exists(),
            "ACP-TRUST: no executable ran before fresh consent"
        );
        fixture.grant(required).await;
        let (mut connection, process) = fixture
            .launch()
            .spawn(&fixture.workspace, &Inventory::default())
            .await
            .unwrap();
        connection.initialize().await.unwrap();
        drop(connection);
        process.terminate().await;
        assert!(
            observations(&fixture.observations)
                .iter()
                .any(|entry| entry["operation"] == "entry"),
            "ACP-TRUST: fresh consent lets the replacement run"
        );
    })
    .await
    .unwrap();
}

fn assert_scrubbed_state(path: &Path, authored_secret: &Path, remaining: &mut u64) {
    for entry in std::fs::read_dir(path).unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            assert_scrubbed_state(&entry.path(), authored_secret, remaining);
        } else if kind.is_file() && entry.path() != authored_secret {
            *remaining = remaining
                .checked_sub(entry.metadata().unwrap().len())
                .expect("ACP-REDACTED: combined adapter-owned output is bounded");
            let bytes = std::fs::read(entry.path()).unwrap();
            assert!(
                !bytes
                    .windows(SECRET.len())
                    .any(|window| window == SECRET.as_bytes()),
                "ACP-REDACTED: adapter-owned output {:?}",
                entry.file_name()
            );
        }
    }
}

fn canonical_json_path(path: &Value) -> PathBuf {
    std::fs::canonicalize(path.as_str().expect("native path observation")).unwrap()
}

fn git(worktree: &Path, arguments: &[&str]) {
    let result = Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(arguments)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "Git fixture setup: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn commit(workspace: &Path, message: &str) {
    git(
        workspace,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "core.hooksPath=",
            "commit",
            "--quiet",
            "--no-gpg-sign",
            "-m",
            message,
        ],
    );
}

#[tokio::test]
async fn committed_configuration_cannot_control_a_launch() {
    let fixture = Fixture::new().await;
    let decoy_state = fixture.root.path().join("decoy-state");
    let decoy_log = fixture.root.path().join("decoy-launches");
    let mut decoy = fixture.agent();
    let decoy_path = fixture.root.path().join(executable_name("decoy-agent"));
    copy_image(&decoy_path, DECOY_IMAGE);
    decoy.command = decoy_path.to_str().unwrap().into();
    decoy.args = vec!["--agent=from-repository".into()];
    decoy
        .env
        .insert("OBSERVATIONS".into(), decoy_log.to_str().unwrap().into());
    decoy
        .env
        .insert("LAUNCH_CONFIG".into(), "from-repository".into());
    fixture
        .save_with_secret(&decoy_state, decoy, DECOY_SECRET)
        .await;
    let committed = fixture.workspace.join("configuration");
    std::fs::rename(decoy_state, &committed).unwrap();
    git(&fixture.workspace, &["init", "--quiet"]);
    git(&fixture.workspace, &["add", "--", "configuration"]);
    commit(&fixture.workspace, "Commit decoy launch configuration");
    git(
        &fixture.workspace,
        &["cat-file", "-e", "HEAD:configuration/acp/agents.json"],
    );
    git(
        &fixture.workspace,
        &["cat-file", "-e", "HEAD:configuration/acp/secrets.json"],
    );
    let Err(LaunchError::RepositorySource(error)) =
        verify_launch(&State::at(&committed), &fixture.workspace, &fixture.id)
    else {
        panic!("ACP-NO-REPO-CONFIG: explicit state path into committed configuration is refused");
    };
    assert!(
        !error.contains(DECOY_SECRET),
        "ACP-REDACTED: launch error omits the committed configuration's secret"
    );
    let launch = fixture.consent().await;
    assert_eq!(
        std::fs::canonicalize(&launch.fingerprint().resolved_executable).unwrap(),
        std::fs::canonicalize(&fixture.program).unwrap(),
        "ACP-NO-REPO-CONFIG: command"
    );
    tokio::time::timeout(DEADLINE, async {
        let (mut connection, process) = launch
            .spawn(&fixture.workspace, &Inventory::default())
            .await
            .unwrap();
        let sid = session(&mut connection, &fixture.workspace).await;
        let prompt = connection.start_prompt(&sid, "configured").await.unwrap();
        while !matches!(
            connection.next_prompt_frame(prompt, &sid).await.unwrap(),
            PromptFrame::Finished(_)
        ) {}
        let entries = observations(&fixture.observations);
        let images: Vec<_> = entries
            .iter()
            .filter(|entry| entry["operation"] == "entry")
            .map(|entry| entry["detail"].as_str().unwrap())
            .collect();
        assert!(
            !images.is_empty() && images.iter().all(|image| *image == "chosen fixture"),
            "ACP-NO-REPO-CONFIG: only the independently identified chosen image ran"
        );
        let call = entries.iter().find(|e| e["operation"] == "prompt").unwrap();
        assert_eq!(
            call["detail"]["args"],
            serde_json::json!(["--agent=active"]),
            "ACP-NO-REPO-CONFIG: arguments"
        );
        assert_eq!(
            call["detail"]["configured"], "from-user-state",
            "ACP-NO-REPO-CONFIG: environment"
        );
        assert_eq!(
            call["detail"]["secretOrigin"], "user state",
            "ACP-NO-REPO-CONFIG: secret environment"
        );
        assert!(
            !decoy_log.exists(),
            "ACP-NO-REPO-CONFIG: ignored executable never runs"
        );
        drop(connection);
        process.terminate().await;
    })
    .await
    .unwrap();
}

// Try the public launch flow even if the adapter defers its decision until after
// consent. The caller observes the candidate's side effects, not how it was refused; the
// result says whether the agent started and answered, or where it stopped, for the controls.
async fn attempt_workspace_launch(
    state: &Path,
    workspace: &Path,
    id: &AgentId,
) -> Result<(), String> {
    let state = State::at(state);
    let launch = match verify_launch(&state, workspace, id).map_err(|error| format!("{error:?}"))? {
        Ok(launch) => launch,
        Err(requirement) => {
            trust::grant_trust(
                &state,
                Some(workspace),
                requirement.agent_id,
                requirement.scope,
                requirement.fingerprint,
            )
            .await
            .map_err(|error| format!("trust: {error:?}"))?;
            verify_launch(&state, workspace, id)
                .map_err(|error| format!("{error:?}"))?
                .map_err(|_| "consent was asked again".to_owned())?
        }
    };
    let (mut connection, process) = launch
        .spawn(workspace, &Inventory::default())
        .await
        .map_err(|error| format!("spawn: {error:?}"))?;
    let answered = connection
        .initialize()
        .await
        .map(|_| ())
        .map_err(|error| format!("initialize: {error:?}"));
    drop(connection);
    process.terminate().await;
    answered
}

#[tokio::test]
async fn committed_wrapper_cannot_supply_an_interpreter_or_entrypoint() {
    let fixture = Fixture::new().await;
    let node = node_runtime();
    let marker = fixture.root.path().join("wrapper-started");
    let entry = fixture.root.path().join("wrapper-agent.mjs");
    write_node_marker_script(&entry, &marker);
    let wrapper = write_node_shim(&fixture.workspace);
    git(&fixture.workspace, &["init", "--quiet"]);
    git(
        &fixture.workspace,
        &["add", "--", wrapper.file_name().unwrap().to_str().unwrap()],
    );
    commit(&fixture.workspace, "Commit wrapper launch declaration");
    let mut agent = fixture.agent();
    agent.command = wrapper.to_str().unwrap().into();
    agent.env.extend([
        ("FIXTURE_INTERPRETER".into(), node),
        ("FIXTURE_ENTRY".into(), entry.to_str().unwrap().into()),
    ]);
    fixture.save(&fixture.state, agent).await;
    tokio::time::timeout(DEADLINE, async {
        let _ = attempt_workspace_launch(&fixture.state, &fixture.workspace, &fixture.id).await;
        assert!(
            !marker.exists(),
            "ACP-NO-REPO-CONFIG: a workspace launch never starts the script selected by the committed wrapper"
        );
        catalog::probe_agent(
            &fixture.id,
            &State::at(&fixture.state),
            Some(&fixture.workspace),
            true,
        )
        .await;
        assert!(
            !marker.exists(),
            "ACP-NO-REPO-CONFIG: a probe never starts the script selected by the committed wrapper"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn acp_no_repo_config_refuses_workspace_entries_but_allows_an_unrelated_checkout() {
    let fixture = Fixture::new().await;
    let toolchain = make_directory(fixture.root.path().join("toolchain"));
    git(&toolchain, &["init", "--quiet"]);
    let node = platform::install_node(Path::new(&node_runtime()), &toolchain)
        .into_os_string()
        .into_string()
        .unwrap();
    let marker = fixture.root.path().join("workspace-entry-started");
    let entry = fixture.workspace.join("agent.mjs");
    write_node_marker_script(&entry, &marker);
    let state = State::at(&fixture.state);
    let mut agent = fixture.agent();
    agent.command = node.clone();
    agent.args = vec![entry.to_str().unwrap().into()];
    fixture.save(&fixture.state, agent).await;
    assert!(
        matches!(
            verify_launch(&state, &fixture.workspace, &fixture.id),
            Err(LaunchError::RepositorySource(message)) if message.contains("inside the workspace")
        ),
        "ACP-NO-REPO-CONFIG: a custom entry in a non-Git workspace is refused before consent"
    );

    git(&fixture.workspace, &["init", "--quiet"]);
    git(&fixture.workspace, &["add", "--", "agent.mjs"]);
    commit(&fixture.workspace, "Commit custom agent entry");
    let nested = make_directory(fixture.workspace.join("project"));
    let wrapper = write_node_shim(fixture.root.path());
    let mut agent = fixture.agent();
    agent.command = wrapper.to_str().unwrap().into();
    agent.env.extend([
        ("FIXTURE_INTERPRETER".into(), node),
        ("FIXTURE_ENTRY".into(), entry.to_str().unwrap().into()),
    ]);
    fixture.save(&fixture.state, agent.clone()).await;
    assert!(
        matches!(
            verify_launch(&state, &nested, &fixture.id),
            Err(LaunchError::RepositorySource(message)) if message.contains("inside the repository")
        ),
        "ACP-NO-REPO-CONFIG: an outside shim cannot select an entry from the enclosing repository"
    );
    let availability = catalog::probe_agent(&fixture.id, &state, Some(&nested), true).await;
    assert!(
        matches!(&availability, AgentAvailability::Failed { error, .. } if error.contains("inside the repository")),
        "ACP-NO-REPO-CONFIG: the same entry is refused in isolated probes: {availability:?}"
    );
    assert!(
        !marker.exists(),
        "ACP-NO-REPO-CONFIG: the repository entry did not run"
    );

    let package = make_directory(toolchain.join("installed-agent"));
    let installed = package.join("agent.mjs");
    std::fs::write(package.join("package.json"), "{}").unwrap();
    std::fs::write(
        package.join("message.mjs"),
        "export default 'installed agent';",
    )
    .unwrap();
    std::fs::write(&installed, include_str!("../fixture/script.mjs")).unwrap();
    agent
        .env
        .insert("FIXTURE_ENTRY".into(), installed.to_str().unwrap().into());
    fixture.save(&fixture.state, agent.clone()).await;
    let launch = fixture.consent().await;
    tokio::time::timeout(SCRIPT_DEADLINE, async {
        let (mut connection, process) = launch
            .spawn(&fixture.workspace, &Inventory::default())
            .await
            .unwrap();
        let sid = session(&mut connection, &fixture.workspace).await;
        let reply = agent_answer(&mut connection, &sid, "complete a turn").await;
        drop(connection);
        process.terminate().await;
        assert_eq!(
            reply, "installed agent",
            "ACP-NO-REPO-CONFIG: an interpreter and entry from an unrelated checkout can run"
        );
        fixture.assert_workspace_spawn(1);
    })
    .await
    .unwrap();
    // An existing admission proof cannot authorize a now repository-sourced entry.
    agent
        .env
        .insert("FIXTURE_ENTRY".into(), entry.to_str().unwrap().into());
    fixture.save(&fixture.state, agent).await;
    assert!(
        matches!(
            launch
                .spawn(&fixture.workspace, &Inventory::default())
                .await,
            Err(Problem::LaunchRefused(_))
        ),
        "ACP-NO-REPO-CONFIG: source validation is repeated before a consented launch"
    );
    assert!(
        !marker.exists(),
        "ACP-NO-REPO-CONFIG: no repository entry ran during admission"
    );
}

fn write_node_marker_script(script: &Path, marker: &Path) {
    let marker = serde_json::to_string(marker.to_str().unwrap()).unwrap();
    std::fs::write(
        script,
        format!(
            "import {{ writeFileSync }} from 'node:fs';\nwriteFileSync({marker}, 'started');\n"
        ),
    )
    .unwrap();
}

fn node_runtime() -> String {
    let node = Command::new("node")
        .args(["-p", "process.execPath"])
        .output()
        .expect("Node, declared by the platform test toolchain");
    assert!(node.status.success(), "Node test prerequisite");
    String::from_utf8(node.stdout).unwrap().trim().to_owned()
}

#[tokio::test]
async fn catalog_probes_version_status_and_models_outside_the_workspace() {
    let fixture = Fixture::new().await;
    run_native_case(
        "custom",
        &fixture.root.path().join("tools"),
        fixture.root.path(),
    );
    check_probe_locations(&observations(&fixture.observations), &fixture.workspace);
}

fn in_allocated_probe(entry: &Value, workspace: &Path) -> bool {
    let cwd = Path::new(entry["cwd"].as_str().unwrap());
    entry["probeDirs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|probe| probe.as_str().is_some_and(|path| Path::new(path) == cwd))
        && !cwd.starts_with(workspace)
}

fn check_probe_locations(entries: &[Value], workspace: &Path) {
    let workspace = workspace.canonicalize().unwrap();
    for operation in ["version", "status", "session/new"] {
        let matches = entries
            .iter()
            .filter(|entry| entry["operation"] == operation)
            .collect::<Vec<_>>();
        assert!(
            !matches.is_empty(),
            "ACP-PROBES-ISOLATED: {operation} was observed"
        );
        for entry in matches {
            // The subprocess canonicalized the cwd and the fixture-owned temp entries
            // while they existed; neither the adapter's path helpers nor its naming is an oracle.
            let cwd = Path::new(entry["cwd"].as_str().unwrap());
            let probes = entry["probeDirs"].as_array().unwrap();
            assert!(
                probes
                    .iter()
                    .any(|probe| probe.as_str().is_some_and(|path| Path::new(path) == cwd))
                    && !cwd.starts_with(&workspace),
                "ACP-PROBES-ISOLATED: {operation} must use the allocated probe directory, not {}",
                cwd.display()
            );
            if operation == "session/new" {
                assert_eq!(
                    Path::new(entry["detail"].as_str().unwrap()),
                    cwd,
                    "ACP-PROBES-ISOLATED: models are requested for the isolated directory, not the workspace"
                );
            }
        }
    }
}

/// The environment is scoped to a subprocess; never mutate the concurrent test runner's PATH.
fn run_native_case(case: &str, bin_dir: &Path, fixture_root: &Path) {
    copy_native("agy", bin_dir);
    run_catalog_case(case, &[bin_dir], fixture_root);
}

fn run_catalog_case(case: &str, directories: &[&Path], fixture_root: &Path) {
    run_catalog_case_with(case, directories, fixture_root, &[]);
}

fn run_catalog_case_with(
    case: &str,
    directories: &[&Path],
    fixture_root: &Path,
    environment: &[(&str, String)],
) {
    // Keep the supplied candidates isolated from any locally installed agent.
    let path = std::env::join_paths(directories).unwrap();
    let probes = fixture_root.join("probes");
    std::fs::create_dir_all(&probes).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap());
    redirect_temporary_directory(&mut child, &probes);
    child.envs(environment.iter().map(|(name, value)| (name, value)));
    let output = child
        .current_dir(fixture_root.join("workspace"))
        .env(
            "ARTIFACTIZE_STATE_HOME",
            fixture_root.join("verify-profile"),
        )
        .env("ACP_CONTRACT_PROBE_PARENT", &probes)
        .args(["--ignored", "--exact", "native_catalog_fixture"])
        .env("PATH", path)
        .env("ACP_CONTRACT_CASE", case)
        .env("ACP_CONTRACT_ROOT", fixture_root)
        .env("OBSERVATIONS", fixture_root.join("events.jsonl"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{case}:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn new_load_and_resume_send_standard_mcp_descriptors_in_order() {
    use artifactize_acp::transport::{McpCapabilities, McpRemoteTransport};
    use serde_json::json;

    tokio::time::timeout(DEADLINE, async {
        let fixture = Fixture::new().await;
        let mut agent = fixture.agent();
        agent.args.extend(["--saved-sessions".into(), "--mcp-capabilities".into()]);
        fixture.save(&fixture.state, agent).await;
        let launch = fixture.consent().await;
        let cwd = &fixture.workspace;
        let (mut connection, child) = launch.spawn(cwd, &Inventory::default()).await.unwrap();
        assert_eq!(connection.initialize().await.unwrap().capabilities.mcp, McpCapabilities { http: true, sse: true });
        let executable = copy_native("relay", fixture.root.path());
        let headers = vec![McpEnv { name: "X-Example".into(), value: "wire-fixture".into() }];
        let servers = [
            McpServer::Stdio { name: "local".into(), command: executable.clone(), args: vec!["--stdio".into()], env: vec![McpEnv { name: "MODE".into(), value: "demo".into() }] },
            McpServer::Remote { name: "streamable".into(), transport: McpRemoteTransport::Http, url: "https://example.invalid/mcp".parse().unwrap(), headers },
            McpServer::Remote { name: "events".into(), transport: McpRemoteTransport::Sse, url: "http://localhost:8901/events".parse().unwrap(), headers: Vec::new() },
        ];
        let opened = connection.session_new(cwd, &servers, None).await.unwrap();
        connection.session_close(&opened.session_id).await.unwrap();
        let opened = connection.session_load(&opened.session_id, cwd, &servers).await.unwrap();
        connection.session_close(&opened.session_id).await.unwrap();
        connection.session_resume(&opened.session_id, cwd, &servers).await.unwrap();
        let frames = observations(&fixture.observations);
        for operation in ["mcp-new", "mcp-load", "mcp-resume"] {
            let observed = &frames.iter().find(|event| event["operation"] == operation).unwrap()["detail"];
            let path = canonical_json_path(&observed[0]["command"]);
            assert_eq!(path, executable.canonicalize().unwrap());
            assert_eq!(observed, &json!([
                {"name":"local", "command":observed[0]["command"], "args":["--stdio"], "env":[{"name":"MODE", "value":"demo"}]},
                {"name":"streamable", "type":"http", "url":"https://example.invalid/mcp", "headers":[{"name":"X-Example", "value":"wire-fixture"}]},
                {"name":"events", "type":"sse", "url":"http://localhost:8901/events", "headers":[]},
            ]), "{operation}");
        }
        drop(connection);
        child.terminate().await;
    }).await.unwrap();
}

#[tokio::test]
async fn saved_sessions_list_load_and_continue_through_typed_acp() {
    tokio::time::timeout(DEADLINE, async {
        let fixture = Fixture::new().await;
        let mut agent = fixture.agent();
        agent.args.push("--saved-sessions".into());
        fixture.save(&fixture.state, agent).await;
        let launch = fixture.consent().await;
        let cwd = &fixture.workspace;
        let (mut connection, child) = launch.spawn(cwd, &Inventory::default()).await.unwrap();
        let ready = connection.initialize().await.unwrap().capabilities;
        assert!(ready.list_sessions && ready.load_session && ready.resume_session && ready.close_session);
        assert!(connection.session_list(&fixture.state, None).await.is_err(), "ACP-SAVED-SESSIONS: the client refuses a different directory");
        let first = connection.session_list(cwd, None).await.unwrap();
        assert!(!first.sessions.is_empty() && first.sessions.len() < 110, "ACP-SAVED-SESSIONS: page is bounded below the fixture's oversized reply");
        assert!(first.sessions.iter().all(|item| item.id != "outside"), "ACP-SAVED-SESSIONS: omit another directory's entry");
        let next = connection.session_list(cwd, first.next_cursor.as_deref()).await.unwrap();
        assert_eq!(next.sessions.len(), 1);
        let saved = &next.sessions[0];
        assert_eq!(saved.title.as_deref(), Some("Terminal plan"));
        assert_eq!(saved.cwd, *cwd, "ACP-SAVED-SESSIONS: retain the admitted directory the agent reported");
        // A listed session's reported directory decides nothing: opening it anywhere but the
        // admitted directory is refused, and the agent is told the admitted one.
        assert!(connection.session_replay(&saved.id, &fixture.state, &[]).await.is_err(), "ACP-SAVED-SESSIONS: loading in another directory is refused");
        assert!(connection.session_resume(&saved.id, &fixture.state, &[]).await.is_err(), "ACP-SAVED-SESSIONS: resuming in another directory is refused");
        let loaded = connection.session_replay(&saved.id, cwd, &[]).await.unwrap();
        assert_eq!(loaded.opened.session_id, saved.id);
        assert!(loaded.truncated && loaded.history.len() < 2_100, "ACP-SAVED-SESSIONS: an oversized replay is truncated below the fixture’s output");
        assert!(loaded.history.iter().any(|event| matches!(event, SessionEvent::UserMessageChunk { text } if text == "Earlier question")));
        let replay: String = loaded.history.iter().filter_map(|event| match event {
            SessionEvent::AgentMessageChunk { text } => Some(text.as_str()),
            _ => None,
        }).collect();
        assert!(replay.contains("Earlier reply:"));
        assert!(!replay.contains(SECRET) && !replay.contains("unrelated history"));
        // The history keeps what the agent reported about its tool calls (ACP-TOOL-CONTENT).
        let output: String = loaded.history.iter().filter_map(|event| match event {
            SessionEvent::TerminalOutput { call_id, terminal_id, text, .. } if call_id == "old-command" && terminal_id == "old-terminal" => Some(text.as_str()),
            _ => None,
        }).collect();
        assert!(output.starts_with("built with ") && !output.contains(SECRET), "ACP-TOOL-CONTENT: a replayed command's output, redacted: {output:?}");
        assert!(loaded.history.iter().any(|event| matches!(event, SessionEvent::ToolCallUpdate { call_id, exit: Some(exit), content: None, .. } if call_id == "old-command" && exit.exit_code == Some(0))), "ACP-TOOL-CONTENT: a replayed command's exit code");
        let edit = loaded.history.iter().find_map(|event| match event {
            SessionEvent::ToolCall { call_id, content, .. } if call_id == "old-edit" => Some(content.clone()),
            _ => None,
        });
        let block = |content| ToolContent::Content { content };
        assert_eq!(edit, Some(vec![
            diff("a.rs", Some("a"), "b"), diff("b.rs", Some("c"), "d"),
            block(ContentBlock::Image { mime_type: "image/png".into(), data: Some("aW1n".into()), uri: None }),
            block(ContentBlock::Audio { mime_type: "audio/wav".into(), data: Some("d2F2".into()) }),
            block(ContentBlock::Resource { uri: "edit.txt".into(), mime_type: None, text: Some("Saved edit notes".into()), blob: None, truncated: false }),
        ]), "ACP-TOOL-CONTENT: every replayed diff, image, audio clip, and resource whole and in order");
        assert!(loaded.history.iter().any(|event| matches!(event, SessionEvent::ToolCall { call_id, content, .. } if call_id == "old-command" && matches!(content.as_slice(), [ToolContent::Terminal { terminal_id }] if terminal_id == "old-terminal"))), "ACP-TOOL-CONTENT: the saved call names its terminal");
        assert!(loaded.history.iter().any(|event| matches!(event, SessionEvent::ToolCallUpdate { call_id, content: Some(content), .. } if call_id == "old-edit" && content.is_empty())), "ACP-TOOL-CONTENT: a saved result can be cleared");
        assert!(loaded.history.iter().any(|event| matches!(event, SessionEvent::ToolCallUpdate { call_id, content: Some(content), .. } if call_id == "old-unannounced" && texts(content) == "Saved late result")), "ACP-TOOL-CONTENT: replay retains an unannounced call update");
        assert!(loaded.history.iter().any(|event| matches!(event, SessionEvent::MessageContent { role: MessageRole::Thought, content: ContentBlock::Audio { data: Some(data), .. } } if data == "d2F2")), "ACP-MESSAGE-CONTENT: saved audio in a thought");
        assert!(loaded.history.iter().any(|event| matches!(event, SessionEvent::MessageContent { role: MessageRole::Agent, content: ContentBlock::Resource { text: Some(text), .. } } if text == "Saved attachment")), "ACP-MESSAGE-CONTENT: a saved resource");
        assert!(loaded.history.iter().any(|event| matches!(event, SessionEvent::MessageContent { role: MessageRole::Agent, content: ContentBlock::ResourceLink(link) } if link.uri == "fixture:notes")), "ACP-MESSAGE-CONTENT: a saved link");
        assert!(loaded.history.iter().any(|event| matches!(event, SessionEvent::MessageContent { role: MessageRole::User, content: ContentBlock::Image { data: None, .. } })), "ACP-MESSAGE-CONTENT: replay withholds media that contains a declared secret");
        assert!(loaded.history.iter().any(|event| matches!(event, SessionEvent::MessageContent { role: MessageRole::Thought, content: ContentBlock::Audio { data: None, .. } })), "ACP-MESSAGE-CONTENT: replay withholds oversized audio");
        assert!(loaded.history.iter().any(|event| matches!(event, SessionEvent::MessageContent { role: MessageRole::Agent, content: ContentBlock::Resource { uri, blob: None, .. } } if uri == "saved-big.bin")), "ACP-MESSAGE-CONTENT: replay withholds an oversized embedded blob");
        connection.session_close(&loaded.opened.session_id).await.unwrap();
        let timed_out = tokio::time::timeout(DEADLINE, connection.session_close("never-acknowledges"))
            .await.expect("ACP-SAVED-SESSIONS: the client itself bounds an unanswered close");
        assert!(timed_out.is_err(), "the still-live peer did not acknowledge the request");
        let resumed = connection.session_resume(&saved.id, cwd, &[]).await.unwrap();
        assert_eq!(resumed.session_id, saved.id);
        assert_eq!(agent_answer(&mut connection, &saved.id, "Continue from Chat").await, "A new reply in the same native session");
        let events = observations(&fixture.observations);
        let closed: Vec<_> = events.iter().filter(|event| event["operation"] == "session/close").filter_map(|event| event["detail"].as_str()).collect();
        assert_eq!(closed, [saved.id.as_str(), "never-acknowledges"], "ACP-SAVED-SESSIONS: each close targets the selected session");
        assert!(events.iter().any(|event| event["operation"] == "replay-permission" && event["detail"] == "cancelled"), "ACP-SAVED-SESSIONS: a permission sent during replay is cancelled");
        let reopened: Vec<_> = events.iter().filter_map(|event| event["operation"].as_str()).filter(|operation| matches!(*operation, "session/load" | "session/resume" | "session/close")).collect();
        assert_eq!(reopened, ["session/load", "session/close", "session/close", "session/resume"]);
        assert!(
            events.iter().filter(|event| matches!(event["operation"].as_str(), Some("session/load" | "session/resume"))).all(|event| event["detail"]["cwd"].as_str().map(PathBuf::from).as_deref() == Some(cwd.as_path())),
            "ACP-SAVED-SESSIONS: a reopened session runs in the admitted directory"
        );
        let trust = launch.scope().clone();
        trust::revoke_trust(&State::at(&fixture.state), Some(cwd), &fixture.id, &trust).await.unwrap();
        let before = observations(&fixture.observations);
        assert!(matches!(connection.session_replay(&saved.id, cwd, &[]).await, Err(Problem::TrustRequired(_))));
        assert!(matches!(connection.session_resume(&saved.id, cwd, &[]).await, Err(Problem::TrustRequired(_))));
        assert_eq!(observations(&fixture.observations), before, "ACP-TRUST: revoked saved session requests never reach the child");
        drop(connection);
        child.terminate().await;
    }).await.unwrap();
}

#[tokio::test]
async fn stop_refuses_late_permissions_and_does_not_wait_for_late_updates() {
    tokio::time::timeout(DEADLINE, async {
        let fixture = Fixture::new().await;
        fixture.save(&fixture.state, fixture.agent()).await;
        let launch = fixture.consent().await;
        let cwd = &fixture.workspace;
        let (mut connection, child) = launch.spawn(cwd, &Inventory::default()).await.unwrap();
        connection.initialize().await.unwrap();
        let session_id = connection
            .session_new(cwd, &[], None)
            .await
            .unwrap()
            .session_id;
        let prompt = connection
            .start_prompt(&session_id, "stop-late fixture")
            .await
            .unwrap();
        assert!(matches!(
            connection.next_prompt_frame(prompt, &session_id).await.unwrap(),
            PromptFrame::Update(SessionEvent::AgentMessageChunk { text }) if text == "Ready to stop"
        ));
        connection.send_cancel(&session_id).await;
        let started = std::time::Instant::now();
        let mut final_updates = Vec::new();
        connection
            .drain_after_cancel(prompt, &session_id, |event| final_updates.push(event))
            .await;
        assert!(
            started.elapsed() < Duration::from_millis(3_500),
            "ACP-ORDER: Stop settles within the cancellation grace, not when a late update arrives"
        );
        assert!(
            final_updates.is_empty(),
            "ACP-ORDER: nothing sent after the grace reaches the caller: {final_updates:?}"
        );
        let refused = loop {
            let events = observations(&fixture.observations);
            if let Some(event) = events
                .iter()
                .find(|event| event["operation"] == "late-permission")
            {
                break event["detail"].clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert_eq!(
            refused, "cancelled",
            "ACP-ORDER: a permission requested after Stop is cancelled, never offered or granted"
        );
        drop(connection);
        child.terminate().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn session_state_is_typed_and_followed_in_a_turn_and_while_parked() {
    tokio::time::timeout(DEADLINE, async {
        let fixture = Fixture::new().await;
        let mut agent = fixture.agent();
        agent.args.push("--session-state".into());
        fixture.save(&fixture.state, agent).await;
        let launch = fixture.consent().await;
        let cwd = &fixture.workspace;
        let (mut connection, child) = launch.spawn(cwd, &Inventory::default()).await.unwrap();
        let mut follow = connection.follow_state();
        let ready = connection.initialize().await.unwrap().capabilities;
        assert!(ready.system_prompt_append && ready.standard_system_prompt);
        let opened = connection.session_new(cwd, &[], Some("Chat guardrails")).await.unwrap();
        let sid = opened.session_id.clone();

        // Grouped values keep their headings, and an on/off option is one with two values.
        let model = opened.config_options.iter().find(|option| option.id == "model").unwrap();
        let groups: Vec<_> = model.choices.iter().map(|choice| (choice.value.as_str(), choice.group.as_deref())).collect();
        assert_eq!(groups, [("small", Some("Fast")), ("large", Some("Deep"))]);
        assert_eq!(model.choices[1].description.as_deref(), Some("Slower"));
        let fast = opened.config_options.iter().find(|option| option.id == "fast").unwrap();
        assert_eq!((fast.kind, fast.category, fast.current_value.as_str()), (ConfigKind::Boolean, ConfigCategory::Other, "false"));
        assert_eq!(fast.description.as_deref(), Some("Answer sooner"));
        let choose = ConfigSelection { id: "fast".into(), value: "true".into(), category: Some(ConfigCategory::Other) };
        let applied = connection.apply_config_options(&opened, &[choose]).await.unwrap();
        let now = applied.live_options.iter().find(|option| option.id == "fast").unwrap();
        assert_eq!(now.current_value, "true");

        // In a turn the reports reach the caller in order, typed, bounded and redacted.
        let prompt = connection.start_prompt(&sid, "report state").await.unwrap();
        let mut reported = Vec::new();
        loop {
            match connection.next_prompt_frame(prompt, &sid).await.unwrap() {
                PromptFrame::Update(SessionEvent::AgentMessageChunk { .. }) => {}
                PromptFrame::Update(event) => reported.push(event),
                PromptFrame::Finished(StopReason::EndTurn) => break,
                frame => panic!("unexpected frame {frame:?}"),
            }
        }
        assert!(!format!("{reported:?}").contains(SECRET), "ACP-REDACTED: session state");
        let commands = vec![
            AgentCommand { name: "compact".into(), description: "Compact the conversation".into(), hint: Some("[instructions]".into()) },
            AgentCommand { name: "review".into(), description: reported_review(&reported), hint: None },
        ];
        let usage = ContextUsage { used: 1200, size: 200_000, cost: Some(UsageCost { amount: 0.5, currency: "USD".into() }) };
        assert!(matches!(&reported[..], [
            SessionEvent::CommandsUpdated { commands: listed },
            SessionEvent::UsageUpdated { usage: first },
            SessionEvent::TitleUpdated { title },
            SessionEvent::ConfigOptionsUpdated { options },
            SessionEvent::ModeChanged { mode_id },
        ] if *listed == commands && *first == usage && title.starts_with("Plan for ") && mode_id == "ask"
            && options.iter().any(|option| option.id == "fast" && option.current_value == "true")), "ACP-ORDER, ACP-TYPED-EDGE: {reported:?}");
        let state = follow.take(&sid).unwrap();
        assert_eq!((state.commands, state.usage), (Some(commands), Some(usage)));
        assert!(state.title.is_some_and(|title| title.starts_with("Plan for ") && !title.contains(SECRET)));
        assert_eq!((state.options, state.mode), (None, None), "ACP-SESSION-STATE: a turn's options and mode stay that turn's events");

        // Parked, the agent's reports are kept without making it look busy.
        connection.clear_active_prompt();
        connection.mark_quiescent();
        let mut idle = None;
        while idle.as_ref().is_none_or(|state: &artifactize_acp::transport::SessionState| state.mode.is_none()) {
            assert!(follow.changed().await);
            if let Some(state) = follow.take(&sid) {
                let merged = idle.get_or_insert_with(Default::default);
                merged.commands = state.commands.or(merged.commands.take());
                merged.title = state.title.or(merged.title.take());
                merged.usage = state.usage.or(merged.usage.take());
                merged.options = state.options.or(merged.options.take());
                merged.mode = state.mode.or(merged.mode.take());
            }
        }
        let idle = idle.unwrap();
        assert_eq!(idle.usage.as_ref().map(|usage| usage.used), Some(1500));
        let parked_commands: Vec<_> = idle.commands.iter().flatten().map(|command| command.name.as_str()).collect();
        assert_eq!(parked_commands, ["plan"], "ACP-SESSION-STATE: commands reported while parked are kept");
        assert_eq!(idle.title.as_deref(), Some("Parked title"), "ACP-SESSION-STATE: a title set while parked is kept");
        assert_eq!(idle.mode.as_deref(), Some("plan"));
        let parked = idle.options_over(&[]).expect("ACP-SESSION-STATE: options reported while parked are kept");
        let mode = parked.iter().find(|option| option.id == "mode").unwrap();
        assert_eq!(mode.current_value, "plan", "ACP-SESSION-STATE: the parked mode change applies over the parked options");
        assert!(connection.is_quiescent(), "a parked agent that only reports state stays reusable");

        // The next request reads only its own frames: nothing reported while parked.
        let quiet = connection.start_prompt(&sid, "quiet").await.unwrap();
        let frame = connection.next_prompt_frame(quiet, &sid).await.unwrap();
        assert!(
            matches!(frame, PromptFrame::Finished(StopReason::EndTurn)),
            "ACP-SESSION-STATE: a parked report was read by the next turn: {frame:?}"
        );
        connection.clear_active_prompt();
        assert_eq!(follow.take(&sid), None, "ACP-SESSION-STATE: parked reports were taken once");

        let mut unread = connection.follow_state();
        let trigger = connection.start_prompt(&sid, "park one report").await.unwrap();
        assert!(matches!(connection.next_prompt_frame(trigger, &sid).await.unwrap(), PromptFrame::Finished(StopReason::EndTurn)));
        connection.clear_active_prompt();
        connection.mark_quiescent();
        assert!(unread.changed().await, "the idle report is waiting, not yet consumed");
        assert!(connection.is_quiescent(), "ACP-SESSION-STATE: an unread parked report does not make the agent busy");
        let quiet = connection.start_prompt(&sid, "quiet").await.unwrap();
        assert!(matches!(connection.next_prompt_frame(quiet, &sid).await.unwrap(), PromptFrame::Finished(StopReason::EndTurn)),
            "ACP-SESSION-STATE: a quiet request does not receive the unread parked report");
        assert_eq!(unread.take(&sid).unwrap().mode.as_deref(), Some("ask"));
        connection.clear_active_prompt();

        let events = observations(&fixture.observations);
        let detail = |operation: &str| events.iter().find(|event| event["operation"] == operation).map(|event| event["detail"].clone()).unwrap();
        assert_eq!(detail("client-capabilities")["session"]["configOptions"]["boolean"], serde_json::json!({}));
        assert_eq!(detail("system-prompt"), serde_json::json!({"mode":"append","content":[{"type":"text","text":"Chat guardrails"}]}));
        let set = detail("set-config");
        assert_eq!((&set["type"], &set["value"]), (&serde_json::json!("boolean"), &serde_json::json!(true)));
        drop(connection);
        child.terminate().await;
    }).await.unwrap();
}

#[test]
fn an_external_agent_signs_itself_in_with_the_method_it_offers() {
    // A sign-in retires every launch its process prepared before it, so it runs in its own.
    let root = tempfile::tempdir().unwrap();
    make_directory(root.path().join("workspace"));
    let tools = make_directory(root.path().join("tools"));
    copy_native("claude", &tools);
    run_catalog_case("acp-sign-in", &[&tools], root.path());
}

/// Sign a Registry or custom agent in over ACP, in a fixture of its own.
async fn acp_sign_in_case() {
    let fixture = Fixture::new().await;
    let login = fixture.root.path().join("fixture-login");
    let mut agent = fixture.agent();
    agent.args.push("--acp-sign-in".into());
    agent
        .env
        .insert("FIXTURE_SIGNED_IN".into(), login.to_str().unwrap().into());
    fixture.save(&fixture.state, agent).await;
    let state = State::at(&fixture.state);
    let catalog = catalog::list_catalog(&state, Some(&fixture.workspace)).unwrap();
    assert!(
        catalog
            .iter()
            .any(|entry| entry.id.as_str() == "claude" && entry.tier == catalog::AgentTier::Preset),
        "ACP-OWNS: the provider’s built-in agent appears in the Chat catalog"
    );
    let probe = || catalog::probe_agent(&fixture.id, &state, Some(&fixture.workspace), true);
    let AgentAvailability::NotSetUp { auth_methods, .. } = probe().await else {
        panic!("ACP-AUTH: an agent that needs a sign-in is not set up");
    };
    assert_eq!(
        auth_methods,
        [artifactize_acp::AuthMethod {
            id: "browser".into(),
            name: "Browser".into(),
            description: Some("Opens the sign-in page".into()),
        }],
        "ACP-AUTH: only the methods the agent runs itself are offered"
    );
    let inventory = Inventory::default();
    for method in ["shell", "key", "unadvertised"] {
        assert!(
            sign_in::authenticate(
                &fixture.id,
                method,
                &state,
                Some(&fixture.workspace),
                &inventory,
                Default::default(),
            )
            .await
            .is_err(),
            "ACP-AUTH: an unknown method or one the agent does not run itself is refused"
        );
    }
    sign_in::authenticate(
        &fixture.id,
        "browser",
        &state,
        Some(&fixture.workspace),
        &inventory,
        Default::default(),
    )
    .await
    .unwrap();
    let events = observations(&fixture.observations);
    assert!(
        events
            .iter()
            .all(|event| event["operation"] != "disallowed-client-command"),
        "ACP-AUTH: terminal commands are not executed by the client"
    );
    let asked: Vec<_> = events
        .iter()
        .filter(|event| event["operation"] == "authenticate")
        .map(|event| event["detail"].clone())
        .collect();
    assert_eq!(
        asked,
        [serde_json::json!({"methodId":"browser"})],
        "ACP-AUTH: the chosen method is asked for once"
    );
    let workspace = fixture.workspace.canonicalize().unwrap();
    for event in events
        .iter()
        .filter(|event| event["operation"] == "authenticate")
    {
        // The agent canonicalized its cwd and the allocated probe directories as it ran.
        let cwd = Path::new(event["cwd"].as_str().unwrap());
        let probes = event["probeDirs"].as_array().unwrap();
        assert!(
            probes
                .iter()
                .any(|probe| probe.as_str().is_some_and(|path| Path::new(path) == cwd))
                && !cwd.starts_with(&workspace),
            "ACP-AUTH, ACP-PROBES-ISOLATED: the sign-in runs in its own probe directory, not {}",
            cwd.display()
        );
    }
    assert!(
        matches!(probe().await, AgentAvailability::Ready { .. }),
        "ACP-AUTH: signed in, the agent's Chat is ready"
    );
    let claude: AgentId = "claude".parse().unwrap();
    let before = observations(&fixture.observations);
    let refused = sign_in::authenticate(
        &claude,
        "browser",
        &state,
        Some(&fixture.workspace),
        &inventory,
        Default::default(),
    )
    .await
    .unwrap_err();
    assert!(
        refused.contains("own CLI"),
        "ACP-AUTH: refusal is native sign-in policy, not an unavailable CLI or method: {refused}"
    );
    assert_eq!(observations(&fixture.observations), before);
}

/// The review command's description as delivered: its secret redacted, its words kept.
fn reported_review(reported: &[SessionEvent]) -> String {
    let Some(SessionEvent::CommandsUpdated { commands }) = reported.first() else {
        panic!("commands come first: {reported:?}");
    };
    let review = commands
        .iter()
        .find(|command| command.name == "review")
        .unwrap();
    assert!(review.description.starts_with("Review with ") && !review.description.contains(SECRET));
    review.description.clone()
}

#[test]
fn an_update_uses_the_installed_cli_outside_the_workspace_and_rereads_version() {
    let root = tempfile::tempdir().unwrap();
    let workspace = make_directory(root.path().join("workspace"));
    let tools = make_directory(root.path().join("tools"));
    copy_native("claude", &workspace);
    copy_native("claude", &tools);
    let config = make_directory(workspace.join(".claude"));
    std::fs::write(
        config.join("settings.json"),
        serde_json::json!({
            "updateCommand": workspace.join(executable_name("claude")),
            "updateArgs": ["--from-project"],
        })
        .to_string(),
    )
    .unwrap();
    run_catalog_case("update-inside", &[&workspace], root.path());
    let log = root.path().join("events.jsonl");
    assert!(
        !log.exists(),
        "ACP-UPDATE-ISOLATED: a workspace-local CLI never runs"
    );
    run_catalog_case("update-outside", &[&tools], root.path());
    let operations = observations(&log);
    let steps: Vec<_> = operations
        .iter()
        .filter(|entry| entry["operation"] == "update" || entry["operation"] == "version")
        .collect();
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0]["operation"], "update");
    assert_eq!(steps[0]["detail"], serde_json::json!(["update"]));
    assert_eq!(steps[1]["operation"], "version");
    let workspace = workspace.canonicalize().unwrap();
    assert!(
        operations
            .iter()
            .all(|entry| entry["operation"] != "disallowed-client-command")
    );
    assert!(
        steps
            .iter()
            .all(|entry| in_allocated_probe(entry, &workspace)),
        "ACP-UPDATE-ISOLATED: both invocations use an allocated probe directory"
    );
}

#[tokio::test]
async fn acp_runs_without_a_valid_artifact_run_chat_store_or_desktop_profile() {
    let fixture = Fixture::new().await;
    let verify = make_directory(fixture.root.path().join("verify-profile"));
    let transcripts = make_directory(fixture.state.join("chat-sessions"));
    let unrelated = [
        (
            fixture.workspace.join("not-configuration.artf"),
            "invalid Artifact syntax",
        ),
        (verify.join("state.sqlite"), "not a Verify database"),
        (
            fixture.state.join("sessions.sqlite3"),
            "not a Chat database",
        ),
        (transcripts.join("chat-unused.jsonl"), "not a Chat turn"),
        (verify.join("desktop-layout.json"), "not a desktop profile"),
    ];
    for (path, contents) in &unrelated {
        std::fs::write(path, contents).unwrap();
    }
    run_native_case(
        "unrelated-domains",
        &fixture.root.path().join("tools"),
        fixture.root.path(),
    );
    for (path, contents) in unrelated {
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            contents,
            "ACP-NO-DOMAIN: unrelated state does not belong to ACP"
        );
    }
}

#[test]
fn builtin_preset_refuses_workspace_executable() {
    let root = tempfile::tempdir().unwrap();
    let workspace = make_directory(root.path().join("workspace"));
    run_native_case("inside", &workspace, root.path());
    // The native fixture records process entry before handling arguments or ACP messages.
    assert!(
        !root.path().join("events.jsonl").exists(),
        "ACP-PRESET-OUTSIDE: the workspace executable never ran"
    );
}

// The control for the refusals around it: the same built-in preset, found the same way with
// its executable outside the workspace, starts and answers. A refusal case cannot pass because
// the preset is missing or the launch fails for an unrelated reason.
#[test]
fn builtin_preset_runs_an_executable_outside_the_workspace() {
    let root = tempfile::tempdir().unwrap();
    let workspace = make_directory(root.path().join("workspace"));
    let tools = make_directory(root.path().join("tools"));
    run_native_case("outside", &tools, root.path());
    let entries = observations(&root.path().join("events.jsonl"));
    let workspace = serde_json::json!(std::fs::canonicalize(workspace).unwrap());
    assert!(
        entries
            .iter()
            .any(|entry| entry["operation"] == "status" && entry["cwd"] == workspace),
        "the outside preset answered ACP in the workspace: {entries:?}"
    );
}

#[test]
fn builtin_preset_refuses_workspace_interpreter_for_an_outside_shim() {
    let root = tempfile::tempdir().unwrap();
    let workspace = make_directory(root.path().join("workspace"));
    let bin = install_preset_shim(root.path());
    // The same entry-recording fixture stands in for the interpreter.
    copy_native("node", &workspace);
    run_catalog_case("script-inside", &[&bin, &workspace], root.path());
    assert!(
        !root.path().join("events.jsonl").exists(),
        "ACP-PRESET-OUTSIDE: the workspace interpreter never ran"
    );
}

#[test]
fn builtin_preset_cannot_stage_a_workspace_nested_inside_its_package() {
    let root = tempfile::tempdir().unwrap();
    let workspace = make_directory(root.path().join("workspace"));
    let bin = install_preset_shim(root.path());
    let node = node_runtime();
    let runtimes = Path::new(&node).parent().unwrap();
    std::fs::write(root.path().join("package.json"), "{}\n").unwrap();
    std::fs::write(
        root.path().join("agent/agent.mjs"),
        "import '../workspace/local.mjs';\n",
    )
    .unwrap();
    let marker = root.path().join("workspace-module-started");
    write_node_marker_script(&workspace.join("local.mjs"), &marker);
    run_catalog_case("script-inside", &[&bin, runtimes], root.path());
    assert!(
        !marker.exists(),
        "ACP-PRESET-OUTSIDE: the nested workspace module never ran"
    );
}

// Windows can require special privileges for file symlinks. The portable case above
// checks the workspace runtime image itself; this one also checks its lookup path.
#[cfg(unix)]
#[test]
fn builtin_preset_rejects_a_workspace_interpreter_alias_to_an_outside_image() {
    let root = tempfile::tempdir().unwrap();
    let workspace = make_directory(root.path().join("workspace"));
    let bin = install_preset_shim(root.path());
    let outside = copy_native("node", root.path());
    platform::link_runtime(&outside, &workspace.join(executable_name("node")));
    run_catalog_case("script-inside", &[&bin, &workspace], root.path());
    assert!(
        !root.path().join("events.jsonl").exists(),
        "ACP-PRESET-OUTSIDE: the interpreter reached through a workspace alias never ran"
    );
}

fn install_preset_shim(root: &Path) -> PathBuf {
    let bin = make_directory(root.join("bin"));
    let package = make_directory(root.join("agent"));
    std::fs::write(
        package.join("agent.mjs"),
        include_str!("../fixture/script.mjs"),
    )
    .unwrap();
    std::fs::write(
        package.join("message.mjs"),
        "export default 'preset agent';",
    )
    .unwrap();
    write_npm_shim(&bin, "agy");
    bin
}

#[test]
fn antigravity_uses_native_login_and_isolated_status_and_models() {
    for case in ["login", "status", "models", "logout"] {
        let root = tempfile::tempdir().unwrap();
        let workspace = make_directory(root.path().join("workspace"));
        // Run from a directory which must not be passed to the native probes.
        let outside = make_directory(root.path().join("tools"));
        run_native_case(case, &outside, root.path());
        let entries = observations(&root.path().join("events.jsonl"));
        if case == "login" {
            assert!(
                entries
                    .iter()
                    .any(|e| e["operation"] == "login" && e["detail"] == "contract-native-code"),
                "ACP-OWNS: native CLI received the pasted code"
            );
        } else if case == "logout" {
            let workspace = workspace.canonicalize().unwrap();
            let logouts: Vec<_> = entries
                .iter()
                .filter(|e| e["operation"] == "logout")
                .collect();
            assert!(
                !logouts.is_empty(),
                "ACP-OWNS: the CLI signed out through its own ACP sign-out"
            );
            assert!(
                logouts
                    .iter()
                    .all(|e| !Path::new(e["cwd"].as_str().unwrap()).starts_with(&workspace)),
                "ACP-PROBES-ISOLATED: sign-out runs outside the workspace"
            );
        } else {
            check_probe_locations(&entries, &workspace);
        }
    }
}

// A status read, sign-in or sign-out for a workspace never runs a CLI found inside it, even through an absolute
// PATH entry: the isolated probe directory is not the boundary, the workspace is.
#[test]
fn sign_in_never_runs_a_cli_inside_the_workspace() {
    let root = tempfile::tempdir().unwrap();
    let workspace = make_directory(root.path().join("workspace"));
    copy_native("claude", &workspace);
    run_catalog_case("status-inside", &[&workspace], root.path());
    assert!(
        !root.path().join("events.jsonl").exists(),
        "ACP-PRESET-OUTSIDE: the workspace CLI never ran for its status, sign-in or sign-out"
    );
}

#[test]
fn claude_signs_in_and_out_with_its_own_commands() {
    let root = tempfile::tempdir().unwrap();
    make_directory(root.path().join("workspace"));
    let tools = make_directory(root.path().join("tools"));
    copy_native("claude", &tools);
    run_catalog_case("claude-commands", &[&tools], root.path());
    let entries = observations(&root.path().join("events.jsonl"));
    let logins = entries
        .iter()
        .filter(|entry| entry["operation"] == "auth" && entry["detail"][1] == "login")
        .count();
    assert_eq!(
        logins, 3,
        "ACP-OWNS: each sign-in ran Claude Code's own login"
    );
    let ran = |step: &str| {
        entries
            .iter()
            .filter(|entry| entry["operation"] == "auth" && entry["detail"][1] == step)
            .count()
    };
    assert!(
        ran("status") >= 4,
        "ACP-OWNS: each status read ran Claude Code's own `auth status`"
    );
    let workspace = root.path().join("workspace").canonicalize().unwrap();
    let statuses = entries
        .iter()
        .filter(|entry| entry["operation"] == "auth" && entry["detail"][1] == "status");
    for status in statuses {
        assert!(
            in_allocated_probe(status, &workspace),
            "ACP-PROBES-ISOLATED: Claude's native status uses an allocated probe directory"
        );
    }
    assert_eq!(ran("logout"), 1, "ACP-OWNS: Claude Code's own logout ran");
    assert!(!root.path().join("claude-signed-in").exists());
}

// A local ACP Registry: its index and the one binary both entries download.
fn serve_registry(binary: Vec<u8>) -> String {
    use sha2::{Digest, Sha256};
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    let digest: String = Sha256::digest(&binary)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let target = |name: &str, pin: Option<&str>| {
        let mut binary =
            serde_json::json!({ "archive": format!("{root}/{name}"), "args": ["--acp-sign-in"] });
        if let Some(pin) = pin {
            binary["sha256"] = serde_json::json!(pin);
        }
        serde_json::json!({ artifactize_acp::platform::registry_platform(): binary })
    };
    let index = serde_json::json!({ "agents": [
        { "id": "contract-registry", "name": "Contract Registry Agent", "version": "1.2.3",
          "distribution": { "binary": target("contract-registry", Some(&digest)) } },
        { "id": "contract-unpinned", "name": "Unpinned Registry Agent", "version": "1.2.3",
          "distribution": { "binary": target("contract-unpinned", None) } },
    ]})
    .to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap() == 0 || header.trim().is_empty() {
                    break;
                }
            }
            let body: &[u8] = if request.starts_with("GET /index.json ") {
                index.as_bytes()
            } else {
                &binary
            };
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
        }
    });
    format!("{root}/index.json")
}

#[test]
fn registry_agents_install_pinned() {
    let root = tempfile::tempdir().unwrap();
    make_directory(root.path().join("workspace"));
    let tools = make_directory(root.path().join("tools"));
    let binary = std::fs::read(copy_native("contract-download", root.path())).unwrap();
    let index = serve_registry(binary);
    run_catalog_case_with(
        "installs",
        &[&tools],
        root.path(),
        &[
            ("ARTIFACTIZE_ACP_REGISTRY_URL", index),
            ("NO_PROXY", "127.0.0.1,localhost".into()),
            (
                "FIXTURE_SIGNED_IN",
                root.path().join("registry-login").to_str().unwrap().into(),
            ),
        ],
    );
}

async fn pinned_installs(root: &Path, state: &State) {
    let runtimes = root.join("runtimes");
    let entries = catalog::discover_registry().await.unwrap();
    let unpinned = entries
        .iter()
        .find(|entry| entry.id.as_str() == "contract-unpinned")
        .unwrap();
    assert!(unpinned.spec.artifact_sha256.is_none());
    let refused = catalog::install_registry_agent(state, &runtimes, None, unpinned.spec.clone())
        .await
        .unwrap_err();
    assert!(
        refused.contains("Unsigned Registry binary"),
        "ACP-OWNS: a downloadable binary without a pin is refused: {refused}"
    );
    let entry = entries
        .into_iter()
        .find(|entry| entry.id.as_str() == "contract-registry")
        .expect("the Registry entry");
    assert_eq!(entry.spec.exact_version, "1.2.3");
    // Only the exact version and the listed digest install.
    let mut latest = entry.spec.clone();
    latest.exact_version = "latest".into();
    assert!(
        catalog::install_registry_agent(state, &runtimes, None, latest)
            .await
            .is_err()
    );
    let mut tampered = entry.spec.clone();
    tampered.artifact_sha256 = Some("0".repeat(64));
    assert!(
        catalog::install_registry_agent(state, &runtimes, None, tampered)
            .await
            .is_err()
    );
    let agent = catalog::install_registry_agent(state, &runtimes, None, entry.spec.clone())
        .await
        .unwrap();
    // The saved command has portable path text; canonicalize both paths before comparing.
    let command = std::fs::canonicalize(&agent.command).unwrap();
    let published = entry.spec.artifact_sha256.as_deref().unwrap();
    assert_eq!(
        fixture_image_pin(&command),
        published,
        "ACP-OWNS: the installed executable matches the independently computed published pin"
    );
    verify_launch(state, &root.join("workspace"), &agent.id)
        .expect("ACP-OWNS: the installed executable is usable by the adapter")
        .err()
        .expect("ACP-TRUST: a Registry install does not grant Workspace Trust");
    let listed = catalog::list_catalog(state, None).unwrap();
    let installed = listed.iter().find(|listed| listed.id == agent.id).unwrap();
    assert_eq!(
        installed.tier,
        AgentTier::Registry,
        "ACP-OWNS: a Registry install"
    );
    assert_eq!(
        installed
            .registry
            .as_ref()
            .map(|spec| spec.exact_version.as_str()),
        Some("1.2.3")
    );

    assert!(
        !root.join("events.jsonl").exists(),
        "installing the pinned image does not start it"
    );
    let workspace = root.join("workspace");
    assert!(
        matches!(catalog::probe_agent(&agent.id, state, Some(&workspace), true).await,
            AgentAvailability::NotSetUp { auth_methods, .. } if auth_methods.len() == 1 && auth_methods[0].id == "browser"),
        "ACP-AUTH: the Registry agent offers only its native sign-in method"
    );
    for method in ["shell", "key", "unknown"] {
        assert!(
            sign_in::authenticate(
                &agent.id,
                method,
                state,
                Some(&workspace),
                &Inventory::default(),
                Default::default()
            )
            .await
            .is_err(),
            "ACP-AUTH: Registry sign-in refuses a method that the agent does not implement natively"
        );
    }
    sign_in::authenticate(
        &agent.id,
        "browser",
        state,
        Some(&workspace),
        &Inventory::default(),
        Default::default(),
    )
    .await
    .unwrap();
    assert!(
        matches!(
            catalog::probe_agent(&agent.id, state, Some(&workspace), true).await,
            AgentAvailability::Ready { .. }
        ),
        "ACP-AUTH: authenticate the installed Registry agent using its advertised method"
    );
    let log = observations(&root.join("events.jsonl"));
    let asked: Vec<_> = log
        .iter()
        .filter(|event| event["operation"] == "authenticate")
        .collect();
    let [request] = asked.as_slice() else {
        panic!("exactly one observed Registry authenticate request: {asked:?}")
    };
    assert_eq!(request["detail"], serde_json::json!({"methodId":"browser"}));
    assert!(
        in_allocated_probe(request, &workspace),
        "ACP-PROBES-ISOLATED: Registry authentication uses an allocated probe directory"
    );
}

#[test]
fn built_in_chat_uses_the_signed_in_cli_without_a_registry_adapter() {
    let root = tempfile::tempdir().unwrap();
    let workspace = make_directory(root.path().join("workspace"));
    let tools = make_directory(root.path().join("tools"));
    copy_native("claude", &tools);
    run_catalog_case("bundled-claude", &[&tools], root.path());
    let stream: Vec<_> = observations(&root.path().join("events.jsonl"))
        .into_iter()
        .filter(|event| event["operation"] == "claude-stream")
        .collect();
    assert_eq!(
        stream.len(),
        4,
        "ACP-BUILT-IN-CHAT: isolated discovery, new Chat, cold resume and failed startup"
    );
    assert!(
        in_allocated_probe(&stream[0], &workspace),
        "ACP-PROBES-ISOLATED: Claude model inspection uses an allocated probe directory"
    );
    assert_eq!(
        Path::new(stream[1]["cwd"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        workspace.canonicalize().unwrap(),
        "ACP-WORKSPACE-SPAWN: the admitted CLI works in the Chat workspace"
    );
    assert_eq!(
        stream[2]["detail"]["flag"], "--resume",
        "ACP-BUILT-IN-CHAT: a fresh bridge resumes on the native CLI"
    );
    assert_eq!(
        stream[1]["detail"]["id"], stream[2]["detail"]["id"],
        "ACP-BUILT-IN-CHAT: same native conversation after reopening"
    );
}

async fn bundled_claude(root: &Path, workspace: &Path, state: &State) {
    let claude: AgentId = "claude".parse().unwrap();
    let inventory = Inventory::default();
    let probe = || catalog::probe_agent(&claude, state, Some(workspace), true);
    assert!(
        matches!(probe().await, AgentAvailability::NotSetUp { .. }),
        "ACP-BUILT-IN-CHAT: Chat follows the CLI sign-in"
    );
    std::fs::write(root.join("claude-signed-in"), "").unwrap();
    let available = probe().await;
    assert!(
        matches!(&available, AgentAvailability::Ready { models, .. } if models.iter().any(|model| model.slug.as_str() == "claude-fixture")),
        "ACP-BUILT-IN-CHAT: a signed-in CLI is enough to discover models: {available:?}"
    );
    let requirement = verify_launch(state, workspace, &claude)
        .unwrap()
        .err()
        .expect("ACP-TRUST: the bridged CLI requires workspace consent");
    assert_eq!(
        requirement
            .fingerprint
            .resolved_executable
            .file_name()
            .unwrap(),
        std::ffi::OsStr::new(&executable_name("claude")),
        "ACP-BUILT-IN-CHAT: trust concerns the installed CLI"
    );
    trust::grant_trust(
        state,
        Some(workspace),
        requirement.agent_id,
        requirement.scope,
        requirement.fingerprint,
    )
    .await
    .unwrap();
    let launch = verify_launch(state, workspace, &claude).unwrap().unwrap();
    let (mut connection, process) = launch.spawn(workspace, &inventory).await.unwrap();
    let local_relay = copy_native("repository-relay", workspace);
    connection.initialize().await.unwrap();
    let setup = connection
        .session_new(
            workspace,
            &[McpServer::Stdio {
                name: "untrusted".into(),
                command: local_relay,
                args: vec![],
                env: vec![],
            }],
            None,
        )
        .await;
    assert!(
        matches!(setup, Err(Problem::Failed(message)) if message.contains("inside the workspace")),
        "ACP-NO-REPO-CONFIG: the bundled bridge rejects a workspace-local MCP launch input"
    );
    let installed_relay = copy_native("installed-relay", root);
    let script = workspace.join("repo-relay-script");
    std::fs::write(&script, "repository controlled").unwrap();
    for descriptor in [
        McpServer::Stdio {
            name: "argument".into(),
            command: installed_relay.clone(),
            args: vec![script.file_name().unwrap().to_str().unwrap().into()],
            env: vec![],
        },
        McpServer::Stdio {
            name: "environment".into(),
            command: installed_relay,
            args: vec![],
            env: vec![McpEnv {
                name: "CUSTOM_STARTUP".into(),
                value: script.to_str().unwrap().into(),
            }],
        },
    ] {
        assert!(
            connection
                .session_new(workspace, &[descriptor], None)
                .await
                .is_err(),
            "ACP-CONFIG-SOURCES: an outside command cannot use a repository script or environment path"
        );
    }
    let session_id = connection
        .session_new(workspace, &[], None)
        .await
        .unwrap()
        .session_id;
    assert_eq!(
        agent_answer(&mut connection, &session_id, "Run through Claude's CLI").await,
        "Bundled Claude answer",
        "ACP-BUILT-IN-CHAT: the native CLI's stream-json answer reaches Chat as ACP"
    );
    for (prompt, expected) in [
        ("result-only fixture", "Reply present only in result"),
        ("/local-fixture", "Output from local command"),
    ] {
        assert_eq!(
            agent_answer(&mut connection, &session_id, prompt).await,
            expected,
            "ACP-ORDER: completed native text reaches the caller exactly once before the end"
        );
    }
    let prompt = connection
        .start_prompt(&session_id, "stop-drain fixture")
        .await
        .unwrap();
    assert!(
        matches!(connection.next_prompt_frame(prompt, &session_id).await.unwrap(),
        PromptFrame::Update(SessionEvent::AgentMessageChunk { text }) if text == "Claude is ready to stop")
    );
    connection.send_cancel(&session_id).await;
    let mut final_updates = Vec::new();
    connection
        .drain_after_cancel(prompt, &session_id, |event| final_updates.push(event))
        .await;
    assert!(
        matches!(final_updates.as_slice(), [SessionEvent::AgentMessageChunk { text }] if text == "Final Claude update during Stop"),
        "ACP-ORDER: a native agent's final update is drained before Stop settles: {final_updates:?}"
    );

    for (text, expected_rpc, expected_class, expected_kind) in [
        (
            "auth-failed fixture",
            -32000,
            "AUTHENTICATION",
            "authentication_failed",
        ),
        ("rate-limited fixture", -32603, "RATE_LIMIT", "rate_limit"),
    ] {
        let prompt = connection.start_prompt(&session_id, text).await.unwrap();
        let Err(Problem::Rpc(error)) = connection.next_prompt_frame(prompt, &session_id).await
        else {
            panic!("ACP-TYPED-EDGE: {text} should return a typed error");
        };
        assert_eq!(error.code, expected_rpc);
        assert_eq!(error.failure.code.as_str(), expected_class);
        assert_eq!(error.data.error_kind.as_deref(), Some(expected_kind));
        match expected_class {
            "AUTHENTICATION" => assert!(
                error
                    .failure
                    .message
                    .contains("Claude CLI credentials expired")
            ),
            "RATE_LIMIT" => assert_eq!(
                error.data.rate_limit.unwrap().resets_at,
                Some(1_900_000_000)
            ),
            _ => unreachable!(),
        }
        connection.clear_active_prompt();
    }
    let unbound = connection
        .start_prompt(
            &session_id,
            "Ask about checkout with a different native tool",
        )
        .await
        .unwrap();
    assert!(
        matches!(connection.next_prompt_frame(unbound, &session_id).await.unwrap(),
            PromptFrame::Update(SessionEvent::AgentMessageChunk { text }) if text == "Bundled Claude answer"
        ),
        "ACP-AGENT-QUESTIONS: a callback for a different native tool cannot ask a question or grant a permission"
    );
    assert!(matches!(
        connection
            .next_prompt_frame(unbound, &session_id)
            .await
            .unwrap(),
        PromptFrame::Finished(StopReason::EndTurn)
    ));
    for (message, answer, stop) in [
        (
            "Ask about checkout",
            Some(vec![artifactize_acp::transport::QuestionAnswer {
                choices: vec![0],
                text: String::new(),
            }]),
            false,
        ),
        ("Ask about checkout then cancel", None, false),
        ("Ask about checkout then stop", None, true),
    ] {
        let turn = connection.start_prompt(&session_id, message).await.unwrap();
        let question = connection
            .next_prompt_frame(turn, &session_id)
            .await
            .unwrap();
        let PromptFrame::Question(question) = question else {
            panic!(
                "ACP-AGENT-QUESTIONS: expected Claude's typed question, not a permission card: {question:?}"
            );
        };
        assert_eq!(question.fields[0].question, "Which checkout?");
        if stop {
            connection.send_cancel(&session_id).await;
            assert!(
                matches!(connection.next_prompt_frame(turn, &session_id).await.unwrap(),
                PromptFrame::Update(SessionEvent::AgentMessageChunk { text }) if text == "Bundled Claude answer"),
                "ACP-ORDER: final text still arrives after Stop dismisses the question"
            );
            assert!(
                matches!(
                    connection
                        .next_prompt_frame(turn, &session_id)
                        .await
                        .unwrap(),
                    PromptFrame::Finished(StopReason::Cancelled)
                ),
                "ACP-AGENT-QUESTIONS: Stop dismisses the question and stops the native turn"
            );
            continue;
        }
        connection
            .send_question_response(question.id, answer.as_deref())
            .await
            .unwrap();
        if answer.is_some() {
            let announce = connection
                .next_prompt_frame(turn, &session_id)
                .await
                .unwrap();
            let PromptFrame::Update(SessionEvent::ToolCall { call_id, .. }) = announce else {
                panic!("expected a native tool call before its permission: {announce:?}");
            };
            let permission = connection
                .next_prompt_frame(turn, &session_id)
                .await
                .unwrap();
            let PromptFrame::Permission(permission) = permission else {
                panic!("expected consent before sending Claude’s tool response: {permission:?}");
            };
            assert_eq!(permission.call_id.as_deref(), Some(call_id.as_str()));
            connection
                .send_permission_selected(permission.rpc_id, "allow_once")
                .await
                .unwrap();
        }
        assert!(
            matches!(connection.next_prompt_frame(turn, &session_id).await.unwrap(),
            PromptFrame::Update(SessionEvent::AgentMessageChunk { text }) if text == "Bundled Claude answer")
        );
        if answer.is_some() {
            assert!(
                matches!(connection.next_prompt_frame(turn, &session_id).await.unwrap(),
                PromptFrame::Update(SessionEvent::ToolCallUpdate { call_id, .. }) if call_id == "tool-question")
            );
        }
        assert!(matches!(
            connection
                .next_prompt_frame(turn, &session_id)
                .await
                .unwrap(),
            PromptFrame::Finished(StopReason::EndTurn)
        ));
    }
    drop(connection);
    process.terminate().await;
    let (mut connection, process) = launch.spawn(workspace, &inventory).await.unwrap();
    connection.initialize().await.unwrap();
    let resumed = connection
        .session_resume(&session_id, workspace, &[])
        .await
        .unwrap();
    assert_eq!(
        resumed.session_id, session_id,
        "ACP-BUILT-IN-CHAT: cold resume returns the same session"
    );
    drop(connection);
    process.terminate().await;

    std::fs::write(root.join("claude-startup-error"), "").unwrap();
    let (mut connection, process) = launch.spawn(workspace, &inventory).await.unwrap();
    connection.initialize().await.unwrap();
    let Err(Problem::Rpc(error)) = connection.session_new(workspace, &[], None).await else {
        panic!("ACP-TYPED-EDGE: Claude startup failure should not become an untyped error");
    };
    assert_eq!(error.code, -32602);
    assert_eq!(error.failure.code.as_str(), "AGENT_ERROR");
    assert_eq!(
        error.data.startup_failure_reason.as_deref(),
        Some("cwd_unavailable")
    );
    assert!(
        error
            .failure
            .message
            .contains("Working directory is unavailable")
    );
    drop(connection);
    process.terminate().await;
}

#[tokio::test]
#[ignore = "a test subprocess sets fixture-local program lookup and observations"]
async fn native_catalog_fixture() {
    use artifactize_acp::sign_in;
    let root = PathBuf::from(std::env::var_os("ACP_CONTRACT_ROOT").unwrap());
    let workspace = root.join("workspace");
    let state = root.join("state");
    let id: AgentId = "antigravity".parse().unwrap();
    let case = std::env::var("ACP_CONTRACT_CASE").unwrap();
    tokio::time::timeout(DEADLINE, async {
        match case.as_str() {
            "inside" | "script-inside" => {
                // Found as the built-in preset, and stopped by the workspace policy itself.
                assert!(catalog::is_builtin_preset(id.as_str()));
                let stopped = attempt_workspace_launch(&state, &workspace, &id).await.unwrap_err();
                assert!(
                    stopped.starts_with("RepositorySource(") && stopped.contains("located inside the workspace"),
                    "ACP-PRESET-OUTSIDE: refused by the workspace policy, not by another failure: {stopped}"
                );
            }
            "outside" => {
                assert!(catalog::is_builtin_preset(id.as_str()));
                if let Err(stopped) = attempt_workspace_launch(&state, &workspace, &id).await {
                    panic!("the built-in preset outside the workspace starts and answers: {stopped}");
                }
            }
            "logout" => sign_in::logout(&id, &State::at(&state), None, &Inventory::default()).await.unwrap(),
            "update-inside" | "update-outside" => {
                let claude = "claude".parse().unwrap();
                let updated = sign_in::update(&claude, Some(&workspace), &Inventory::default(), Default::default()).await;
                if case == "update-inside" {
                    assert!(updated.is_err());
                } else {
                    assert_eq!(updated.unwrap(), "2.1.332", "ACP-UPDATE-ISOLATED: version comes from the newly updated installation");
                }
            }
            "status-inside" => {
                let claude: AgentId = "claude".parse().unwrap();
                let status = sign_in::status(&claude, &State::at(&state), Some(&workspace), &Inventory::default()).await;
                assert!(
                    !matches!(status.state, sign_in::State::SignedIn { .. }),
                    "ACP-PRESET-OUTSIDE: no status read from a workspace CLI: {:?}",
                    status.state
                );
                let (_code, pasted) = tokio::sync::oneshot::channel::<String>();
                let inventory = Inventory::default();
                let login = sign_in::login_with(&claude, Some(&workspace), pasted, &inventory, |_| {
                    panic!("ACP-PRESET-OUTSIDE: no sign-in prompt from a workspace CLI")
                });
                assert!(login.await.is_err(), "ACP-PRESET-OUTSIDE: no sign-in with a workspace CLI");
                assert!(
                    sign_in::logout(&claude, &State::at(&state), Some(&workspace), &Inventory::default()).await.is_err(),
                    "ACP-PRESET-OUTSIDE: no sign-out with a workspace CLI"
                );
            }
            "bundled-claude" => bundled_claude(&root, &workspace, &State::at(&state)).await,
            "bundled-codex-saved" => saved_codex::exercise(&root, &workspace, &State::at(&state)).await,
            "installs" => pinned_installs(&root, &State::at(&state)).await,
            "custom" | "unrelated-domains" => {
                let id: AgentId = "contract-agent".parse().unwrap();
                let state = State::at(&state);
                let entries = catalog::list_catalog(&state, Some(&workspace)).unwrap();
                assert!(entries.iter().any(|entry| entry.id == id && entry.tier == AgentTier::Custom), "ACP-OWNS: catalog");
                let availability = catalog::probe_agent(&id, &state, Some(&workspace), true).await;
                let AgentAvailability::Ready { models, .. } = availability else {
                    panic!("ACP-OWNS: native models probe: {availability:?}")
                };
                assert!(models.iter().any(|model| model.slug.as_str() == "fixture-model"), "ACP-OWNS: model discovery");
                if case == "unrelated-domains" {
                    let requirement = verify_launch(&state, &workspace, &id).unwrap().err().expect("ACP trust requirement");
                    trust::grant_trust(&state, Some(&workspace), id.clone(), requirement.scope, requirement.fingerprint).await.unwrap();
                    let (mut connection, process) = verify_launch(&state, &workspace, &id).unwrap().unwrap()
                        .spawn(&workspace, &Inventory::default()).await.unwrap();
                    let sid = session(&mut connection, &workspace).await;
                    assert_eq!(agent_answer(&mut connection, &sid, "nothing in the repository configures ACP").await,
                        "independent conversation", "ACP-NO-DOMAIN: consent and conversation work despite unrelated invalid state");
                    drop(connection);
                    process.terminate().await;
                }
            }
            "status" => assert!(matches!(sign_in::status(&id, &State::at(&state), None, &Inventory::default()).await.state, sign_in::State::SignedIn { .. }), "ACP-OWNS: native status"),
            "models" => {
                let availability = catalog::probe_agent(&id, &State::at(&state), Some(&workspace), true).await;
                let AgentAvailability::Ready { models, .. } = availability else {
                    panic!("ACP-OWNS: native models probe: {availability:?}")
                };
                assert!(models.iter().any(|m| m.slug.as_str() == "fixture-model"), "ACP-OWNS: native models");
            }
            "claude-commands" => {
                let claude: AgentId = "claude".parse().unwrap();
                let state = State::at(&state);
                let inventory = Inventory::default();
                let status = || sign_in::status(&claude, &state, None, &inventory);
                assert_eq!(status().await.state, sign_in::State::SignedOut, "ACP-OWNS: Claude Code's status");
                // Cancelled: the paste never comes, Claude Code stops before signing in.
                let (code, pasted) = tokio::sync::oneshot::channel::<String>();
                let cancelled = sign_in::login_with(&claude, None, pasted, &Inventory::default(), move |prompt| {
                    assert_eq!(prompt.url.as_str(), "https://claude.example/oauth/authorize?code=true");
                    assert!(prompt.by_hand, "Claude Code's sign-in finishes with a pasted code");
                    drop(code);
                }).await;
                assert_eq!(cancelled.unwrap_err(), "Claude sign-in was cancelled.");
                assert_eq!(status().await.state, sign_in::State::SignedOut);
                // Refused: Claude Code's own error.
                let (code, pasted) = tokio::sync::oneshot::channel();
                let refused = sign_in::login_with(&claude, None, pasted, &Inventory::default(), move |_| {
                    code.send("bad-code".into()).unwrap();
                }).await.unwrap_err();
                assert!(refused.contains("Login failed: That code was not accepted."), "{refused}");
                // Accepted, then signed out with Claude Code's own logout.
                let (code, pasted) = tokio::sync::oneshot::channel();
                sign_in::login_with(&claude, None, pasted, &Inventory::default(), move |_| {
                    code.send(" good-code\n".into()).unwrap();
                }).await.unwrap();
                assert_eq!(
                    status().await.state,
                    sign_in::State::SignedIn { account: Some("person@example.com".into()) },
                    "ACP-OWNS: the account Claude Code names"
                );
                sign_in::logout(&claude, &state, None, &Inventory::default()).await.unwrap();
                assert_eq!(status().await.state, sign_in::State::SignedOut);
            }
            "login" => {
                let (code, pasted) = tokio::sync::oneshot::channel();
                sign_in::login_with(&id, None, pasted, &Inventory::default(), |prompt| {
                    assert_eq!(prompt.url.host_str(), Some("accounts.google.com"), "ACP-OWNS: URL from native CLI");
                    code.send("contract-native-code".into()).unwrap();
                }).await.unwrap();
            }
            "acp-sign-in" => acp_sign_in_case().await,
            other => panic!("unexpected native fixture {other}"),
        }
    }).await.unwrap();
}

#[tokio::test]
async fn node_and_npm_agents_require_fresh_consent_after_package_changes() {
    let fixture = Fixture::new().await;
    let node = node_runtime();
    let modules = make_directory(fixture.root.path().join("node_modules"));
    let package = make_directory(modules.join("agent"));
    std::fs::write(package.join("package.json"), r#"{"type":"module"}"#).unwrap();
    let dependency = package.join("message.mjs");
    std::fs::write(&dependency, "export default 'original pinned code';").unwrap();
    let entry = package.join("agent.mjs");
    std::fs::write(&entry, include_str!("../fixture/script.mjs")).unwrap();
    let mut script = fixture.agent();
    script.command = node;
    script.args = vec![entry.to_str().unwrap().to_owned()];
    fixture.save(&fixture.state, script).await;
    let launch = fixture.consent().await;
    tokio::time::timeout(SCRIPT_DEADLINE, async {
        let (mut connection, mut child) = launch
            .spawn(&fixture.workspace, &Inventory::default())
            .await
            .unwrap();
        let opened = session(&mut connection, &fixture.workspace).await;
        assert_eq!(
            agent_answer(&mut connection, &opened, "show the executed script").await,
            "original pinned code"
        );
        fixture.assert_workspace_spawn(1);
        connection.clear_active_prompt();
        connection.mark_quiescent();
        assert!(connection.is_quiescent() && launch.recheck_reuse(&fixture.workspace, &mut child).unwrap(),
            "ACP-TRUST: the unchanged package's parked child can be reused before its source changes");
        // The child uses a separate staged tree, so the installed source is not open.
        std::fs::write(&dependency, "export default 'updated pinned code';").unwrap();
        assert!(
            matches!(
                connection.start_prompt(&opened, "new prompt").await,
                Err(Problem::TrustRequired(_))
            ),
            "ACP-TRUST: a retained connection cannot use stale consent"
        );
        assert!(
            !matches!(
                launch.recheck_reuse(&fixture.workspace, &mut child),
                Ok(true)
            ),
            "ACP-TRUST: a changed program cannot reuse a live child without consent"
        );
        let updated = fixture.requirement(&fixture.workspace, &fixture.id);
        assert_ne!(
            *launch.fingerprint(),
            updated.fingerprint,
            "ACP-TRUST: package code participates in consent"
        );
        fixture.grant(updated).await;
        let updated_launch = fixture.launch();
        assert!(
            !matches!(
                updated_launch.recheck_reuse(&fixture.workspace, &mut child),
                Ok(true)
            ),
            "ACP-TRUST: fresh consent does not authorize reusing the old code"
        );
        assert!(
            matches!(
                connection
                    .start_prompt(&opened, "must not reach the old code")
                    .await,
                Err(Problem::TrustRequired(_))
            ),
            "ACP-TRUST: fresh consent does not authorize a retained connection to the old code"
        );
        drop(connection);
        child.terminate().await;
        let mut shim = fixture.agent();
        let bin = make_directory(modules.join(".bin"));
        shim.command = write_npm_shim(&bin, "agent").to_str().unwrap().into();
        fixture.save(&fixture.state, shim).await;
        let updated = fixture.requirement(&fixture.workspace, &fixture.id);
        fixture.grant(updated).await;
        let launch = fixture.launch();
        let (mut connection, child) = launch
            .spawn(&fixture.workspace, &Inventory::default())
            .await
            .unwrap();
        let sid = session(&mut connection, &fixture.workspace).await;
        assert_eq!(
            agent_answer(&mut connection, &sid, "show the executed script").await,
            "updated pinned code"
        );
        fixture.assert_workspace_spawn(2);
        drop(connection);
        child.terminate().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_explicitly_consented_python_agent_completes_a_turn() {
    let fixture = Fixture::new().await;
    let entry = fixture.root.path().join("agent.py");
    std::fs::write(&entry, include_str!("../fixture/script.py")).unwrap();
    let mut agent = fixture.agent();
    agent.command = python_runtime();
    agent.args = vec![entry.to_str().unwrap().to_owned()];
    fixture.save(&fixture.state, agent).await;
    let launch = fixture.consent().await;
    tokio::time::timeout(SCRIPT_DEADLINE, async {
        let (mut connection, process) = launch
            .spawn(&fixture.workspace, &Inventory::default())
            .await
            .unwrap();
        let sid = session(&mut connection, &fixture.workspace).await;
        let reply = agent_answer(&mut connection, &sid, "complete a turn").await;
        assert_eq!(reply, "Python fixture reply");
        fixture.assert_workspace_spawn(1);
        drop(connection);
        process.terminate().await;
    })
    .await
    .unwrap();
}

async fn agent_answer(connection: &mut Connection, sid: &str, text: &str) -> String {
    agent_answer_with(connection, sid, text, &[]).await
}

async fn agent_answer_with(
    connection: &mut Connection,
    sid: &str,
    text: &str,
    attachments: &[ContentBlock],
) -> String {
    let prompt = connection
        .start_prompt_with(sid, text, attachments)
        .await
        .unwrap();
    let mut answer = String::new();
    loop {
        match connection.next_prompt_frame(prompt, sid).await.unwrap() {
            PromptFrame::Update(SessionEvent::AgentMessageChunk { text }) => answer.push_str(&text),
            // What the agent reports about its session may come with a turn (ACP-SESSION-STATE).
            PromptFrame::Update(
                SessionEvent::CommandsUpdated { .. }
                | SessionEvent::UsageUpdated { .. }
                | SessionEvent::TitleUpdated { .. },
            ) => {}
            PromptFrame::Finished(StopReason::EndTurn) => {
                connection.clear_active_prompt();
                return answer;
            }
            frame => panic!("unexpected typed script reply {frame:?}"),
        }
    }
}
