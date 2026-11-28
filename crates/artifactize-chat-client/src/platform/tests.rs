use super::*;

#[test]
fn unlinking_the_legacy_lock_cannot_elect_a_second_state_owner() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("private-chat");
    let owner = Owner::take(&state).unwrap();
    // Unix can unlink open files; Windows sharing denial may preserve this name. In both
    // cases, the same directory is still leased after the deletion attempt.
    let _ = std::fs::remove_file(state.join("owner.lock"));
    assert!(matches!(Owner::take(&state), Err(error) if error.kind() == io::ErrorKind::AddrInUse));
    drop(owner);
    assert!(Owner::take(&state).is_ok());
}
