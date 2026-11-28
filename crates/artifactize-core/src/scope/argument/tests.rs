use super::*;

#[test]
fn reference_suffix_boundary_preserves_root_and_rejects_unsafe_paths() {
    for text in [
        "@{path owner}",
        "@{path owner/folder/file}",
        "--input=@{path owner/folder/file}",
        "literal @@{ and {braces}",
    ] {
        let argument: Argument = serde_json::from_value(serde_json::json!(text)).unwrap();
        assert_eq!(
            serde_json::to_value(argument).unwrap(),
            serde_json::json!(text)
        );
    }
    let root: LogicalTarget = "".parse().unwrap();
    assert_eq!(root, LogicalTarget::Root);
    assert_eq!(serde_json::to_value(root).unwrap(), "");
    let suffix: LogicalTarget = "folder/file".parse().unwrap();
    assert_eq!(serde_json::to_value(suffix).unwrap(), "folder/file");
    for invalid in ["", ".", "../outside", "a//b", "a/../b", "a\\b", "a\0b"] {
        assert!(invalid.parse::<LogicalSuffix>().is_err(), "{invalid:?}");
    }
    for invalid in [
        "@{path owner/}",
        "@{path owner/../outside}",
        "@{path owner/a//b}",
        "@{path owner/.}",
        "@{path owner}/after",
        "x=@{path owner}",
        "@{artf owner}",
        "@{path a}@{path b}",
    ] {
        assert!(
            serde_json::from_value::<Argument>(serde_json::json!(invalid)).is_err(),
            "{invalid}"
        );
    }
    let literal: Argument = "a @@{path b} {c}".parse().unwrap();
    assert_eq!(literal.literal(), Some("a @{path b} {c}"));
}
