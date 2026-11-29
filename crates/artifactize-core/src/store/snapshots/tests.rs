use super::*;
use serde_json::json;

#[test]
fn human_snapshot_preserves_partial_legacy_and_owner_extension_fields() {
    for value in [
        json!({"eval":{"declaration":{"failSchema":{"type":"object"}}}}),
        json!({"repo":"saved/workspace","eval":{"id":"app/review","target":"app","references":{"spec":"spec"},"deps":["spec"],"declaration":{"payload":{"instruction":"Review.","owner":{"v":1}},"passSchema":{"required":["approved"]},"owner":[1,2]}},"artifacts":{"app":{"path":"app","views":{"humanTools":{}},"extension":true}},"extension":{"v":2}}),
    ] {
        let saved: HumanDefinition = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(saved).unwrap(), value);
    }
    assert!(
        serde_json::from_value::<HumanDefinition>(json!({"eval":{"id":"not-qualified"}})).is_err()
    );
    let child: ChildIdentity = serde_json::from_value(json!({"pid":7,"startTime":9})).unwrap();
    assert_eq!(
        serde_json::to_value(child).unwrap(),
        json!({"pid":7,"startTime":9})
    );
}
#[test]
fn validation_preserves_legacy_null_missing_and_extension_fields() {
    for value in [
        Value::Null,
        json!({}),
        json!({"satisfied":null,"extension":{"owner":true}}),
        json!({"satisfied":false,"artifacts":[{"id":"app","status":"STALE","fingerprintKind":"script","fingerprint":"v1"}],"evals":[{"id":"app/test","status":"GREEN","blockedBy":["dep","dep/test"]}]}),
    ] {
        let typed: Validation = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(typed).unwrap(), value);
    }
    assert!(serde_json::from_value::<Validation>(json!({"evals":[{"id":"bad"}]})).is_err());
    assert!(serde_json::from_value::<Blocker>(json!("../escape")).is_err());
    assert_eq!(
        serde_json::to_value(Blocker::try_from("app/test".to_owned()).unwrap()).unwrap(),
        json!("app/test")
    );
}
