use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};

use super::{Result, rpc::Rpc};
use crate::wire::CONFIG_TIMEOUT;

const PROFILE_PREFIX: &str = "permission-profile:";

pub(crate) fn is_profile(id: &str) -> bool {
    id.starts_with(PROFILE_PREFIX)
}

#[derive(Default, Deserialize)]
pub(super) struct Approval {
    approval_policy: Option<Policy>,
    approvals_reviewer: Option<Reviewer>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Policy {
    Untrusted,
    OnFailure,
    OnRequest,
    Never,
    Granular(GranularPolicy),
}

impl Policy {
    fn label(&self) -> &'static str {
        match self {
            Self::Untrusted => "untrusted",
            Self::OnFailure => "on-failure",
            Self::OnRequest => "on-request",
            Self::Never => "never",
            Self::Granular(_) => "granular",
        }
    }
}

#[derive(Deserialize, Serialize)]
struct GranularPolicy {
    sandbox_approval: bool,
    rules: bool,
    skill_approval: bool,
    request_permissions: bool,
    mcp_elicitations: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Reviewer {
    User,
    AutoReview,
    GuardianSubagent,
}

#[derive(Clone, Copy)]
enum Preset {
    ReadOnly,
    WorkspaceWrite,
    AutoReview,
    FullAccess,
}

impl Preset {
    const ALL: [Self; 4] = [
        Self::ReadOnly,
        Self::WorkspaceWrite,
        Self::AutoReview,
        Self::FullAccess,
    ];

    fn id(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
            Self::AutoReview => "agent",
            Self::FullAccess => "agent-full-access",
        }
    }

    fn choice(self) -> Value {
        let (name, description) = match self {
            Self::ReadOnly => (
                "Read-only",
                "Requires approval to edit files and access the internet.",
            ),
            Self::WorkspaceWrite => (
                "Workspace access",
                "Edit workspace files; ask before writing outside the workspace or accessing the network.",
            ),
            Self::AutoReview => (
                "Auto review",
                "Only ask for actions detected as potentially unsafe",
            ),
            Self::FullAccess => (
                "Full access",
                "Unrestricted access to the internet and any file on your computer",
            ),
        };
        json!({"value": self.id(), "name": name, "description": description})
    }

    fn approval(self) -> (Policy, Reviewer) {
        match self {
            Self::ReadOnly | Self::WorkspaceWrite => (Policy::OnRequest, Reviewer::User),
            Self::AutoReview => (Policy::OnRequest, Reviewer::AutoReview),
            Self::FullAccess => (Policy::Never, Reviewer::User),
        }
    }

    fn sandbox(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite | Self::AutoReview => "workspace-write",
            Self::FullAccess => "danger-full-access",
        }
    }

    fn turn_policy(self) -> Value {
        match self {
            Self::ReadOnly => json!({"type": "readOnly", "networkAccess": false}),
            Self::WorkspaceWrite | Self::AutoReview => json!({
                "type": "workspaceWrite", "writableRoots": [], "networkAccess": false,
                "excludeTmpdirEnvVar": false, "excludeSlashTmp": false,
            }),
            Self::FullAccess => json!({"type": "dangerFullAccess"}),
        }
    }
}

#[derive(Deserialize)]
pub(super) struct ActiveProfile {
    pub id: String,
}

#[derive(Deserialize)]
struct Summary {
    id: String,
    description: Option<String>,
    allowed: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    data: Vec<Summary>,
    next_cursor: Option<String>,
}

enum Selection {
    Preset(Preset),
    Profile(String),
}

pub(super) struct Modes {
    profiles: Vec<Summary>,
    approval: Approval,
    selected: Selection,
}

