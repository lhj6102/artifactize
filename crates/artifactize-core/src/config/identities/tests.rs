use super::*;
use serde_json::json;

#[test]
fn declaration_ids_validate_at_json_boundary_and_keep_string_forms() {
    for invalid in [
        "", " ", "bad/name", "_bad", "a\nb", "a.", ".a", "a..b", "1a.b",
    ] {
        assert!(serde_json::from_value::<ProfileName>(json!(invalid)).is_err());
        assert!(serde_json::from_value::<ToolFqn>(json!(invalid)).is_err());
    }
    let fqn: ToolFqn = serde_json::from_value(json!("desktop.harness.snapshot")).unwrap();
    assert_eq!(fqn.namespace_part(), "desktop.harness");
    let model: ModelId = serde_json::from_value(json!("provider/model-v1")).unwrap();
    assert_eq!(
        serde_json::to_value(model).unwrap(),
        json!("provider/model-v1")
    );
    for invalid in [
        "",
        "a/../b",
        "a\\b",
        &crate::test_os::windows_drive("outside"),
    ] {
        assert!(serde_json::from_value::<LogicalPath>(json!(invalid)).is_err());
    }
    for logical in [".", "folder/file.txt"] {
        let path: LogicalPath = serde_json::from_value(json!(logical)).unwrap();
        assert_eq!(serde_json::to_value(path).unwrap(), json!(logical));
    }
}
