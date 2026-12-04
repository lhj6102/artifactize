//! Chat's ACP ownership and handoff, on the adapter's typed transport.
pub(crate) mod engine;
pub(crate) mod follow;
pub mod handoff;
pub(crate) mod pool;
pub use crate::acp_state::*;
pub use artifactize_acp::*;

// Chat's serialized display projections. ACP paths stay typed until they cross this seam.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolLocation {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDiff {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_text: Option<String>,
    pub new_text: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: PermissionOptionKind,
    /// A display disclosure, not a claim about what an agent will actually persist.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub persists_in_agent_settings: bool,
}
