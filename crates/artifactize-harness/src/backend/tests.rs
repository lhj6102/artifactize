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
    let backend: Backend = "antigravity".parse().unwrap();
    assert!(
        backend
            .validate_eval()
            .unwrap_err()
            .contains("use the `gemini` API-key backend")
    );
    assert!(
        backend
            .admit(|_| panic!("a forbidden name cannot be registered"))
            .is_err()
    );
    for name in ["chatgpt", "claude"] {
        assert!(
            name.parse::<Backend>()
                .unwrap_err()
                .contains("removed in 0.5.0")
        );
    }
}