impl Modes {
    pub(super) async fn discover<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
        rpc: &mut Rpc<R, W>,
        cwd: &str,
    ) -> Result<Self> {
        let mut profiles = Vec::new();
        let mut cursors = HashSet::new();
        let mut cursor = None;
        loop {
            let page = match rpc
                .call::<Page>(
                    "permissionProfile/list",
                    json!({"cwd": cwd, "cursor": cursor}),
                    CONFIG_TIMEOUT,
                )
                .await
            {
                Ok(page) => page,
                // Older app servers support the presets but have no profile catalog.
                Err(error) if error.unsupported() && cursor.is_none() => break,
                Err(error) => return Err(error.into()),
            };
            profiles.extend(page.data.into_iter().filter(|profile| {
                profile.allowed && !profile.id.is_empty() && !profile.id.starts_with(':')
            }));
            let Some(next) = page.next_cursor else { break };
            if !cursors.insert(next.clone()) {
                return Err("Codex repeated a permission profile cursor.".into());
            }
            cursor = Some(next);
        }
        Ok(Self {
            profiles,
            approval: Approval::default(),
            selected: Selection::Preset(Preset::AutoReview),
        })
    }

    pub(super) fn has_profiles(&self) -> bool {
        !self.profiles.is_empty()
    }

    pub(super) fn initialize(&mut self, active: Option<&str>) {
        self.selected = active
            .and_then(|id| self.profile(id))
            .unwrap_or(Selection::Preset(Preset::AutoReview));
    }

    pub(super) fn uses_profile(&self) -> bool {
        matches!(self.selected, Selection::Profile(_))
    }

    pub(super) fn set_approval(&mut self, approval: Approval) {
        self.approval = approval;
    }

    fn profile(&self, id: &str) -> Option<Selection> {
        self.profiles
            .iter()
            .any(|profile| profile.id == id)
            .then(|| Selection::Profile(id.to_owned()))
    }

    pub(super) fn set(&mut self, id: &str) -> Result<()> {
        let mode = if let Some(profile) = id.strip_prefix(PROFILE_PREFIX) {
            self.profile(profile)
        } else {
            Preset::ALL
                .into_iter()
                .find(|preset| preset.id() == id)
                .map(Selection::Preset)
        };
        self.selected = mode.ok_or("Unsupported Codex permission mode.")?;
        Ok(())
    }

    pub(super) fn option(&self) -> Value {
        let presets: Vec<_> = Preset::ALL.into_iter().map(Preset::choice).collect();
        let options = if self.profiles.is_empty() {
            json!(presets)
        } else {
            let profiles: Vec<_> = self
                .profiles
                .iter()
                .map(|profile| {
                    let id = &profile.id;
                    let description = profile
                        .description
                        .clone()
                        .unwrap_or_else(|| format!("Use the {id} Codex permission profile."));
                    json!({"value": format!("{PROFILE_PREFIX}{id}"), "name": id, "description": description})
                })
                .collect();
            json!([
                {"group": "sandbox-modes", "name": "Sandbox Modes", "options": presets},
                {"group": "permission-profiles", "name": "Permission Profiles", "options": profiles},
            ])
        };
        let current = match &self.selected {
            Selection::Preset(preset) => preset.id().into(),
            Selection::Profile(id) => format!("{PROFILE_PREFIX}{id}"),
        };
        json!({"type": "select", "id": "mode", "name": "Mode", "category": "mode",
            "description": "Approval and sandboxing preset for the session", "currentValue": current,
            "options": options})
    }

    pub(super) fn status(&self) -> (&str, &str, &str) {
        match &self.selected {
            Selection::Preset(preset) => (preset.approval().0.label(), "Sandbox", preset.sandbox()),
            Selection::Profile(id) => (self.profile_policy().label(), "Permission profile", id),
        }
    }

    fn profile_policy(&self) -> &Policy {
        self.approval
            .approval_policy
            .as_ref()
            .unwrap_or(&Policy::OnRequest)
    }

    pub(super) fn apply(&self, params: &mut Value, cwd: &str, request: Request) {
        match &self.selected {
            Selection::Preset(preset) => {
                let (policy, reviewer) = preset.approval();
                params["approvalPolicy"] = json!(policy);
                params["approvalsReviewer"] = json!(reviewer);
                match request {
                    Request::Open => {
                        params["sandbox"] = json!(preset.sandbox());
                        if matches!(preset, Preset::WorkspaceWrite | Preset::AutoReview) {
                            params["config"]["sandbox_workspace_write"] = json!({
                                "writable_roots": [], "network_access": false,
                                "exclude_tmpdir_env_var": false, "exclude_slash_tmp": false,
                            });
                        }
                    }
                    Request::Turn => params["sandboxPolicy"] = preset.turn_policy(),
                }
            }
            Selection::Profile(id) => {
                params["approvalPolicy"] = json!(self.profile_policy());
                params["approvalsReviewer"] = json!(
                    self.approval
                        .approvals_reviewer
                        .as_ref()
                        .unwrap_or(&Reviewer::User)
                );
                params["permissions"] = json!(id);
                // ACP admits one worktree. There are no extra workspace directories to add.
                params["runtimeWorkspaceRoots"] = json!([cwd]);
            }
        }
    }
}

pub(super) enum Request {
    Open,
    Turn,
}
