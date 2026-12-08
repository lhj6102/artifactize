//! Settings: the agents and their CLIs' own sign-ins, the API providers' keys, the custom
//! providers, the shared review store, the sign-off grace and what Chat and Agent evals cost,
//! through the same library calls as the CLI. Nothing here stores, validates or reaches a
//! service on its own; a newly issued CI token is the only credential sent to the frontend.
mod agents;
mod chat_agents;
mod limits;
mod providers;
mod remote;
mod remote_login;
mod remote_team;
mod sign_in;
mod usage;

pub use agents::*;
pub use chat_agents::*;
pub use limits::*;
pub use providers::*;
pub use remote::*;
pub use remote_login::*;
pub use remote_team::*;
pub use usage::*;

/// Sign-ins in progress and the Settings readers.
#[derive(Default)]
pub struct Settings {
    agent_sign_ins: sign_in::SignIns<agents::AgentSignIns>,
    remote_sign_in: remote_login::RemoteSignIn,
    /// What ended Runs' Agent evals spent, read once.
    evals: artifactize_core::query::usage::EvalUsageReader,
}

impl Settings {
    /// Stop sign-ins in progress; the returned future waits for owned agent tasks.
    pub(crate) fn close(&self) -> impl std::future::Future<Output = ()> + use<> {
        self.remote_sign_in.stop();
        self.agent_sign_ins.close()
    }
}
