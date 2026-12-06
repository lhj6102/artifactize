use super::*;

#[test]
fn a_state_overlapping_the_profile_is_refused_before_creating_the_store() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("verify-profile");
    let run_tmp = profile.join("runs").join("runtime-fixture").join("tmp");
    private::create_private_dir_all(&run_tmp).unwrap();
    let nested = run_tmp.join("chat-state");
    for state in [root.path(), &profile, &nested] {
        assert!(
            matches!(Owner::take(state, Some(&profile)), Err(error) if error.kind() == io::ErrorKind::InvalidInput)
        );
        assert!(!state.join(STATE_MARKER).exists());
    }
    assert!(!nested.exists());
}

#[cfg(unix)]
#[test]
fn a_state_released_while_a_forked_child_still_shares_its_lock_is_taken_once_the_child_lets_go() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("private-chat");
    let profile = root.path().join("verify-profile");
    let owner = Owner::take(&state, Some(&profile)).unwrap();
    // A child forked before its program starts holds the same open directory, and its lock.
    let inherited = owner.directory().handle().try_clone().unwrap();
    drop(owner);
    let child = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        drop(inherited);
    });
    assert!(Owner::take(&state, Some(&profile)).is_ok());
    child.join().unwrap();
}

#[test]
fn unlinking_the_legacy_lock_cannot_elect_a_second_state_owner() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("private-chat");
    let profile = root.path().join("verify-profile");
    let owner = Owner::take(&state, Some(&profile)).unwrap();
    // The ownership claim does not depend on keeping the legacy lock file named.
    std::fs::remove_file(state.join("owner.lock")).unwrap();
    assert!(
        matches!(Owner::take(&state, Some(&profile)), Err(error) if error.kind() == io::ErrorKind::AddrInUse)
    );
    drop(owner);
    assert!(Owner::take(&state, Some(&profile)).is_ok());
}

// Replacing a directory while the owner keeps its handle is only available on Unix.
#[cfg(unix)]
#[test]
fn a_displaced_state_still_excludes_a_replacement_until_the_owner_releases_its_name() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("private-chat");
    let profile = root.path().join("verify-profile");
    let displaced = root.path().join("displaced");
    let owner = Owner::take(&state, Some(&profile)).unwrap();
    std::fs::rename(&state, &displaced).unwrap();
    private::create_private_dir(&state).unwrap();

    // There is no listener to enforce exclusivity and both directory objects are private.
    assert!(
        matches!(Owner::take(&state, Some(&profile)), Err(error) if error.kind() == io::ErrorKind::AddrInUse)
    );
    // A second configured name for the old directory is fenced by the directory's lease.
    assert!(
        matches!(Owner::take(&displaced, Some(&profile)), Err(error) if error.kind() == io::ErrorKind::AddrInUse)
    );
    owner
        .directory()
        .replace("record".as_ref(), |_| Ok(()))
        .unwrap();
    assert!(displaced.join("record").exists());
    assert!(!state.join("record").exists());

    drop(owner);
    assert!(Owner::take(&state, Some(&profile)).is_ok());
}

#[test]
fn tool_paths_remain_the_reporting_hosts_portable_text() {
    for path in [
        "native-path:/unix/a_8",
        "native-path:/windows/YQAA2A",
        "D:/work/input",
    ] {
        let record = serde_json::json!({ "path": path, "line": 2 });
        let location: crate::ToolLocation = serde_json::from_value(record.clone()).unwrap();
        assert_eq!(serde_json::to_value(location).unwrap(), record);
    }
}

#[test]
fn directory_url_encodes_a_native_directory_as_a_file_url() {
    let root = tempfile::tempdir().unwrap();
    let directory = files::canonicalize(root.path()).unwrap().join("space here");
    let url = directory_url(&directory).unwrap();
    assert_eq!(url.scheme(), "file");
    assert!(url.path().ends_with("/space%20here/"));
    assert_eq!(url.to_file_path().unwrap(), directory);
}
