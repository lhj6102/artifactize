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
    std::fs::rename(&checked, &displaced).unwrap();
    std::fs::rename(&replacement, &checked).unwrap();
    // The declared pathname no longer denotes the validated directory. Never return the
    // replacement JSON, even though its files independently pass the owner-only checks.
    assert!(storage.read::<String>("agents.json").is_err());
}
