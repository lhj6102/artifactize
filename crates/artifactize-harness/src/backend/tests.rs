use super::*;

#[test]
fn builtins_admit_without_local_registration() {
    for provider in Provider::ALL {
        let backend = Backend::from(provider);
        backend
            .admit(|_| panic!("a builtin does not require registration"))
            .unwrap();
    }
    assert!(matches!(
        "claude-agent".parse::<Backend>().unwrap().selection(),
        Ok(Selection::ClaudeAgent)
    ));
}

#[test]
fn portable_custom_names_require_an_http_registration_when_admitted() {
    let name: Backend = "my-endpoint".parse().unwrap();
    assert!(name.validate_eval().is_ok());
    assert!(
        name.admit(|candidate| Ok(candidate.as_str() == "my-endpoint"))
            .is_ok()
    );
    assert!(
        name.admit(|_| Ok(false))
            .unwrap_err()
            .message
            .contains("No provider named my-endpoint")
    );
}

#[test]
fn reserved_and_removed_names_never_reach_a_provider_lookup() {
    let backend: Backend = "cursor".parse().unwrap();
    assert!(
        backend
            .validate_eval()
            .unwrap_err()
            .contains("is not an evaluation backend")
    );
    assert!(
        backend
            .admit(|_| panic!("a forbidden name cannot be registered"))
            .is_err()
    );
    assert!(
        "chatgpt"
            .parse::<Backend>()
            .unwrap_err()
            .contains("removed in 0.5.0")
    );
}

#[test]
fn claude_and_its_earlier_name_run_claude_code_and_chat_only_agents_are_refused() {
    for name in ["claude", "claude-agent"] {
        let backend: Backend = name.parse().unwrap();
        assert_eq!(backend.builtin(), Some(Provider::ClaudeAgent));
        assert!(matches!(backend.selection(), Ok(Selection::ClaudeAgent)));
    }
    assert_eq!(Provider::ClaudeAgent.as_str(), "claude");
    assert!(matches!(
        "antigravity".parse::<Backend>().unwrap().selection(),
        Ok(Selection::Antigravity)
    ));
    for name in ["opencode", "cursor", "pi"] {
        let error = name
            .parse::<Backend>()
            .unwrap()
            .validate_eval()
            .unwrap_err();
        assert!(error.contains("is Chat only"), "{error}");
        assert!(error.contains("no reviewer harness"), "{error}");
    }
}
