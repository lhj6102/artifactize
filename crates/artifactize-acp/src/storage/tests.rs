use super::*;

#[test]
fn state_read_cannot_switch_to_a_replacement_directory() {
    let root = tempfile::tempdir().unwrap();
    let checked = root.path().join("checked");
    let replacement = root.path().join("replacement");
    let displaced = root.path().join("displaced");
    for (state, contents) in [(&checked, "original"), (&replacement, "replacement")] {
        Storage::new(State::Path(Some(state)), None, Tokens::Agents)
            .unwrap()
            .save("agents.json", &contents)
            .unwrap();
    }
    let storage = Storage::inspect(State::Path(Some(&checked)), None, Tokens::Agents).unwrap();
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
    let root = tempfile::tempdir().unwrap();
    let checkout = root.path().join("checkout");
    let other = root.path().join("other");
    std::fs::create_dir(&other).unwrap();
    let state = checkout.join("nested").join("state");
    platform::create_private_dir_all(&state).unwrap();
    let directory = PinnedDir::open(&state).unwrap();
    let pinned = PinnedState::new(&state, &directory);
    let state = State::Pinned(&pinned);
    let storage = Storage::new(state, None, Tokens::Agents).unwrap();
    storage.save("agents.json", &"user configuration").unwrap();
    assert_eq!(
        storage.read::<String>("agents.json").unwrap().as_deref(),
        Some("user configuration")
    );

    // A checkout can be established after the daemon initially pins the directory.
    std::fs::create_dir(checkout.join(".git")).unwrap();
    assert!(storage.read::<String>("agents.json").is_err());
    for repo in [None, Some(other.as_path()), Some(checkout.as_path())] {
        let Err(error) = Storage::inspect(state, repo, Tokens::Agents) else {
            panic!("repository-sourced ACP state was accepted");
        };
        assert!(error.contains("inside the repository"), "{error}");
    }
}
