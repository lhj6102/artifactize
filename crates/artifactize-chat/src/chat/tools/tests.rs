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

#[test]
fn a_descendant_of_another_store_is_not_a_workspace_for_file_tools() {
    let scratch = tempfile::tempdir().unwrap();
    let workspace = platform::canonicalize(scratch.path()).unwrap();
    let state = workspace.join("foreign-chat");
    let _foreign = Owner::take(&state).unwrap();
    let transcripts = state.join("chat-sessions");
    std::fs::create_dir(&transcripts).unwrap();
    let note = transcripts.join("conversation");
    std::fs::write(&note, "unchanged").unwrap();
    assert!(crate::workspace::check_state(&workspace.join("serving-chat"), &transcripts).is_err());
    assert!(
        file_tool(
            &transcripts,
            "write",
            json!({"path":"conversation", "text":"replace"})
        )
        .is_err()
    );
    assert!(
        file_tool(
            &transcripts,
            "edit",
            json!({"path":"conversation", "old_text":"unchanged", "new_text":"replace"})
        )
        .is_err()
    );
    assert_eq!(std::fs::read_to_string(note).unwrap(), "unchanged");
}
