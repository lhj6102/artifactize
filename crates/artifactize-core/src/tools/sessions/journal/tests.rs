use super::*;
use crate::test_os;
use std::fs;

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
