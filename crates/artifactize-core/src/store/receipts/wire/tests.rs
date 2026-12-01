use serde_json::json;

#[test]
fn human_scope_is_read_from_early_receipts_and_written_outside_the_definition() {
    let scope = json!({"names": ["app"], "files": [".artifactize/app.artf"]});
    let definition = json!({"eval": {"id": "app/review"}, "ownerExtension": true});
    let mut old = definition.clone();
    old["declaration_scope"] = scope.clone();
    for saved in [
        json!({"humanDefinition": old}),
        json!({"humanDefinition": definition, "humanDeclarationScope": scope}),
    ] {
        let view = crate::test_request::request("app/review", "DEFERRED", saved);
        let wire = serde_json::to_value(&view.request).unwrap();
        assert_eq!(wire["humanDefinition"], definition);
        assert_eq!(wire["humanDeclarationScope"], scope);
    }
}

#[test]
fn only_a_queued_request_keeps_the_saved_slot_reason() {
    let slot = json!({"kind": "slot", "backend": "openai"});
    for status in ["QUEUED", "GREEN"] {
        let view = crate::test_request::request("app/check", status, json!({"queue": slot}));
        let wire = serde_json::to_value(&view.request).unwrap();
        assert_eq!(wire["status"], status);
        assert_eq!(wire.get("queue"), (status == "QUEUED").then_some(&slot));
    }
}
