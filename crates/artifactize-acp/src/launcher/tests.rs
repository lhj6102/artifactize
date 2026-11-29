use super::*;
use std::fs;

#[test]
fn node_never_selects_a_package_root_from_a_repository() {
    let base = crate::test_os::tempdir();
    let repo = base.path().join("checkout");
    let package = repo.join("packages").join("agent");
    let modules = package.join("node_modules");
    fs::create_dir_all(&modules).unwrap();
    fs::write(repo.join(".git"), "gitdir: ../linked-worktree").unwrap();
    for manifest in [&repo, &package] {
        fs::write(manifest.join("package.json"), "{}").unwrap();
    }
    for parent in [&repo, &package, &modules] {
        let entry = parent.join("agent.mjs");
        fs::write(&entry, "export {};").unwrap();
        // Custom entries here may only be staged as standalone files.
        assert_eq!(node_root(&entry).unwrap(), None);
    }
}

#[test]
fn node_package_snapshot_refuses_an_enclosed_repository() {
    let base = crate::test_os::tempdir();
    let package = platform::canonicalize(base.path()).unwrap();
    let repo = package.join("checkout");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::write(repo.join("package.json"), "{}").unwrap();
    let mut snapshot = Snapshot::new(None, &|_| Ok(()));
    let error = snapshot
        .tree(&package, &package, Path::new("package"))
        .unwrap_err();
    assert!(error.contains("must not contain repositories"));
}
