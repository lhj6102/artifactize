use artifactize_acp::{
    AgentId, Inventory,
    catalog::{self, AgentAvailability, CustomAgent, SecretEnvValue},
    transport::{PromptFrame, SessionEvent, StopReason, VerifiedAcpLaunch, verify_launch},
    trust,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

struct Fixture {
    _root: tempfile::TempDir,
    workspace: PathBuf,
    state: PathBuf,
    observations: PathBuf,
    program: PathBuf,
    id: AgentId,
}
const SECRET: &str = "explicit-contract-secret-880fd";
const DEADLINE: Duration = Duration::from_secs(30);

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let state = root.path().join("state");
        let observations = root.path().join("processes.jsonl");
        let image = Path::new(env!("CARGO_BIN_EXE_acp-contract-agent"));
        let program = root.path().join(image.file_name().unwrap());
        std::fs::copy(image, &program).unwrap();
        let fixture = Self {
            _root: root,
            workspace,
            state,
            observations,
            program,
            id: "contract-agent".parse().unwrap(),
        };
        catalog::save_custom_agent(
            Some(&fixture.state),
            Some(&fixture.workspace),
            fixture.agent(),
            [(
                "CHOSEN_SECRET".into(),
                SecretEnvValue::parse(SECRET).unwrap(),
            )]
            .into(),
            &[],
        )
        .await
        .unwrap();
        fixture
    }

    fn agent(&self) -> CustomAgent {
        let mut paths = vec![PathBuf::from("relative-entry")];
        if let Some(path) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&path));
        }
        CustomAgent {
            id: self.id.clone(),
            name: "Fixture agent".into(),
            command: self.program.to_str().unwrap().into(),
            args: vec![],
            env: BTreeMap::from([
                (
                    "OBSERVATIONS".into(),
                    self.observations.to_str().unwrap().into(),
                ),
                (
                    "PATH".into(),
                    std::env::join_paths(paths).unwrap().into_string().unwrap(),
                ),
            ]),
            secret_env_keys: vec![],
            registry: None,
            entrypoint_sha256: None,
        }
    }

    async fn consent(&self) -> VerifiedAcpLaunch {
        let requirement = verify_launch(&self.state, &self.workspace, &self.id)
            .unwrap()
            .err()
            .expect("consent required");
        assert!(
            !self.observations.exists(),
            "ACP-TRUST: no process before consent"
        );
        trust::grant_trust(
            Some(&self.state),
            Some(&self.workspace),
            self.id.clone(),
            requirement.scope,
            requirement.fingerprint,
        )
        .await
        .unwrap();
        verify_launch(&self.state, &self.workspace, &self.id)
            .unwrap()
            .expect("proved launch")
    }
    fn launches(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.observations)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

