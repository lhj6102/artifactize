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
    let state = root.path().join("state");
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
        save_custom_agent(Some(&state), Some(&worktree), shadow, BTreeMap::new(), &[])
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
    let saved = save_custom_agent(Some(&state), Some(&worktree), custom, secrets, &[])
        .await
        .unwrap();
    assert_eq!(saved.secret_env_keys, vec!["MY_SECRET".to_owned()]);

    // agents.json must never contain the secret value.
    let agents_json = std::fs::read_to_string(state.join("chat/agents.json")).unwrap();
    assert!(!agents_json.contains("top-secret-value-999"));
    assert!(agents_json.contains("MY_SECRET"));

    let spec = resolve_spec(&saved.id, Some(&state), Some(&worktree)).unwrap();
    assert!(
        spec.known_secrets()
            .iter()
            .any(|value| value == "top-secret-value-999")
    );
    assert!(is_chat_agent("my-acp", Some(&state), Some(&worktree)));

    assert!(
        remove_custom_agent(Some(&state), Some(&worktree), &saved.id)
            .await
            .unwrap()
    );
    assert!(!is_chat_agent("my-acp", Some(&state), Some(&worktree)));
}

#[tokio::test]
async fn launch_plan_errors_are_scrubbed_with_the_explicit_profile() {
    use artifactize_provider::{auth::providers::save_key, names::HttpProvider};

    const MANAGED: &str = "managed-provider-test-value";
    let root = crate::test_os::tempdir();
    let state = root.path().join("profile.chat");
    let worktree = root.path().join("work");
    std::fs::create_dir(&worktree).unwrap();
    let location = platform::credentials(Some(&root.path().join("profile"))).unwrap();
    save_key(&location, HttpProvider::Anthropic, MANAGED.parse().unwrap())
        .await
        .unwrap();
    let id: AgentId = "test-agent".parse().unwrap();
    save_custom_agent(
        Some(&state),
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
    let state = State::Path(Some(&state));
    let spec = resolve_spec_in(&id, state, Some(&worktree)).unwrap();
    for error in [
        compute_launcher_fingerprint_in(&spec, &worktree, state).unwrap_err(),
        crate::transport::verify_launch_in(state, &worktree, &id)
            .err()
            .expect("the configured program does not exist"),
    ] {
        assert!(error.contains("missing-program"), "{error}");
        assert!(
            !error.contains(MANAGED),
            "a provider key escaped the ACP edge"
        );
    }
}
