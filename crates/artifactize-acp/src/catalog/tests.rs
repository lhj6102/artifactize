use super::*;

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
