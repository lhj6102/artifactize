use super::*;

#[test]
fn workspace_writes_cannot_enter_a_different_daemons_store() {
    let scratch = tempfile::tempdir().unwrap();
    let workspace = platform::canonicalize(scratch.path()).unwrap();
    let state = workspace.join("other-chat");
    let profile = scratch.path().join("verify-profile");
    let _other = Owner::take(&state, Some(&profile)).unwrap();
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
    let profile = scratch.path().join("verify-profile");
    let _foreign = Owner::take(&state, Some(&profile)).unwrap();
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

#[tokio::test]
async fn direct_commands_run_in_the_workspace() {
    let scratch = tempfile::tempdir().unwrap();
    let workspace = scratch.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let workspace = platform::canonicalize(&workspace).unwrap();
    std::fs::write(
        workspace.join("workspace-canary"),
        "native command saw workspace",
    )
    .unwrap();
    let state = scratch.path().join("chat-state");
    let profile = scratch.path().join("verify-profile");
    let owner = Owner::take(&state, Some(&profile)).unwrap();
    let inventory = Inventory::read(None, None);
    let tools = Tools::new(&workspace, &owner, &inventory);
    assert!(tools.list().iter().any(|tool| tool.name == "run_command"));
    let result = tools.call(
        "run_command",
        json!({
            "program": platform::path_text(&artifactize_chat_client::platform::current_executable().unwrap()),
            "args": ["--ignored", "--exact", "chat::tools::tests::workspace_command_probe", "--nocapture"],
        }),
        &CancellationToken::new(),
    ).await.unwrap();
    assert!(result.contains("native command saw workspace"));
}

#[test]
#[ignore = "invoked from the workspace by the native command tool test"]
fn workspace_command_probe() {
    println!("{}", std::fs::read_to_string("workspace-canary").unwrap());
}
