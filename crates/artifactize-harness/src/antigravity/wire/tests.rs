use super::*;

fn failed() -> Failure {
    failure(Some("the request failed"))
}

fn line(status: &str, text: &str) -> String {
    format!(
        "Some progress.\nAGY_ERROR: {}\n",
        json!({"short_error": text, "status": status, "error_code": 8, "code_kind": "grpc", "retryable": false})
    )
}

#[test]
fn a_failure_is_classified_by_the_status_the_cli_reports() {
    for (status, code) in [
        ("RESOURCE_EXHAUSTED", Code::Quota),
        ("UNAUTHENTICATED", Code::Authentication),
        ("PERMISSION_DENIED", Code::Authentication),
        ("UNAVAILABLE", Code::Transient),
        ("INVALID_ARGUMENT", Code::ProviderError),
    ] {
        let failure = explained(failed(), &line(status, "Resets tomorrow."));
        assert_eq!(failure.code, code, "{status}");
    }
    let quota = explained(failed(), &line("RESOURCE_EXHAUSTED", "Resets tomorrow."));
    assert!(quota.message.contains("Resets tomorrow."));
    let limited = line("RESOURCE_EXHAUSTED", "Slow down.").replace("false", "true");
    assert_eq!(explained(failed(), &limited).code, Code::RateLimit);
}

#[test]
fn a_failure_artifactize_found_keeps_its_reason() {
    let stderr = line("UNAVAILABLE", "stopped");
    assert_eq!(
        explained(Failure::cancelled(), &stderr),
        Failure::cancelled()
    );
    assert_eq!(explained(failed(), "error: interrupted"), failed());
}

#[test]
fn only_a_plain_id_names_a_conversation() {
    let init = |id: &str| {
        serde_json::from_value::<Event>(json!({"event": "init", "conversation_id": id})).is_ok()
    };
    assert!(init("3eb818ea-f38c-4879-8331-148d8b9ab9e3"));
    for id in ["", "--all", "a b", "*", "../x"] {
        assert!(!init(id), "{id}");
    }
}

#[test]
fn events_and_steps_of_a_newer_cli_are_passed_over() {
    for line in [
        json!({"event": "notice", "text": "new"}),
        json!({"event": "step_update", "step_update": {"step_index": 3, "state": "PAUSED", "step_type": "thought"}}),
    ] {
        serde_json::from_value::<Event>(line).unwrap();
    }
}
