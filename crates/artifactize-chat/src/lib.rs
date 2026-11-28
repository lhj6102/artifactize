//! Workspace-bound conversations and their independently owned state. The daemon is the only
//! entry point: clients reach it through `artifactize-chat-client`.
mod acp;
mod acp_state;
mod agent;
mod branches;
mod chat;
mod children;
pub mod daemon;
mod llm;
mod plugins;
mod store;
mod task;
mod types;
mod workspace;

pub(crate) use artifactize_acp::platform;
pub(crate) use artifactize_acp::workspace as repository;
pub(crate) use artifactize_foundation::platform::process;
pub(crate) use artifactize_provider::names as config;
mod broker {
    pub(crate) use crate::types::Timestamp;
    pub(crate) fn now() -> Timestamp {
        Timestamp::now()
    }
}

fn credentials(state: &std::path::Path) -> Result<artifactize_provider::auth::Location, String> {
    let profile = if state.extension() == Some(std::ffi::OsStr::new("chat")) {
        state.with_extension("")
    } else {
        state.to_owned()
    };
    artifactize_provider::auth::Location::beside(&profile)
}
fn inventory(state: &std::path::Path) -> artifactize_provider::secret::Inventory {
    let location = credentials(state).ok();
    artifactize_provider::secret::Inventory::read(location.as_ref(), location.as_ref())
}
