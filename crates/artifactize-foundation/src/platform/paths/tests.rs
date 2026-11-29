use super::canonical_target;

// Only verbatim Windows syntax distinguishes the trailing-dot fixture name.
#[cfg(windows)]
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

#[test]
fn missing_suffix_uses_the_existing_ancestors_native_case_policy() {
    let root = tempfile::tempdir().unwrap();
    let present = root.path().join("Existing");
    std::fs::create_dir(&present).unwrap();
    let alternate = root.path().join("EXISTING");
    // Observe the real filesystem, without assuming a policy from the host OS.
    let insensitive = alternate.is_dir();
    assert_eq!(
        canonical_target(&present.join("NewDirectory/NéwFile")).unwrap()
            == canonical_target(&present.join("NEWDIRECTORY/NÉWFILE")).unwrap(),
        insensitive,
    );
}
