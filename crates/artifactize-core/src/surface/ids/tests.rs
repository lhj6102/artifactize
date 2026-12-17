use super::FingerprintKey;
use serde_json::json;

#[test]
fn ipc_fingerprints_preserve_the_core_guard_and_string_wire_value() {
    for invalid in [String::new(), "with spaces".into(), "x".repeat(129)] {
        assert!(serde_json::from_value::<FingerprintKey>(json!(invalid)).is_err());
    }
    let key = serde_json::from_value::<FingerprintKey>(json!("graph:abcd")).unwrap();
    assert_eq!(serde_json::to_value(key).unwrap(), json!("graph:abcd"));
}