#[tokio::test]
async fn acp_typed_edge_order_redacted_and_workspace_spawn() {
    tokio::time::timeout(DEADLINE, async {
        let fixture = Fixture::new().await;
        let launch = fixture.consent().await;
        let (mut connection, process) = launch
            .spawn(&fixture.workspace, &Inventory::new([SECRET.to_owned()]))
            .await
            .unwrap();
        connection.initialize().await.unwrap();
        let opened = connection
            .session_new(&fixture.workspace, &[], None)
            .await
            .unwrap();
        let prompt = connection
            .start_prompt(&opened.session_id, "test")
            .await
            .unwrap();
        let mut fields = vec![];
        let mut text = String::new();
        loop {
            match connection
                .next_prompt_frame(prompt, &opened.session_id)
                .await
                .unwrap()
            {
                PromptFrame::Update(SessionEvent::AgentMessageChunk { text: chunk }) => {
                    text.push_str(&chunk);
                    if chunk == "four" {
                        fields.push("last");
                    }
                }
                PromptFrame::Update(SessionEvent::Plan { steps }) => {
                    assert_eq!(
                        steps[0].content, "two [REDACTED]",
                        "ACP-TYPED-EDGE / ACP-REDACTED"
                    );
                    fields.push("plan");
                }
                PromptFrame::Update(SessionEvent::ToolCall {
                    title,
                    output,
                    output_truncated,
                    ..
                }) => {
                    assert_eq!(title, "three", "ACP-TYPED-EDGE");
                    assert!(
                        output.unwrap().len() < 300_000 && output_truncated,
                        "ACP-REDACTED: bounded output"
                    );
                    fields.push("tool");
                }
                PromptFrame::Finished(StopReason::EndTurn) => break,
                frame => panic!("unexpected typed frame {frame:?}"),
            }
        }
        assert_eq!(fields, ["plan", "tool", "last"], "ACP-ORDER");
        assert_eq!(text, "one [REDACTED]four", "ACP-REDACTED: split credential");
        drop(connection);
        assert!(
            !process.terminate().await.contains(SECRET),
            "ACP-REDACTED: diagnostics"
        );
        let launches = fixture.launches();
        let cwd = std::fs::canonicalize(launches[0]["cwd"].as_str().unwrap()).unwrap();
        assert_eq!(
            cwd,
            std::fs::canonicalize(&fixture.workspace).unwrap(),
            "ACP-WORKSPACE-SPAWN"
        );
        assert_eq!(launches[0]["absolutePath"], true, "ACP-WORKSPACE-SPAWN");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn acp_trust_is_invalidated_by_changed_bytes_and_workspace() {
    let fixture = Fixture::new().await;
    let launch = fixture.consent().await;
    let sibling = fixture._root.path().join("another-workspace");
    std::fs::create_dir(&sibling).unwrap();
    assert!(
        launch.spawn(&sibling, &Inventory::default()).await.is_err(),
        "ACP-TRUST: different scope"
    );
    let mut image = std::fs::File::options()
        .append(true)
        .open(&fixture.program)
        .unwrap();
    use std::io::Write;
    image.write_all(b"changed bytes").unwrap();
    drop(image);
    assert!(
        launch
            .spawn(&fixture.workspace, &Inventory::default())
            .await
            .is_err(),
        "ACP-TRUST: no stale grant for a changed image"
    );
    assert!(
        !fixture.observations.exists(),
        "ACP-TRUST: refused launches never execute"
    );
}

#[tokio::test]
async fn acp_owns_catalog_models_and_probes_are_isolated() {
    let fixture = Fixture::new().await;
    let entries = catalog::list_catalog(Some(&fixture.state), Some(&fixture.workspace)).unwrap();
    assert!(
        entries.iter().any(|entry| entry.id == fixture.id),
        "ACP-OWNS: catalog"
    );
    let AgentAvailability::Ready { models, .. } = catalog::probe_agent(
        &fixture.id,
        Some(&fixture.state),
        Some(&fixture.workspace),
        true,
    )
    .await
    else {
        panic!("ACP-OWNS: native probe should find the fixture");
    };
    assert!(
        models
            .iter()
            .any(|model| model.slug.as_str() == "fixture-model"),
        "ACP-OWNS: model discovery"
    );
    for launched in fixture.launches() {
        let path = Path::new(launched["cwd"].as_str().unwrap());
        assert!(
            !path.starts_with(&fixture.workspace) && launched["empty"] == true,
            "ACP-PROBES-ISOLATED"
        );
        assert!(
            !path.exists(),
            "ACP-PROBES-ISOLATED: no probe directories remain"
        );
    }
}

#[tokio::test]
async fn acp_preset_outside_and_acp_no_repo_config() {
    let fixture = Fixture::new().await;
    let fake_preset = fixture.workspace.join(fixture.program.file_name().unwrap());
    std::fs::copy(&fixture.program, &fake_preset).unwrap();
    assert!(
        trust::resolve_executable(
            fake_preset.to_str().unwrap(),
            Some(&fixture.workspace),
            true
        )
        .is_err(),
        "ACP-PRESET-OUTSIDE"
    );
    std::fs::create_dir(fixture.workspace.join(".git")).unwrap();
    let result = catalog::save_custom_agent(
        Some(&fixture.workspace.join("config")),
        Some(&fixture.workspace),
        fixture.agent(),
        BTreeMap::new(),
        &[],
    )
    .await;
    assert!(result.is_err(), "ACP-NO-REPO-CONFIG");
}

#[test]
fn acp_owns_antigravity_native_sign_in_without_a_provider_request() {
    let root = tempfile::tempdir().unwrap();
    let mock = root
        .path()
        .join(format!("agy{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(env!("CARGO_BIN_EXE_acp-contract-agent"), mock).unwrap();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(root.path().to_owned()).chain(std::env::split_paths(&path)),
    )
    .unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "antigravity_fixture_probe"])
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "ACP-OWNS: the pinned native CLI sign-in ran end to end:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
#[ignore = "launched with a fixture-local native executable on PATH"]
async fn antigravity_fixture_probe() {
    tokio::time::timeout(DEADLINE, async {
        let (code, pasted) = tokio::sync::oneshot::channel();
        artifactize_acp::antigravity::login_with(pasted, |prompt| {
            assert_eq!(
                prompt.url.host_str(),
                Some("accounts.google.com"),
                "ACP-OWNS: URL from native CLI"
            );
            code.send("contract-native-code".into()).unwrap();
        })
        .await
        .unwrap();
        let models = artifactize_acp::antigravity::models(None).await.unwrap();
        assert!(
            models
                .iter()
                .any(|model| model.slug.as_str() == "fixture-model"),
            "ACP-OWNS: native models, not direct provider listing"
        );
        artifactize_acp::antigravity::logout().await.unwrap();
    })
    .await
    .unwrap();
}
