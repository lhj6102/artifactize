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
