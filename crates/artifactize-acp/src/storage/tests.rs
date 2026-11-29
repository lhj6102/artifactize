use super::*;

#[test]
fn state_read_cannot_switch_to_a_replacement_directory() {
    let root = crate::test_os::tempdir();
    let checked = root.path().join("checked");
    let replacement = root.path().join("replacement");
    let displaced = root.path().join("displaced");
    for (state, contents) in [(&checked, "original"), (&replacement, "replacement")] {
        Storage::new(&State::at(state), None, Tokens::Agents)
            .unwrap()
            .save("agents.json", &contents)
            .unwrap();
    }
    let storage = Storage::inspect(&State::at(&checked), None, Tokens::Agents).unwrap();
    if std::fs::rename(&checked, &displaced).is_ok() {
        std::fs::rename(&replacement, &checked).unwrap();
        // The pathname changed. Never return the replacement JSON even though it is
        // independently owner-only.
        assert!(storage.read::<String>("agents.json").is_err());
    } else {
        // Windows can deny the rename while the validated directory or its children are
        // open. The current read must still return only the original; after releasing the
        // handles, the same rename must succeed (the fixture itself is not unrenamable).
        assert_eq!(
            storage.read::<String>("agents.json").unwrap().as_deref(),
            Some("original")
        );
        drop(storage);
        std::fs::rename(&checked, &displaced).unwrap();
    }
}

#[test]
fn pinned_state_rejects_a_repository_above_its_immediate_parent() {
    let root = crate::test_os::tempdir();
    let checkout = root.path().join("checkout");
    let other = root.path().join("other");
    std::fs::create_dir(&other).unwrap();
    let state = checkout.join("nested").join("state");
    platform::create_private_dir_all(&state).unwrap();
    let directory = PinnedDir::open(&state).unwrap();
    let state = State::pinned(&state, &directory);
    let storage = Storage::new(&state, None, Tokens::Agents).unwrap();
    storage.save("agents.json", &"user configuration").unwrap();
    assert_eq!(
        storage.read::<String>("agents.json").unwrap().as_deref(),
        Some("user configuration")
    );

    // A checkout can be established after the host initially pins the directory.
    std::fs::create_dir(checkout.join(".git")).unwrap();
    assert!(storage.read::<String>("agents.json").is_err());
    for repo in [None, Some(other.as_path()), Some(checkout.as_path())] {
        let Err(error) = Storage::inspect(&state, repo, Tokens::Agents) else {
            panic!("repository-sourced ACP state was accepted");
        };
        let expected = if repo == Some(checkout.as_path()) {
            "inside the workspace"
        } else {
            "inside the repository"
        };
        assert!(error.contains(expected), "{error}");
    }
}

// Creating directory symlinks on Windows can require privileges the test suite does not have.
#[cfg(unix)]
#[test]
fn a_repository_link_cannot_select_machine_local_agent_state() {
    let base = crate::test_os::tempdir();
    let checkout = base.path().join("checkout");
    let state = base.path().join("state");
    std::fs::create_dir_all(checkout.join(".git")).unwrap();
    let record = "agents.json";
    Storage::new(&State::at(&state), None, Tokens::Agents)
        .unwrap()
        .save(record, &"machine-local agent")
        .unwrap();
    let repository_link = checkout.join("config");
    crate::test_os::link_file(&state, &repository_link);
    let outside_link = base.path().join("profile");
    crate::test_os::link_file(&repository_link, &outside_link);
    let Err(error) = Storage::inspect(&State::at(&outside_link), None, Tokens::Agents) else {
        panic!("repository-selected ACP state was accepted");
    };
    assert!(error.contains("inside the repository"), "{error}");
}

#[tokio::test]
async fn custom_configuration_cannot_come_from_separate_git_metadata() {
    use crate::{catalog, transport::verify_launch};

    let base = crate::test_os::tempdir();
    let workspace = base.path().join("worktree");
    let metadata = base.path().join("git-metadata");
    std::fs::create_dir(&workspace).unwrap();
    crate::test_os::git(
        &workspace,
        &[
            "init",
            "--quiet",
            "--separate-git-dir",
            metadata.to_str().unwrap(),
        ],
    );
    let state = State::at(&metadata.join("state"));
    let id: crate::AgentId = "custom-agent".parse().unwrap();
    catalog::save_custom_agent(
        &state,
        None,
        catalog::CustomAgent {
            id: id.clone(),
            name: "Custom agent".into(),
            command: "unused-outside-command".into(),
            args: Vec::new(),
            env: Default::default(),
            secret_env_keys: Vec::new(),
            registry: None,
            entrypoint_sha256: None,
        },
        Default::default(),
        &[],
    )
    .await
    .unwrap();
    assert!(matches!(
        verify_launch(&state, &workspace, &id),
        Err(LaunchError::RepositorySource(message)) if message.contains("git-metadata")
    ));
}
