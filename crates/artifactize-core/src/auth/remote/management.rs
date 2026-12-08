//! Team and CI-token operations shared by the CLI and desktop settings.

use std::path::{Path, PathBuf};

use reqwest::Method;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;

use super::{Identity, Remote, Role, Scope, Team, TokenSource, User, remote, state};
use crate::types::{ReuseKey, Timestamp};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Invite {
    pub code: String,
    pub expires_at: Timestamp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Member {
    pub id: u64,
    pub login: String,
    pub role: Role,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct IssuedToken {
    pub name: String,
    pub scopes: Vec<Scope>,
    pub token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiToken {
    pub name: String,
    pub scopes: Vec<Scope>,
    pub created_at: Timestamp,
    pub last_used_at: Option<Timestamp>,
}

pub struct Management {
    state: PathBuf,
    remote: Remote,
}

pub fn management(state: Option<&Path>, repo: Option<&Path>) -> Result<Management, String> {
    let remote = remote(state, repo)?
        .ok_or("The remote review store is disabled by ARTIFACTIZE_REMOTE=off.")?;
    if remote.token_source() == TokenSource::None {
        return Err(
            "No remote token; run `artifactize remote login` or set ARTIFACTIZE_REMOTE_TOKEN."
                .into(),
        );
    }
    Ok(Management {
        state: crate::store::state_dir(state)?,
        remote,
    })
}

/// A name is not globally unique. A specific ID resolves even when a name is ambiguous.
fn named_team(teams: Vec<Team>, name_or_id: &str) -> Result<Team, String> {
    if let Some(team) = teams.iter().find(|team| team.id == name_or_id) {
        return Ok(team.clone());
    }
    let mut named = teams.into_iter().filter(|team| team.name == name_or_id);
    match (named.next(), named.next()) {
        (Some(team), None) => Ok(team),
        (Some(_), Some(_)) => Err(
            "Several teams have that name; use the team ID from `artifactize remote team list`."
                .into(),
        ),
        _ => Err("No team has that name or ID; see `artifactize remote team list`.".into()),
    }
}

impl Management {
    async fn ask<T: DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
        route: &str,
    ) -> Result<T, String> {
        Ok(Remote::json(self.remote.send(request).await?, route).await?)
    }

    async fn user(&self) -> Result<(User, Vec<Team>), String> {
        match self.remote.whoami().await? {
            Identity::User { user, teams } => Ok((user, teams)),
            Identity::Ci { .. } => {
                Err("Team management needs a GitHub user session, not a CI token.".into())
            }
        }
    }

    async fn selected(&self) -> Result<(User, Team), String> {
        let (user, teams) = self.user().await?;
        let team = self.remote.user_team(&teams);
        Ok((user, team.cloned().ok_or("No team in use. Create or join a team, or select one with `artifactize remote team use`.")?))
    }

    pub async fn team_create(&self, name: &str) -> Result<Team, String> {
        let request = self
            .remote
            .request(Method::POST, &["v1", "teams"])?
            .json(&json!({"name": name}));
        let team: Team = self.ask(request, "create team").await?;
        state::select_team(&self.state, &team.id)?;
        Ok(team)
    }

    pub async fn team_list(&self) -> Result<Vec<Team>, String> {
        self.ask(self.remote.request(Method::GET, &["v1", "teams"])?, "teams")
            .await
    }

    pub async fn team_use(&self, name_or_id: &str) -> Result<Team, String> {
        let team = named_team(self.team_list().await?, name_or_id)?;
        state::select_team(&self.state, &team.id)?;
        Ok(team)
    }

    pub async fn team_delete(&self, name_or_id: &str) -> Result<(), String> {
        let team = named_team(self.team_list().await?, name_or_id)?;
        self.delete(&["v1", "teams", &team.id], false).await?;
        state::clear_team(&self.state, &team.id)
    }

    pub async fn team_invite(&self) -> Result<Invite, String> {
        let (_, team) = self.selected().await?;
        self.ask(
            self.remote
                .request(Method::POST, &["v1", "teams", &team.id, "invites"])?,
            "invite",
        )
        .await
    }

    pub async fn team_join(&self, code: &str) -> Result<Team, String> {
        let request = self
            .remote
            .request(Method::POST, &["v1", "invites", code, "accept"])?;
        let team: Team = self.ask(request, "join team").await?;
        state::select_team(&self.state, &team.id)?;
        Ok(team)
    }

    async fn members(&self, team: &str) -> Result<Vec<Member>, String> {
        self.ask(
            self.remote
                .request(Method::GET, &["v1", "teams", team, "members"])?,
            "members",
        )
        .await
    }

    pub async fn team_members(&self) -> Result<Vec<Member>, String> {
        self.members(&self.selected().await?.1.id).await
    }

    async fn member(&self, team: &str, login: &str) -> Result<Member, String> {
        self.members(team)
            .await?
            .into_iter()
            .find(|member| member.login.eq_ignore_ascii_case(login))
            .ok_or_else(|| {
                "No team member has that GitHub login; see `artifactize remote team members`."
                    .into()
            })
    }

    pub async fn team_role(&self, login: &str, role: Role) -> Result<Member, String> {
        let (_, team) = self.selected().await?;
        let member = self.member(&team.id, login).await?;
        let request = self
            .remote
            .request(
                Method::PATCH,
                &["v1", "teams", &team.id, "members", &member.id.to_string()],
            )?
            .json(&json!({"role": role}));
        self.ask(request, "member role").await
    }

    pub async fn team_remove(&self, login: &str, purge: bool) -> Result<(), String> {
        let (user, team) = self.selected().await?;
        let member = self.member(&team.id, login).await?;
        self.delete(
            &["v1", "teams", &team.id, "members", &member.id.to_string()],
            purge,
        )
        .await?;
        if user.id == member.id {
            state::clear_team(&self.state, &team.id)?;
        }
        Ok(())
    }

    pub async fn team_leave(&self) -> Result<(), String> {
        let (user, team) = self.selected().await?;
        self.delete(
            &["v1", "teams", &team.id, "members", &user.id.to_string()],
            false,
        )
        .await?;
        state::clear_team(&self.state, &team.id)
    }

    pub async fn token_add(&self, name: &str, scopes: Vec<Scope>) -> Result<IssuedToken, String> {
        let scopes = match scopes.as_slice() {
            [Scope::Read] => &[Scope::Read][..],
            [Scope::Read, Scope::Publish] | [Scope::Publish, Scope::Read] => {
                &[Scope::Read, Scope::Publish]
            }
            _ => return Err("CI token scopes must be `read` or `read,publish`.".into()),
        };
        let (_, team) = self.selected().await?;
        let request = self
            .remote
            .request(Method::POST, &["v1", "teams", &team.id, "tokens"])?
            .json(&json!({"name": name, "scopes": scopes}));
        self.ask(request, "add CI token").await
    }

    pub async fn token_list(&self) -> Result<Vec<CiToken>, String> {
        let (_, team) = self.selected().await?;
        self.ask(
            self.remote
                .request(Method::GET, &["v1", "teams", &team.id, "tokens"])?,
            "CI tokens",
        )
        .await
    }

    pub async fn token_revoke(&self, name: &str, purge: bool) -> Result<(), String> {
        let (_, team) = self.selected().await?;
        self.delete(&["v1", "teams", &team.id, "tokens", name], purge)
            .await
    }

    pub async fn remove_record(&self, key: &ReuseKey) -> Result<(), String> {
        let (_, team) = self.selected().await?;
        self.delete(&["v1", "teams", &team.id, "entries", key], false)
            .await
    }

    async fn delete(&self, path: &[&str], purge: bool) -> Result<(), String> {
        let request = self.remote.request_with_query(
            Method::DELETE,
            path,
            purge.then_some(("purge", "1")),
        )?;
        self.remote.send(request).await?;
        Ok(())
    }
}
