use crate::platform;
pub(crate) use platform::paths::canonical_target;
use std::path::Path;

pub(crate) fn check_state(state: &Path, workspace: &Path) -> Result<(), String> {
    if platform::is_within(state, workspace) {
        return Err("Private Chat state cannot be inside the workspace.".into());
    }
    Ok(())
}
