use super::canonical_target;

#[test]
fn verbatim_components_are_not_reparsed_as_plain_win32_names() {
    let root = tempfile::tempdir().unwrap();
    let native = std::fs::canonicalize(root.path()).unwrap();
    let plain = native.join("report");
    let punctuated = native.join("report.");
    std::fs::write(&plain, b"plain").unwrap();
    std::fs::write(&punctuated, b"punctuated").unwrap();
    assert_eq!(
        std::fs::read(canonical_target(&punctuated).unwrap()).unwrap(),
        b"punctuated"
    );
    assert_eq!(
        std::fs::read(canonical_target(&plain).unwrap()).unwrap(),
        b"plain"
    );
}
