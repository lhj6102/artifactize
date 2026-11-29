use super::*;

#[test]
fn scratch_names_are_literal_children_on_every_host() {
    let root = tempfile::tempdir().unwrap();
    for name in [
        "../other",
        "..\\other",
        "/other",
        "C:other",
        "item:stream",
        "a\0b",
        "NUL.txt",
    ] {
        assert_eq!(
            private_named_dir(root.path(), name).err().unwrap().kind(),
            std::io::ErrorKind::InvalidInput
        );
        assert_eq!(
            private_tempdir_in(name, root.path()).err().unwrap().kind(),
            std::io::ErrorKind::InvalidInput
        );
    }
    for name in ["", ".", "..", "name.", "name ", "COM².log"] {
        assert_eq!(
            private_named_dir(root.path(), name).err().unwrap().kind(),
            std::io::ErrorKind::InvalidInput
        );
    }
    let directory = private_named_dir(root.path(), "a literal name").unwrap();
    assert_eq!(directory.path().file_name().unwrap(), "a literal name");
}

// Unix permits parent-controlled deletion unless a writable parent is sticky.
#[cfg(unix)]
#[test]
fn shared_ancestor_without_sticky_protection_is_refused() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let root = tempfile::tempdir().unwrap();
    let shared = root.path().join("shared");
    let nested = shared.join("nested");
    create_private_dir_all(&nested).unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o777)).unwrap();
    let result = private_tempdir_in("protected-", &nested);
    assert!(matches!(result, Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied));
    assert!(fs::read_dir(&nested).unwrap().next().is_none());

    fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();
    let lease = private_tempdir_in("protected-", &nested).unwrap();
    assert!(is_private_dir(lease.path()).unwrap());
}
