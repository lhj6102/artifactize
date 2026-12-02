//! Settings: the agents and their CLIs' own sign-ins, the API providers' keys, the custom
//! providers, the shared review store and the limits, through the same library calls as the
//! CLI. Nothing here stores, validates or reaches a service on its own; secrets never come back
//! to the frontend.
mod agents;
mod chat_agents;
mod limits;
mod providers;
mod remote;
mod sign_in;

pub use agents::*;
pub use chat_agents::*;
pub use limits::*;
pub use providers::*;
pub use remote::*;

/// The agent sign-in in progress, if any.
#[derive(Default)]
pub struct Settings {
    agent_sign_ins: sign_in::SignIns<agents::AgentSignIns>,
}

impl Settings {
    /// Stop the sign-in; the returned future ends once it has ended.
    pub(crate) fn close(&self) -> impl std::future::Future<Output = ()> + use<> {
        self.agent_sign_ins.close()
    }
}
