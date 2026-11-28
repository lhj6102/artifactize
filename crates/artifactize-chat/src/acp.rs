//! Chat's ACP ownership and handoff, on the adapter's typed transport.
pub(crate) mod engine;
pub mod handoff;
pub(crate) mod pool;
pub use crate::acp_state::*;
pub use artifactize_acp::*;
