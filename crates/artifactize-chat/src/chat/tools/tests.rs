use super::*;

#[test]
fn workspace_writes_cannot_enter_a_different_daemons_store() {
    let scratch = tempfile::tempdir().unwrap();
    let workspace = platform::canonicalize(scratch.path()).unwrap();
    let state = workspace.join("other-chat");
    let _other = Owner::take(&state).unwrap();
    let note = state.join("conversation");
    std::fs::write(&note, "unchanged").unwrap();
    assert!(
        file_tool(
            &workspace,
            "write",
            json!({"path":"other-chat/conversation", "text":"replace"})
        )
        .is_err()
    );
    assert!(
        file_tool(
            &workspace,
            "edit",
            json!({"path":"other-chat/conversation", "old_text":"unchanged", "new_text":"replace"})
        )
        .is_err()
    );
    assert_eq!(std::fs::read_to_string(note).unwrap(), "unchanged");
    file_tool(
        &workspace,
        "write",
        json!({"path":"normal-note", "text":"allowed"}),
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(workspace.join("normal-note")).unwrap(),
        "allowed"
    );
}
