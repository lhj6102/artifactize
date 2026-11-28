use super::*;
use crate::platform::private::is_private_dir;

#[test]
fn leased_directory_is_empty_private_and_removed() {
    let parent = tempfile::tempdir().unwrap();
    let lease = directory("probe-", parent.path(), None, |_| Ok(false)).unwrap();
    assert!(is_private_dir(lease.path()).unwrap());
    assert!(std::fs::read_dir(lease.path()).unwrap().next().is_none());
    let path = lease.path().to_owned();
    drop(lease);
    assert!(!path.exists());
}

#[test]
fn excluded_and_marked_paths_do_not_receive_probes() {
    let workspace = tempfile::tempdir().unwrap();
    let child = workspace.path().join("child");
    std::fs::create_dir(&child).unwrap();
    let root = canonical_target(workspace.path()).unwrap();
    assert!(
        matches!(directory("probe-", &child, Some(workspace.path()), |_| Ok(false)), Err(Error::Enclosed(path)) if path == root)
    );
    assert!(
        matches!(directory("probe-", &child, None, |p| Ok(p == root)), Err(Error::Enclosed(path)) if path == root)
    );
    assert!(std::fs::read_dir(&child).unwrap().next().is_none());
}
