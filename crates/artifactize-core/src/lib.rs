//! Pull validation and explicit review execution.

// Shared test fixtures use the same crate path in unit and integration test builds.
#[cfg(test)]
extern crate self as artifactize_core;

pub mod agent;
/// The provider's agent catalog: every coding-agent CLI artifactize knows.
pub use artifactize_provider::agents;
pub mod auth;
pub mod broker;
pub mod cache;
pub mod changes;
pub mod config;
pub mod diagnostics;
pub mod graph;
pub mod graph_structure;
pub mod human;
pub mod inspect;
mod json;
pub mod limits;
pub mod llm;
pub mod monitor;
pub mod platform;
pub mod process;
pub mod project;
pub mod query;
pub mod release;
pub mod remote;
pub mod repository;
pub mod review;
pub mod runs;
pub mod runtime;
pub mod scope;
mod secret;
pub mod store;
pub mod surface;
pub mod task;
pub mod tools;
pub mod types;
pub mod viewer;
pub mod web;
pub mod workspace;

pub use store::state_dir;

/// Links, permissions, processes and the Windows stand-ins for Unix utilities, shared with
/// the integration tests.
#[cfg(test)]
#[path = "../tests/support/os.rs"]
mod test_os;

#[cfg(test)]
#[path = "tests/declaration.rs"]
mod test_declaration;

/// A saved request shared by test fixtures.
#[cfg(test)]
#[path = "../tests/support/request.rs"]
mod test_request;

/// Saved Agent conversation files shared by test fixtures.
#[cfg(test)]
#[path = "../tests/support/session_files.rs"]
mod test_session_files;

#[cfg(test)]
#[path = "tests/performance.rs"]
mod performance;

pub mod verify_tools;
