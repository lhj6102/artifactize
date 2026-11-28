use super::*;

#[test]
fn a_replaced_path_does_not_redirect_private_operations() {
    let scratch = tempfile::tempdir().unwrap();
    let original = scratch.path().join("state");
    let moved = scratch.path().join("moved");
    super::super::create_private_dir(&original).unwrap();
    let dir = PinnedDir::open(&original).unwrap();
    let child = dir.create_child(OsStr::new("catalog")).unwrap();
    std::fs::rename(&original, &moved).unwrap();
    super::super::create_private_dir(&original).unwrap();
    let replacement = PinnedDir::open(&original).unwrap();
    replacement.create_child(OsStr::new("catalog")).unwrap();
    for content in [b"before".as_slice(), b"after"] {
        child
            .replace(OsStr::new("settings"), |file| file.write_all(content))
            .unwrap();
    }
    assert_eq!(
        std::fs::read(moved.join("catalog/settings")).unwrap(),
        b"after"
    );
    assert!(!original.join("catalog/settings").exists());
    dir.create_child(OsStr::new("tasks")).unwrap();
    assert!(moved.join("tasks").is_dir() && !original.join("tasks").exists());
    child.remove(OsStr::new("settings")).unwrap();
    assert!(!moved.join("catalog/settings").exists());
    assert!(
        dir.file(OsStr::new("../escape"), PinnedFile::Create)
            .is_err()
    );
}
