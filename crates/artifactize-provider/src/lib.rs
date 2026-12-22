//! Direct HTTP providers, credentials, and conversation turns.

pub mod agents;
pub mod auth;
#[doc(hidden)]
pub mod claude_stream;
#[doc(hidden)]
pub mod json;
#[doc(hidden)]
pub mod json_lines;
pub mod llm;
pub mod names;
mod platform;
pub mod secret;
