use super::*;
use std::path::PathBuf;

#[test]
fn state_home_precedence_and_empty_values() {
    let artifactize = PathBuf::from("custom/state");
    let state = PathBuf::from("state");
    let home = PathBuf::from("reviewer");
    assert_eq!(
        resolve_state_directory(
            Some(artifactize.clone()),
            Some(state.clone()),
            Some(home.clone())
        ),
        Some(artifactize)
    );
    assert_eq!(
        resolve_state_directory(None, Some(state.clone()), Some(home.clone())),
        Some(state.join("artifactize"))
    );
    assert_eq!(
        resolve_state_directory(None, None, Some(home.clone())),
        Some(home.join(".local/state/artifactize"))
    );
    let empty = Some(PathBuf::new());
    assert_eq!(
        resolve_state_directory(empty.clone(), empty.clone(), Some(home.clone())),
        Some(home.join(".local/state/artifactize"))
    );
    assert_eq!(
        resolve_state_directory(empty.clone(), empty.clone(), empty),
        None
    );
    assert_eq!(resolve_state_directory(None, None, None), None);
}
