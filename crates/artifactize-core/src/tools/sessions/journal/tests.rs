use super::*;
use crate::test_os;
use std::fs;

#[test]
fn recovery_recognizes_a_live_session_through_a_different_root_spelling() {
    let fixture = test_os::tempdir();
    let root = fixture.path().join("sessions");
    let (directory, lease) = allocate(&root).unwrap();
    let path = directory.keep().unwrap();
    // Two paths to the same directory, including on case-sensitive filesystems.
    let alternate = root.join("..").join("sessions");
    drop(allocate(&alternate).unwrap());
    assert!(path.join("owner.json").is_file());
    drop(lease);
    drop(allocate(&alternate).unwrap());
    assert!(!path.exists());
}

#[test]
fn recovery_does_not_sweep_a_linked_journal_root() {
    let fixture = test_os::tempdir();
    let state = fixture.path().join("state");
    let elsewhere = fixture.path().join("elsewhere");
    fs::create_dir(&state).unwrap();
    fs::create_dir_all(elsewhere.join("unrelated")).unwrap();
    let root = state.join("tool-sessions");
    test_os::link_dir(&elsewhere, &root);
    let result = super::super::recover(&state);
    test_os::remove_link_dir(&root);
    assert!(result.is_err());
    assert!(elsewhere.join("unrelated").is_dir());
}

#[test]
fn recovery_refuses_linked_owner_and_process_records() {
    let fixture = test_os::tempdir();
    let root = fixture.path().join("sessions");
    let abandoned = root.join("abandoned");
    platform::create_private_dir_all(&abandoned).unwrap();
    let owner = process::child_identity(std::process::id()).unwrap();
    let owner_record = abandoned.join("owner.json");
    let outside = fixture.path().join("outside.json");
    fs::write(
        &outside,
        serde_json::to_vec(&Owner {
            owner,
            leader: None,
        })
        .unwrap(),
    )
    .unwrap();
    test_os::file_link(&outside, &owner_record);
    let Err(error) = allocate(&root) else {
        panic!("a linked owner journal was accepted");
    };
    assert!(artifactize_tools::files::is_link_refusal(&error), "{error}");
    assert!(abandoned.is_dir(), "a refused record is retained");

    test_os::remove_file_link(&owner_record);
    save_owner(&abandoned, None).unwrap();
    // No process holds this lease, so recovery proceeds even though its owner is live.
    fs::write(abandoned.join("lease"), "").unwrap();
    let old_identity = process::ChildIdentity {
        start_time: owner.start_time ^ 1,
        ..owner
    };
    fs::write(&outside, serde_json::to_vec(&old_identity).unwrap()).unwrap();
    test_os::file_link(&outside, &abandoned.join("process-old.json"));
    let Err(error) = allocate(&root) else {
        panic!("a linked process journal was accepted");
    };
    assert!(artifactize_tools::files::is_link_refusal(&error), "{error}");
    assert!(abandoned.is_dir(), "a refused record is retained");
    assert!(outside.is_file(), "recovery leaves the link target alone");
}
