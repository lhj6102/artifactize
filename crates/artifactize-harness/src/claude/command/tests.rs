use super::*;

fn text(args: &[OsString]) -> Vec<&str> {
    args.iter().map(|arg| arg.to_str().unwrap()).collect()
}

fn value_of<'a>(args: &'a [&'a str], flag: &str) -> Option<&'a str> {
    let at = args.iter().position(|arg| *arg == flag)?;
    args.get(at + 1).copied()
}

#[test]
fn a_review_offers_only_its_tools_with_the_declared_model_and_effort() {
    let schema = json!({"type": "object"});
    let args = Launch {
        model: Some("claude-opus-5-5"),
        effort: Some("high"),
        system: Some("Review."),
        tools: vec!["read", "grep"],
        schema: Some(&schema),
    }
    .args();
    let args = text(&args);
    assert_eq!(value_of(&args, "--tools"), Some(""));
    assert_eq!(value_of(&args, "--setting-sources"), Some(""));
    assert_eq!(value_of(&args, "--permission-mode"), Some("dontAsk"));
    assert!(args.contains(&"--strict-mcp-config"));
    assert_eq!(
        value_of(&args, "--allowedTools"),
        Some("mcp__artifactize__read,mcp__artifactize__grep")
    );
    let servers: Value = serde_json::from_str(value_of(&args, "--mcp-config").unwrap()).unwrap();
    assert_eq!(
        servers,
        json!({"mcpServers": {"artifactize": {"type": "sdk", "name": "artifactize"}}})
    );
    assert_eq!(value_of(&args, "--model"), Some("claude-opus-5-5"));
    assert_eq!(value_of(&args, "--effort"), Some("high"));
    assert_eq!(value_of(&args, "--thinking"), Some("adaptive"));
    assert_eq!(value_of(&args, "--thinking-display"), Some("summarized"));
    assert_eq!(value_of(&args, "--append-system-prompt"), Some("Review."));
    assert_eq!(
        value_of(&args, "--json-schema"),
        Some(r#"{"type":"object"}"#)
    );
}

#[test]
fn a_probe_names_no_model_server_or_tools() {
    let args = Launch::default().args();
    let args = text(&args);
    for flag in ["--model", "--mcp-config", "--allowedTools", "--json-schema"] {
        assert!(!args.contains(&flag), "{flag}");
    }
    assert_eq!(value_of(&args, "--tools"), Some(""));
}

#[test]
fn the_environment_keeps_the_login_and_turns_off_the_users_customizations() {
    let inherited = [
        ("USER_SETTING", "kept"),
        ("CLAUDE_CODE_OAUTH_TOKEN", "token"),
        ("CLAUDE_CODE_SIMPLE", "1"),
        ("CLAUDE_CODE_EFFORT_LEVEL", "low"),
        ("CLAUDECODE", "1"),
        ("ENABLE_TOOL_SEARCH", "true"),
    ]
    .into_iter()
    .map(|(name, value)| (name.into(), value.into()))
    .collect();
    let environment = environment(inherited);
    let get = |name: &str| environment.get(&OsString::from(name)).cloned();
    assert_eq!(get("USER_SETTING"), Some("kept".into()));
    assert_eq!(get("CLAUDE_CODE_OAUTH_TOKEN"), Some("token".into()));
    for cleared in [
        "CLAUDE_CODE_SIMPLE",
        "CLAUDE_CODE_EFFORT_LEVEL",
        "CLAUDECODE",
    ] {
        assert_eq!(get(cleared), None, "{cleared}");
    }
    assert_eq!(get("ENABLE_TOOL_SEARCH"), Some("false".into()));
    assert_eq!(get("CLAUDE_CODE_DISABLE_CLAUDE_MDS"), Some("1".into()));
    assert_eq!(
        get("CLAUDE_CODE_DISABLE_REFUSAL_FALLBACK"),
        Some("1".into())
    );
}
