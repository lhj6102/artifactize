//! Team and CI token settings, forwarded to the library's account and team operations.
use crate::{App, Failure, ids::EpochMillis};
use artifactize_core::auth::remote;
use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Debug, Clone, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RemoteIdentity {
    User {
        user: RemoteUser,
        teams: Vec<RemoteTeam>,
    },
    Ci {
        name: String,
        team: RemoteTeamSummary,
        scopes: Vec<RemoteScope>,
    },
}

impl From<remote::Identity> for RemoteIdentity {
    fn from(identity: remote::Identity) -> Self {
        match identity {
            remote::Identity::User { user, teams } => Self::User {
                user: RemoteUser {
                    id: user.id.to_string(),
                    login: user.login,
                },
                teams: teams.into_iter().map(Into::into).collect(),
            },
            remote::Identity::Ci { name, team, scopes } => Self::Ci {
                name,
                team: team.into(),
                scopes: scopes.into_iter().map(Into::into).collect(),
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
pub struct RemoteUser {
    /// A GitHub account ID, in decimal text to preserve its full value in JavaScript.
    id: String,
    login: String,
}

#[derive(Debug, Clone, Serialize, Type)]
pub struct RemoteTeamSummary {
    id: String,
    name: String,
}

impl From<remote::TeamSummary> for RemoteTeamSummary {
    fn from(team: remote::TeamSummary) -> Self {
        Self {
            id: team.id,
            name: team.name,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
pub struct RemoteTeam {
    id: String,
    name: String,
    role: RemoteRole,
}

impl From<remote::Team> for RemoteTeam {
    fn from(team: remote::Team) -> Self {
        Self {
            id: team.id,
            name: team.name,
            role: team.role.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum RemoteRole {
    Owner,
    Member,
}

impl From<remote::Role> for RemoteRole {
    fn from(role: remote::Role) -> Self {
        match role {
            remote::Role::Owner => Self::Owner,
            remote::Role::Member => Self::Member,
        }
    }
}

impl From<RemoteRole> for remote::Role {
    fn from(role: RemoteRole) -> Self {
        match role {
            RemoteRole::Owner => Self::Owner,
            RemoteRole::Member => Self::Member,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RemoteInvite {
    code: String,
    expires_at: EpochMillis,
}

#[derive(Debug, Clone, Serialize, Type)]
pub struct RemoteMember {
    /// A GitHub account ID, in decimal text to preserve its full value in JavaScript.
    id: String,
    login: String,
    role: RemoteRole,
}

impl From<remote::Member> for RemoteMember {
    fn from(member: remote::Member) -> Self {
        Self {
            id: member.id.to_string(),
            login: member.login,
            role: member.role.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum RemoteScope {
    Read,
    Publish,
}

impl From<remote::Scope> for RemoteScope {
    fn from(scope: remote::Scope) -> Self {
        match scope {
            remote::Scope::Read => Self::Read,
            remote::Scope::Publish => Self::Publish,
        }
    }
}

impl From<RemoteScope> for remote::Scope {
    fn from(scope: RemoteScope) -> Self {
        match scope {
            RemoteScope::Read => Self::Read,
            RemoteScope::Publish => Self::Publish,
        }
    }
}

/// The credential is returned only by creation, not a list or a status read.
#[derive(Serialize, Type)]
pub struct RemoteIssuedToken {
    name: String,
    scopes: Vec<RemoteScope>,
    token: String,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RemoteCiToken {
    name: String,
    scopes: Vec<RemoteScope>,
    created_at: EpochMillis,
    last_used_at: Option<EpochMillis>,
}

impl From<remote::CiToken> for RemoteCiToken {
    fn from(token: remote::CiToken) -> Self {
        Self {
            name: token.name,
            scopes: token.scopes.into_iter().map(Into::into).collect(),
            created_at: token.created_at.time().into(),
            last_used_at: token.last_used_at.map(|at| at.time().into()),
        }
    }
}

fn management(app: &App) -> Result<remote::Management, Failure> {
    remote::management(Some(&app.launch.state), app.launch.settings_repo())
        .map_err(Failure::Account)
}

#[tauri::command]
#[specta::specta]
pub async fn remote_team_create(
    app: tauri::State<'_, App>,
    name: String,
) -> Result<RemoteTeam, Failure> {
    management(&app)?
        .team_create(&name)
        .await
        .map(Into::into)
        .map_err(Failure::Account)
}

#[tauri::command]
#[specta::specta]
pub async fn remote_team_list(app: tauri::State<'_, App>) -> Result<Vec<RemoteTeam>, Failure> {
    management(&app)?
        .team_list()
        .await
        .map(|teams| teams.into_iter().map(Into::into).collect())
        .map_err(Failure::Account)
}

#[tauri::command]
#[specta::specta]
pub async fn remote_team_use(
    app: tauri::State<'_, App>,
    name_or_id: String,
) -> Result<RemoteTeam, Failure> {
    management(&app)?
        .team_use(&name_or_id)
        .await
        .map(Into::into)
        .map_err(Failure::Account)
}

#[tauri::command]
#[specta::specta]
pub async fn remote_team_delete(
    app: tauri::State<'_, App>,
    name_or_id: String,
) -> Result<(), Failure> {
    management(&app)?
        .team_delete(&name_or_id)
        .await
        .map_err(Failure::Account)
}

#[tauri::command]
#[specta::specta]
pub async fn remote_team_invite(app: tauri::State<'_, App>) -> Result<RemoteInvite, Failure> {
    let invite = management(&app)?
        .team_invite()
        .await
        .map_err(Failure::Account)?;
    Ok(RemoteInvite {
        code: invite.code,
        expires_at: invite.expires_at.time().into(),
    })
}

#[tauri::command]
#[specta::specta]
pub async fn remote_team_join(
    app: tauri::State<'_, App>,
    code: String,
) -> Result<RemoteTeam, Failure> {
    management(&app)?
        .team_join(&code)
        .await
        .map(Into::into)
        .map_err(Failure::Account)
}

#[tauri::command]
#[specta::specta]
pub async fn remote_team_members(app: tauri::State<'_, App>) -> Result<Vec<RemoteMember>, Failure> {
    management(&app)?
        .team_members()
        .await
        .map(|members| members.into_iter().map(Into::into).collect())
        .map_err(Failure::Account)
}

#[tauri::command]
#[specta::specta]
pub async fn remote_team_role(
    app: tauri::State<'_, App>,
    login: String,
    role: RemoteRole,
) -> Result<RemoteMember, Failure> {
    management(&app)?
        .team_role(&login, role.into())
        .await
        .map(Into::into)
        .map_err(Failure::Account)
}

#[tauri::command]
#[specta::specta]
pub async fn remote_team_remove(
    app: tauri::State<'_, App>,
    login: String,
    purge: bool,
) -> Result<(), Failure> {
    management(&app)?
        .team_remove(&login, purge)
        .await
        .map_err(Failure::Account)
}

#[tauri::command]
#[specta::specta]
pub async fn remote_team_leave(app: tauri::State<'_, App>) -> Result<(), Failure> {
    management(&app)?
        .team_leave()
        .await
        .map_err(Failure::Account)
}

#[tauri::command]
#[specta::specta]
pub async fn remote_token_add(
    app: tauri::State<'_, App>,
    name: String,
    scopes: Vec<RemoteScope>,
) -> Result<RemoteIssuedToken, Failure> {
    let issued = management(&app)?
        .token_add(&name, scopes.into_iter().map(Into::into).collect())
        .await
        .map_err(Failure::Account)?;
    Ok(RemoteIssuedToken {
        name: issued.name,
        scopes: issued.scopes.into_iter().map(Into::into).collect(),
        token: issued.token,
    })
}

#[tauri::command]
#[specta::specta]
pub async fn remote_token_list(app: tauri::State<'_, App>) -> Result<Vec<RemoteCiToken>, Failure> {
    management(&app)?
        .token_list()
        .await
        .map(|tokens| tokens.into_iter().map(Into::into).collect())
        .map_err(Failure::Account)
}

#[tauri::command]
#[specta::specta]
pub async fn remote_token_revoke(
    app: tauri::State<'_, App>,
    name: String,
    purge: bool,
) -> Result<(), Failure> {
    management(&app)?
        .token_revoke(&name, purge)
        .await
        .map_err(Failure::Account)
}
