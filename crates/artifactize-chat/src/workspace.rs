use crate::platform;
use artifactize_chat_client::platform::STATE_MARKER;
pub(crate) use platform::paths::canonical_target;
use std::path::Path;

pub(crate) fn check_state(state: &Path, workspace: &Path) -> Result<(), String> {
    if platform::is_within(state, workspace) || platform::is_within(workspace, state) {
        return Err("Private Chat state cannot overlap the workspace.".into());
    }
    outside_stores(workspace)
}

/// Other daemons can have different state roots. In particular, looking for the marker
/// inside a workspace cannot detect one whose root is already inside a store.
pub(crate) fn outside_stores(workspace: &Path) -> Result<(), String> {
    let workspace = canonical_target(workspace).map_err(|error| error.to_string())?;
    for ancestor in workspace.ancestors() {
        if platform::entry_exists(&ancestor.join(STATE_MARKER)).map_err(|e| e.to_string())? {
            return Err("The workspace is inside a private Chat state directory.".into());
        }
    }
    Ok(())
}
