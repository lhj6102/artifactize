//! Workspace-bound conversations and their independently owned state.
pub mod acp;
mod acp_state;
mod agent;
pub mod branches;
pub mod chat;
mod children;
pub mod daemon;
mod llm;
mod plugins;
mod store;
mod task;
pub mod types;
mod workspace;

pub(crate) use artifactize_acp::platform;
pub use artifactize_acp::workspace as repository;
pub(crate) use artifactize_foundation::platform::process;
pub(crate) use artifactize_provider::names as config;
mod broker {
    pub(crate) use crate::types::Timestamp;
    pub(crate) fn now() -> Timestamp {
        Timestamp::now()
    }
}

fn profile(state: &std::path::Path) -> &std::path::Path {
    state
}
fn credentials(state: &std::path::Path) -> Result<artifactize_provider::auth::Location, String> {
    let mut name = state
        .file_name()
        .ok_or("Chat state requires a named directory.")?
        .to_os_string();
    if let Some(profile) = name.to_str().and_then(|name| name.strip_suffix(".chat")) {
        name = profile.into();
    }
    artifactize_provider::auth::Location::beside(&profile(state).with_file_name(name))
}
fn inventory(state: &std::path::Path) -> artifactize_provider::secret::Inventory {
    let location = credentials(state).ok();
    artifactize_provider::secret::Inventory::read(location.as_ref(), location.as_ref())
}
