use super::*;

#[test]
fn agent_environment_drops_runtime_startup_overrides_even_when_explicit() {
    let mut spec = AgentSpec::from_preset(preset_by_id("antigravity").unwrap());
    let blocked = [
        "BASH_ENV",
        "ENV",
        "JAVA_TOOL_OPTIONS",
        "_JAVA_OPTIONS",
        "dotnet_startup_hooks",
        "DOTNET_ADDITIONAL_DEPS",
        "NODE_OPTIONS",
        "PYTHONSTARTUP",
        "PYTHONPATH",
        "RUBYOPT",
        "PERL5OPT",
        "LD_PRELOAD",
        "DYLD_INSERT_LIBRARIES",
    ];
    spec.extra_env
        .extend(blocked.map(|key| (key.into(), "./checkout/runtime-startup".into())));
    spec.extra_env
        .insert("FIXTURE_ENTRY".into(), "explicit-entry".into());
    let env = spec.build_env(true);
    for name in blocked {
        assert!(
            platform::environment::lookup(&env, name).is_none(),
            "{name}"
        );
    }
    assert_eq!(
        platform::environment::lookup(&env, "FIXTURE_ENTRY"),
        Some(std::ffi::OsStr::new("explicit-entry"))
    );
}

#[tokio::test]
async fn custom_agent_roundtrip_stores_secrets_separately_and_blocks_preset_shadowing() {
    let root = crate::test_os::tempdir();
    let state_root = root.path().join("state");
    let state = State::at(&state_root);
    let worktree = root.path().join("work");
    std::fs::create_dir_all(&worktree).unwrap();

    let shadow = CustomAgent {
        id: "antigravity".parse().unwrap(),
        name: "Shadow".into(),
        command: "fake".into(),
        args: Vec::new(),
        env: BTreeMap::new(),
        secret_env_keys: Vec::new(),
        registry: None,
        entrypoint_sha256: None,
    };
    assert!(
        save_custom_agent(&state, Some(&worktree), shadow, BTreeMap::new(), &[])
            .await
            .is_err()
    );

    let custom = CustomAgent {
        id: "my-acp".parse().unwrap(),
        name: "My ACP".into(),
        command: "my-acp-bin".into(),
        args: vec!["--stdio".into()],
        env: BTreeMap::from([("PLAIN_FLAG".into(), "1".into())]),
        secret_env_keys: Vec::new(),
        registry: None,
        entrypoint_sha256: None,
    };
    let mut secrets = BTreeMap::new();
    secrets.insert(
        "MY_SECRET".into(),
        SecretEnvValue::parse("top-secret-value-999").unwrap(),
    );
    let saved = save_custom_agent(&state, Some(&worktree), custom, secrets, &[])
        .await
        .unwrap();
    assert_eq!(saved.secret_env_keys, vec!["MY_SECRET".to_owned()]);

    // agents.json must never contain the secret value.
    let agents_json = std::fs::read_to_string(state_root.join("acp/agents.json")).unwrap();
    assert!(!agents_json.contains("top-secret-value-999"));
    assert!(agents_json.contains("MY_SECRET"));

    let spec = resolve_spec(&saved.id, &state, Some(&worktree)).unwrap();
    assert!(
        spec.known_secrets()
            .iter()
            .any(|value| value == "top-secret-value-999")
    );
    assert!(is_acp_agent("my-acp", &state, Some(&worktree)));

    assert!(
        remove_custom_agent(&state, Some(&worktree), &saved.id)
            .await
            .unwrap()
    );
    assert!(!is_acp_agent("my-acp", &state, Some(&worktree)));
}

#[tokio::test]
async fn launch_plan_errors_are_scrubbed_with_the_explicit_profile() {
    use artifactize_provider::{
        auth::{Location, providers::save_key},
        names::HttpProvider,
    };

    const MANAGED: &str = "managed-provider-test-value";
    let root = crate::test_os::tempdir();
    let state = root.path().join("arbitrary-host-state");
    let worktree = root.path().join("work");
    std::fs::create_dir(&worktree).unwrap();
    let location = Location::beside(&root.path().join("unrelated-credentials-profile")).unwrap();
    platform::create_private_dir_all(&state).unwrap();
    let directory = platform::private::PinnedDir::open(&state).unwrap();
    let state = State::pinned(&state, &directory).with_credentials(Some(location.clone()));
    save_key(&location, HttpProvider::Anthropic, MANAGED.parse().unwrap())
        .await
        .unwrap();
    let id: AgentId = "test-agent".parse().unwrap();
    save_custom_agent(
        &state,
        Some(&worktree),
        CustomAgent {
            id: id.clone(),
            name: "Test agent".into(),
            command: platform::path_text(&worktree.join(MANAGED).join("missing-program")),
            args: Vec::new(),
            env: BTreeMap::new(),
            secret_env_keys: Vec::new(),
            registry: None,
            entrypoint_sha256: None,
        },
        BTreeMap::new(),
        &[],
    )
    .await
    .unwrap();
    let spec = resolve_spec(&id, &state, Some(&worktree)).unwrap();
    for error in [
        compute_launcher_fingerprint(&spec, &worktree, &state).unwrap_err(),
        crate::transport::verify_launch(&state, &worktree, &id)
            .err()
            .expect("the configured program does not exist"),
    ] {
        let error = error.to_string();
        assert!(error.contains("missing-program"), "{error}");
        assert!(
            !error.contains(MANAGED),
            "a provider key escaped the ACP edge"
        );
    }
}

#[test]
fn the_built_in_agents_are_the_provider_catalogs_and_keep_their_earlier_names() {
    let ids: Vec<_> = PRESETS.iter().map(|preset| preset.id).collect();
    let catalog: Vec<_> = agents::AGENTS.iter().map(|agent| agent.id).collect();
    assert_eq!(ids, catalog);
    for (former, current) in [("claude-acp", "claude"), ("codex-acp", "codex")] {
        assert_eq!(preset_by_id(former).unwrap().id, current);
    }
    assert!(preset_by_id("gemini-cli").is_none());
    // A built-in agent's Chat adapter is set up from the agent, never as a Registry agent.
    for adapter in ["claude-acp", "codex-acp", "pi-acp"] {
        assert!(is_builtin_preset(adapter), "{adapter}");
    }
    let claude = AgentSpec::from_preset(preset_by_id("claude").unwrap());
    assert_eq!(claude.program, "claude");
    assert_eq!(claude.login_action, "claude auth login");
    let antigravity = AgentSpec::from_preset(preset_by_id("antigravity").unwrap());
    assert_eq!(antigravity.program, "agy");
    assert_eq!(antigravity.args, ["acp"]);
    assert_eq!(AgentSpec::of_cli(preset_by_id("pi").unwrap()).program, "pi");
}

#[test]
fn version_probes_preserve_cursor_calendar_versions_and_normal_cli_versions() {
    let cursor = "cursor".parse().unwrap();
    let claude = "claude".parse().unwrap();
    assert_eq!(
        catalog_version(&cursor, "2026.02.07-02d5312\r\n").as_deref(),
        Some("2026.02.07-02d5312")
    );
    assert_eq!(
        catalog_version(&claude, "v2.1.336 (Claude Code)").as_deref(),
        Some("2.1.336")
    );
    assert!(catalog_version(&claude, "2026.02.07-02d5312\r\n").is_none());
}
