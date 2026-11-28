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

#[cfg(unix)]
#[test]
fn a_displaced_state_still_excludes_a_replacement_until_the_owner_releases_its_name() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("private-chat");
    let displaced = root.path().join("displaced");
    let owner = Owner::take(&state).unwrap();
    std::fs::rename(&state, &displaced).unwrap();
    private::create_private_dir(&state).unwrap();

    // There is no listener to enforce exclusivity and both directory objects are private.
    assert!(matches!(Owner::take(&state), Err(error) if error.kind() == io::ErrorKind::AddrInUse));
    // A second configured name for the old directory is fenced by the directory's lease.
    assert!(
        matches!(Owner::take(&displaced), Err(error) if error.kind() == io::ErrorKind::AddrInUse)
    );
    owner
        .directory()
        .replace("record".as_ref(), |_| Ok(()))
        .unwrap();
    assert!(displaced.join("record").exists());
    assert!(!state.join("record").exists());

    drop(owner);
    assert!(Owner::take(&state).is_ok());
}
