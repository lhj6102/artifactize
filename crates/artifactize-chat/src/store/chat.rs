//! The Chat catalog, single-writer turn ownership, v12 single-transaction permission CAS,
//! atomic `AcpBinding` generation CAS, and SQLite multi-table watermark.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use super::{Error, Receipts};
use crate::{
    acp::{
        AcpBinding, AgentId, ConfigOption, PermissionOption, PermissionRecord, PermissionStatus,
        WarmOwner,
        catalog::AgentAvailability,
        transport::{MAX_PENDING_PERMISSIONS, SessionState},
    },
    branches::Place,
    chat::{ChatTarget, NextWorkspace, Session, SessionView, Shelf, ToolKind},
    process::{self, ChildIdentity},
    repository,
    types::{SessionId, Timestamp},
};

fn save_agent_catalogue(
    db: &Connection,
    agent: &AgentId,
    availability: &AgentAvailability,
) -> Result<(), Error> {
    db.execute(
        "INSERT INTO chat_agent_catalogues(agent, data) VALUES(?1, ?2)
         ON CONFLICT(agent) DO UPDATE SET data=excluded.data",
        params![agent.as_str(), serde_json::to_string(availability)?],
    )?;
    Ok(())
}

fn agent_catalogue(db: &Connection, agent: &AgentId) -> Result<Option<AgentAvailability>, Error> {
    let data: Option<String> = db
        .query_row(
            "SELECT data FROM chat_agent_catalogues WHERE agent=?1",
            [agent.as_str()],
            |row| row.get(0),
        )
        .optional()?;
    Ok(data.as_deref().map(serde_json::from_str).transpose()?)
}

fn update_agent_catalogue(
    db: &Connection,
    agent: &AgentId,
    options: &[ConfigOption],
) -> Result<(), Error> {
    if let Some(mut availability @ AgentAvailability::Ready { .. }) = agent_catalogue(db, agent)? {
        availability.update_config(options.to_vec());
        save_agent_catalogue(db, agent, &availability)?;
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Owner {
    birth: ChildIdentity,
    pub(crate) token: String,
    #[serde(default)]
    pub(crate) stop_requested: bool,
    #[serde(default)]
    pub(crate) live_config_options: Vec<ConfigOption>,
}

impl Owner {
    pub(crate) fn current() -> Result<Self, String> {
        Ok(Self {
            birth: process::child_identity(std::process::id())
                .map_err(|error| error.to_string())?,
            token: crate::agent::uuid()?,
            stop_requested: false,
            live_config_options: Vec::new(),
        })
    }

    pub(crate) fn in_current_process(&self) -> bool {
        self.birth.pid.get() == std::process::id()
    }

    pub(crate) fn live(&self) -> Result<bool, String> {
        process::is_alive(Some(self.birth)).map_err(|error| error.to_string())
    }
}

/// Input to insert a new `PENDING` permission row in one `IMMEDIATE` transaction.
pub(crate) struct NewPermission {
    pub session_id: SessionId,
    pub owner_token: String,
    pub permission_id: String,
    pub rpc_request_id: String,
    pub title: String,
    pub tool_kind: ToolKind,
    pub summary: String,
    pub detail: Option<String>,
    pub options: Vec<PermissionOption>,
    pub created_at: Timestamp,
}

/// How long the reply to a permission may take to reach the agent while its delivery holds the
/// store's write lock.
const DELIVERY_WRITE_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

/// What became of one attempt to deliver a permission's choice to the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PermissionDelivery {
    /// The agent was sent `selected` with this option while the turn still owned the
    /// permission: `SELECTED -> DELIVERING -> DELIVERED` in one transaction.
    Delivered { option_id: String },
    /// The write failed or did not finish in time: `DELIVERING -> EXPIRED`.
    Expired { option_id: String },
    /// Stop won or owner lost token; owner must send ACP `cancelled` instead.
    Cancelled,
    /// Permission is still `PENDING` (user has not chosen yet).
    StillPending,
}

async fn read<T: Send + 'static>(
    db: &Receipts,
    read: impl FnOnce(&Connection) -> Result<T, Error> + Send + 'static,
) -> Result<Option<T>, String> {
    db.call(move |db| {
        let transaction = db.transaction()?;
        let rows = read(&transaction)?;
        transaction.commit()?;
        Ok::<_, Error>(Some(rows))
    })
    .await
}

pub(crate) async fn list(db: &Receipts, worktree: Option<&Path>) -> Result<Vec<Session>, String> {
    let worktree = worktree
        .map(crate::workspace::canonical_target)
        .transpose()
        .map_err(|error| error.to_string())?
        .as_deref()
        .map(crate::platform::path_text);
    let state_owner = db.owner.clone();
    Ok(read(db, move |db| {
        let mut statement = db.prepare(
            "SELECT s.data, a.data, \
             EXISTS(SELECT 1 FROM chat_pending_permissions p WHERE p.session_id=s.id AND p.status='PENDING') \
             FROM chat_sessions s LEFT JOIN chat_active_turns a ON a.session_id=s.id \
             WHERE ?1 IS NULL OR s.worktree=?1 ORDER BY s.updated_at DESC,s.id DESC",
        )?;
        let rows = statement
            .query_map([worktree], session_row)?
            .map(|row| session(row?, &state_owner))
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(rows)
    })
    .await?
    .unwrap_or_default())
}

pub(crate) async fn for_branch(db: &Receipts, branch: &Place) -> Result<Vec<Session>, String> {
    let branch = branch.clone();
    let state_owner = db.owner.clone();
    Ok(read(db, move |db| {
        let mut statement = db.prepare(
            "SELECT s.data, a.data, \
             EXISTS(SELECT 1 FROM chat_pending_permissions p WHERE p.session_id=s.id AND p.status='PENDING') \
             FROM chat_sessions s LEFT JOIN chat_active_turns a ON a.session_id=s.id \
             ORDER BY s.updated_at DESC,s.id DESC",
        )?;
        let mut sessions = Vec::new();
        for row in statement.query_map([], session_row)? {
            let (data, owner, pending_perm) = row?;
            let saved = Session::from_storage_json(&data)?;
            if saved.branch() == branch {
                sessions.push(with_activity(saved, owner, pending_perm, &state_owner)?);
            }
        }
        Ok(sessions)
    })
    .await?
    .unwrap_or_default())
}

/// Read only active owners, even if they are no longer alive.
pub(crate) async fn active_turns(
    db: &Receipts,
    live: bool,
) -> Result<Vec<(Session, Owner)>, String> {
    let state_owner = db.owner.clone();
    Ok(read(db, move |db| {
        let mut query = db.prepare(
            "SELECT s.data, a.data FROM chat_active_turns a JOIN chat_sessions s ON s.id=a.session_id",
        )?;
        let rows = query.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut active = Vec::new();
        for row in rows {
            let (data, owner) = row?;
            let owner: Owner = serde_json::from_str(&owner)?;
            if owner.live().map_err(Error::Invalid)? == live {
                let mut session = Session::from_storage_json(&data)?;
                if !live {
                    refresh_activity(&mut session, &state_owner);
                }
                active.push((session, owner));
            }
        }
        Ok(active)
    })
    .await?
    .unwrap_or_default())
}

pub(crate) async fn turn_owner(db: &Receipts, id: &SessionId) -> Result<Option<Owner>, String> {
    let id = id.clone();
    Ok(read(db, move |db| owner(db, &id)).await?.flatten())
}

pub(crate) async fn load(db: &Receipts, id: &SessionId) -> Result<Session, String> {
    find(db, id)
        .await?
        .ok_or_else(|| format!("No Chat session {id}."))
}

pub(crate) async fn find(db: &Receipts, id: &SessionId) -> Result<Option<Session>, String> {
    let id = id.clone();
    let state_owner = db.owner.clone();
    read(db, move |db| find_session(db, &state_owner, &id))
        .await
        .map(Option::flatten)
}

/// Read all permission rows for a session (ordered by creation time).
pub(crate) async fn list_permissions(
    db: &Receipts,
    id: &SessionId,
) -> Result<Vec<PermissionRecord>, String> {
    let id = id.clone();
    Ok(read(db, move |db| query_permissions(db, &id))
        .await?
        .unwrap_or_default())
}

fn session_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, Option<String>, bool)> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
}

fn load_session(db: &Connection, state: &super::Owner, id: &SessionId) -> Result<Session, Error> {
    find_session(db, state, id)?.ok_or_else(|| Error::Invalid(format!("No Chat session {id}.")))
}

fn find_session(
    db: &Connection,
    state: &super::Owner,
    id: &SessionId,
) -> Result<Option<Session>, Error> {
    let row = db
        .query_row(
            "SELECT s.data, a.data, \
             EXISTS(SELECT 1 FROM chat_pending_permissions p WHERE p.session_id=s.id AND p.status='PENDING') \
             FROM chat_sessions s LEFT JOIN chat_active_turns a ON a.session_id=s.id WHERE s.id=?1",
            [id],
            session_row,
        )
        .optional()?;
    row.map(|row| session(row, state)).transpose()
}

fn session(
    (data, owner, pending_perm): (String, Option<String>, bool),
    state: &super::Owner,
) -> Result<Session, Error> {
    with_activity(
        Session::from_storage_json(&data)?,
        owner,
        pending_perm,
        state,
    )
}

fn with_activity(
    mut session: Session,
    owner_json: Option<String>,
    pending_perm: bool,
    state: &super::Owner,
) -> Result<Session, Error> {
    if let Some(owner_json) = owner_json {
        let active: Owner = serde_json::from_str(&owner_json)?;
        session.running = active.live().map_err(Error::Invalid)?;
        if session.running {
            session.live_config_options = active.live_config_options;
        }
    }
    session.waiting_permission = session.running && pending_perm;
    refresh_activity(&mut session, state);
    Ok(session)
}

fn refresh_activity(session: &mut Session, state: &super::Owner) {
    if session.needs_activity() {
        session.refresh_activity(crate::chat::recorded_outcome(state, &session.id));
    }
}

fn owner(db: &Connection, id: &SessionId) -> Result<Option<Owner>, Error> {
    let data: Option<String> = db
        .query_row(
            "SELECT data FROM chat_active_turns WHERE session_id=?",
            [id],
            |row| row.get(0),
        )
        .optional()?;
    data.map(|data| serde_json::from_str(&data).map_err(Error::from))
        .transpose()
}

fn query_permissions(db: &Connection, id: &SessionId) -> Result<Vec<PermissionRecord>, Error> {
    let mut stmt = db.prepare(
        "SELECT session_id, owner_token, permission_id, rpc_request_id, title, tool_kind, \
         summary, detail, options_json, status, selected_option_id, created_at, resolved_at \
         FROM chat_pending_permissions WHERE session_id=?1 ORDER BY created_at ASC, permission_id ASC",
    )?;
    let rows = stmt.query_map([id], |row| {
        Ok((
            row.get::<_, SessionId>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, String>(6)?,
            row.get::<_, Option<String>>(7)?,
            row.get::<_, String>(8)?,
            row.get::<_, String>(9)?,
            row.get::<_, Option<String>>(10)?,
            row.get::<_, Timestamp>(11)?,
            row.get::<_, Option<Timestamp>>(12)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (
            session_id,
            owner_token,
            permission_id,
            rpc_request_id,
            title,
            tool_kind,
            summary,
            detail,
            options_json,
            status_str,
            selected_option_id,
            created_at,
            resolved_at,
        ) = row?;
        let options: Vec<PermissionOption> = serde_json::from_str(&options_json)?;
        let status = PermissionStatus::from_db(&status_str).map_err(Error::Invalid)?;
        out.push(PermissionRecord {
            session_id,
            owner_token,
            permission_id,
            rpc_request_id,
            title,
            tool_kind: ToolKind::from_db(&tool_kind),
            summary,
            detail,
            options,
            status,
            selected_option_id,
            created_at,
            resolved_at,
        });
    }
    Ok(out)
}

/// Settle any remaining open permissions for a session inside an active transaction:
/// `PENDING`/`SELECTED` -> `CANCELLED`, interrupted `DELIVERING` -> `EXPIRED`.
fn cleanup_open_permissions(
    tx: &rusqlite::Transaction<'_>,
    session_id: &SessionId,
    at: Timestamp,
) -> Result<(), Error> {
    tx.execute(
        "UPDATE chat_pending_permissions SET status='CANCELLED', resolved_at=?1 \
         WHERE session_id=?2 AND status IN ('PENDING','SELECTED')",
        params![at, session_id],
    )?;
    tx.execute(
        "UPDATE chat_pending_permissions SET status='EXPIRED', resolved_at=?1 \
         WHERE session_id=?2 AND status='DELIVERING'",
        params![at, session_id],
    )?;
    Ok(())
}

impl Receipts {
    pub(crate) async fn remove_chat(&self, id: &SessionId) -> Result<bool, String> {
        let id = id.clone();
        self.call(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if owner(&tx, &id)?.is_some() {
                return Err(Error::Invalid(
                    "Cannot remove a Chat session during its turn.".into(),
                ));
            }
            let count = tx.execute("DELETE FROM chat_sessions WHERE id = ?", [&id])?;
            tx.commit()?;
            Ok::<_, Error>(count != 0)
        })
        .await
    }

    pub(crate) async fn create_chat(&self, session: &Session) -> Result<(), String> {
        let session = session.clone();
        self.call(move |db| {
            db.execute(
                "INSERT INTO chat_sessions(id,worktree,updated_at,data) VALUES (?,?,?,?)",
                params![
                    session.id,
                    crate::platform::path_text(&session.worktree),
                    session.updated_at,
                    session.to_storage_json()?
                ],
            )?;
            Ok::<_, Error>(())
        })
        .await
    }

    /// Accept the turn with an explicit target, or take the latest saved target atomically.
    /// Merges `view` and `acp_binding` from the current committed row so stale caller copies
    /// never overwrite a concurrent `generation` bump.
    pub(crate) async fn accept_chat(
        &self,
        session: &Session,
        selection: Option<ChatTarget>,
    ) -> Result<(ChatTarget, Option<AcpBinding>), String> {
        let state = self.owner.clone();
        let mut session = session.clone();
        self.call(move |db| {
            let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let current = saved_chat(&transaction, &session.id)?;
            let target = selection.or(current.target.clone()).ok_or_else(|| {
                Error::Invalid("The saved Chat target was removed before the turn started.".into())
            })?;
            let mut acp_binding = current.acp_binding.clone();
            // If the explicit selection switches to a different ACP agent (or away from ACP),
            // atomically bump generation and clear remote_session_id / warm_owner.
            if let Some(binding) = acp_binding.as_mut() {
                let same_agent = matches!(
                    &target,
                    ChatTarget::Acp { agent, .. } if agent == &binding.agent_id
                );
                if !same_agent {
                    binding.generation = binding.generation.saturating_add(1);
                    binding.remote_session_id = None;
                    binding.warm_owner = None;
                }
            }
            let switched = current.target.as_ref() != Some(&target);
            session.previous_engine = if current.previous_engine.is_some() {
                current.previous_engine
            } else if switched {
                current
                    .target
                    .as_ref()
                    .map(|prev| crate::chat::configured_engine_label(prev, state.state()))
            } else {
                None
            };
            (session.cached_config_options, session.agent_state) =
                match (&current.target, &target) {
                    (
                        Some(ChatTarget::Acp { agent: before, .. }),
                        ChatTarget::Acp { agent, .. },
                    ) if before == agent => (current.cached_config_options, current.agent_state),
                    _ => Default::default(),
                };
            session.target = Some(target.clone());
            session.view = current.view;
            session.name = current.name;
            session.shelf = current.shelf;
            session.next_workspace = current.next_workspace;
            session.acp_binding = acp_binding.clone();
            session.moved_from = None;
            save(&transaction, &session)?;
            transaction.commit()?;
            Ok::<_, Error>((target, acp_binding))
        })
        .await
    }

    /// Save the session's ChatTarget; when switching ACP agent (or engine), atomically
    /// increment `acp_binding.generation` and clear `remote_session_id` and `warm_owner`.
    pub(crate) async fn set_chat_target(
        &self,
        id: &SessionId,
        target: ChatTarget,
    ) -> Result<(Session, bool), String> {
        let state = self.owner.clone();
        let id = id.clone();
        self.call(move |db| {
            let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut session = load_session(&transaction, &state, &id)?;
            let changed = session.target.as_ref() != Some(&target);
            let mut agent_changed = false;
            if changed {
                let prev_agent = match &session.target {
                    Some(ChatTarget::Acp { agent, .. }) => Some(agent.clone()),
                    _ => None,
                };
                let next_agent = match &target {
                    ChatTarget::Acp { agent, .. } => Some(agent.clone()),
                    _ => None,
                };
                // A running turn owns the binding it claimed: the next turn sees the new
                // agent differ from it and neither reuses nor loads it.
                let running = owner(&transaction, &id)?.is_some();
                if prev_agent != next_agent {
                    session.cached_config_options.clear();
                    session.agent_state = Default::default();
                    agent_changed = true;
                    if let Some(binding) = session.acp_binding.as_mut().filter(|_| !running) {
                        binding.generation = binding.generation.saturating_add(1);
                        binding.remote_session_id = None;
                        binding.warm_owner = None;
                    }
                }
                // Remember the engine the conversation last ran on before a picker switch so
                // legacy transcripts without `Send.engine` still emit a Handoff event.
                if session.previous_engine.is_none()
                    && let Some(prev) = &session.target
                {
                    session.previous_engine =
                        Some(crate::chat::configured_engine_label(prev, state.state()));
                }
                session.target = Some(target);
                session.updated_at = crate::broker::now();
                save(&transaction, &session)?;
            }
            transaction.commit()?;
            Ok::<_, Error>((session, agent_changed))
        })
        .await
    }

    pub(crate) async fn set_chat_view(
        &self,
        id: &SessionId,
        view: SessionView,
    ) -> Result<(Session, bool), String> {
        let state = self.owner.clone();
        let id = id.clone();
        self.call(move |db| {
            let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut session = load_session(&transaction, &state, &id)?;
            let changed = session.view != view;
            if changed {
                session.view = view;
                save(&transaction, &session)?;
            }
            transaction.commit()?;
            Ok::<_, Error>((session, changed))
        })
        .await
    }

    /// Share the same writer reservation as turn admission. A dead owner does not bar a move.
    /// Atomically bumps `acp_binding.generation` and clears `remote_session_id` + `warm_owner`.
    pub(crate) async fn set_chat_worktree(
        &self,
        id: &SessionId,
        worktree: PathBuf,
        repository: repository::Identity,
    ) -> Result<(Session, bool), String> {
        let state = self.owner.clone();
        let id = id.clone();
        self.call(move |db| {
            let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut session = load_session(&transaction, &state, &id)?;
            let next = NextWorkspace {
                path: worktree,
                repository,
            };
            let changed = if session.running {
                session.next_workspace = (session.worktree != next.path).then_some(next);
                false
            } else {
                session.next_workspace = None;
                session.use_workspace(next)
            };
            save(&transaction, &session)?;
            transaction.commit()?;
            Ok::<_, Error>((session, changed))
        })
        .await
    }

    /// Name a session, or with `None` give it back its own title. Its place in the list stays.
    pub(crate) async fn rename_chat(
        &self,
        id: &SessionId,
        name: Option<String>,
    ) -> Result<Session, String> {
        let state = self.owner.clone();
        let id = id.clone();
        self.call(move |db| {
            let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut session = load_session(&transaction, &state, &id)?;
            if session.name != name {
                session.name = name;
                save(&transaction, &session)?;
            }
            transaction.commit()?;
            Ok::<_, Error>(session)
        })
        .await
    }

    /// Put a session on `shelf`. Archiving is refused while a live turn owns the session, in
    /// the transaction that would admit one, so no turn starts on an archived session.
    pub(crate) async fn shelve_chat(
        &self,
        id: &SessionId,
        shelf: Shelf,
    ) -> Result<Session, String> {
        let state = self.owner.clone();
        let id = id.clone();
        self.call(move |db| {
            let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut session = load_session(&transaction, &state, &id)?;
            if shelf == Shelf::Archived && session.running {
                return Err(Error::Invalid(crate::chat::ARCHIVE_DURING_TURN.into()));
            }
            if session.shelf != shelf {
                session.shelf = shelf;
                save(&transaction, &session)?;
            }
            transaction.commit()?;
            Ok::<_, Error>(session)
        })
        .await
    }

    pub(crate) async fn mark_chat_seen(&self, id: &SessionId) -> Result<bool, String> {
        let state = self.owner.clone();
        let id = id.clone();
        self.call(move |db| {
            let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut session = load_session(&transaction, &state, &id)?;
            let changed = session.mark_seen();
            if changed {
                save(&transaction, &session)?;
            }
            transaction.commit()?;
            Ok::<_, Error>(changed)
        })
        .await
    }

    /// The saved target, without a checkout, liveness, or journal read.
    pub(crate) async fn chat_target(&self, id: &SessionId) -> Result<Option<ChatTarget>, String> {
        let id = id.clone();
        self.call(move |db| Ok::<_, Error>(saved_chat(db, &id)?.target))
            .await
    }

    /// Claim active turn ownership, cleaning up any stale open permissions from a dead owner
    /// in the same `IMMEDIATE` transaction.
    pub(crate) async fn claim_chat(
        &self,
        id: &SessionId,
        claimant: &Owner,
        // None means the Send supplied its own target. Otherwise require the saved target to
        // run on the agent for which the caller holds the updater exclusion guard.
        saved_agent: Option<Option<AgentId>>,
    ) -> Result<Session, String> {
        let state = self.owner.clone();
        let id = id.clone();
        let claimant = claimant.clone();
        self
            .call(move |db| {
                let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                if let Some(current) = owner(&transaction, &id)?
                    && current.live().map_err(Error::Invalid)?
                {
                    return Err(Error::Invalid(
                        "This Chat session already has an active turn.".into(),
                    ));
                }
                let mut session = load_session(&transaction, &state, &id)?;
                if session.shelf == Shelf::Archived {
                    return Err(Error::Invalid(crate::chat::ARCHIVED.into()));
                }
                if let Some(expected) = &saved_agent
                    && expected.as_ref() != session.target.as_ref().and_then(ChatTarget::agent_id)
                {
                    return Err(Error::Invalid("The Chat agent changed while Send was waiting. Send the message again.".into()));
                }
                cleanup_open_permissions(&transaction, &id, crate::broker::now())?;
                if let Some(workspace) = session.next_workspace.take() {
                    session.use_workspace(workspace);
                    save(&transaction, &session)?;
                }
                let pid = claimant.birth.pid.get();
                let start = i64::try_from(claimant.birth.start_time)
                    .map_err(|error| Error::Invalid(error.to_string()))?;
                transaction.execute(
                    "INSERT INTO chat_active_turns(session_id,owner_pid,owner_start_time,data) VALUES (?,?,?,?) \
                     ON CONFLICT(session_id) DO UPDATE SET owner_pid=excluded.owner_pid,owner_start_time=excluded.owner_start_time,data=excluded.data",
                    params![id, pid, start, serde_json::to_string(&claimant)?],
                )?;
                transaction.commit()?;
                Ok(session)
            })
            .await
    }

    /// `chat_active_turns.data` for the active owner token.
    pub(crate) async fn update_chat_turn_meta(
        &self,
        id: &SessionId,
        owner_token: &str,
        live_config_options: Vec<ConfigOption>,
    ) -> Result<(), String> {
        let id = id.clone();
        let owner_token = owner_token.to_owned();
        self.call(move |db| {
            let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if let Some(mut active) = owner(&transaction, &id)?
                && active.token == owner_token
            {
                if let Some(binding) = saved_chat(&transaction, &id)?.acp_binding {
                    update_agent_catalogue(&transaction, &binding.agent_id, &live_config_options)?;
                }
                active.live_config_options = live_config_options;
                transaction.execute(
                    "UPDATE chat_active_turns SET data=?1 WHERE session_id=?2",
                    params![serde_json::to_string(&active)?, id],
                )?;
            }
            transaction.commit()?;
            Ok::<_, Error>(())
        })
        .await
    }

    /// A Create needs only the newest saved choice: no journals, liveness or permissions.
    pub(crate) async fn last_target(&self, branch: Place) -> Result<Option<ChatTarget>, String> {
        self.call(move |db| {
            let mut statement =
                db.prepare("SELECT data FROM chat_sessions ORDER BY updated_at DESC, id DESC")?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let session = Session::from_storage_json(&row.get::<_, String>(0)?)?;
                if session.branch() == branch
                    && let Some(target) = session
                        .target
                        .filter(|target| !target.is_legacy_claude_agent())
                {
                    return Ok(Some(target));
                }
            }
            Ok::<_, Error>(None)
        })
        .await
    }

    pub(crate) async fn agent_catalogues(
        &self,
    ) -> Result<BTreeMap<AgentId, AgentAvailability>, String> {
        self.call(|db| {
            let mut statement = db.prepare("SELECT agent, data FROM chat_agent_catalogues")?;
            let mut rows = statement.query([])?;
            let mut result = BTreeMap::new();
            while let Some(row) = rows.next()? {
                let agent: String = row.get(0)?;
                let data: String = row.get(1)?;
                result.insert(
                    agent.parse().map_err(Error::Invalid)?,
                    serde_json::from_str(&data)?,
                );
            }
            Ok::<_, Error>(result)
        })
        .await
    }

    pub(crate) async fn save_agent_catalogue(
        &self,
        agent: AgentId,
        availability: AgentAvailability,
    ) -> Result<(), String> {
        self.call(move |db| save_agent_catalogue(db, &agent, &availability))
            .await
    }

    /// A live `session/new` knows the current model and option choices. Reuse previously
    /// probed effort detail for other choices when it came from the same launcher path.
    pub(crate) async fn record_opened_catalogue(
        &self,
        agent: AgentId,
        mut opened: AgentAvailability,
        options: Vec<ConfigOption>,
    ) -> Result<(), String> {
        self.call(move |db| {
            if let (
                AgentAvailability::Ready {
                    executable,
                    models,
                    version,
                    ..
                },
                Some(AgentAvailability::Ready {
                    executable: previous,
                    models: previous_models,
                    version: previous_version,
                    ..
                }),
            ) = (&mut opened, agent_catalogue(db, &agent)?)
                && *executable == previous
            {
                *models = previous_models;
                *version = previous_version;
            }
            opened.update_config(options);
            save_agent_catalogue(db, &agent, &opened)
        })
        .await
    }

    pub(crate) async fn direct_default(
        &self,
        backend: crate::config::DirectBackend,
    ) -> Result<Option<ChatTarget>, String> {
        let key = serde_json::to_string(&backend).map_err(|error| error.to_string())?;
        self.call(move |db| {
            let data: Option<String> = db
                .query_row(
                    "SELECT data FROM chat_direct_defaults WHERE backend=?1",
                    [key],
                    |row| row.get(0),
                )
                .optional()?;
            Ok::<_, Error>(data.as_deref().map(serde_json::from_str).transpose()?)
        })
        .await
    }

    pub(crate) async fn save_direct_default(&self, target: ChatTarget) -> Result<(), String> {
        let ChatTarget::Direct { backend, .. } = &target else {
            return Err("Only a direct target has a backend default.".into());
        };
        let key = serde_json::to_string(backend).map_err(|error| error.to_string())?;
        self.call(move |db| {
            db.execute(
                "INSERT INTO chat_direct_defaults(backend, data) VALUES(?1, ?2)
                        ON CONFLICT(backend) DO UPDATE SET data=excluded.data",
                params![key, serde_json::to_string(&target)?],
            )?;
            Ok::<_, Error>(())
        })
        .await
    }

    /// Keep what a session's agent reported about `remote`, while the session's binding still
    /// names that remote session of its target agent: the commands, the context usage and a
    /// title; options and modes go to the running turn's view of them, or else to the options
    /// kept between turns. `fresh` marks a remote session just started, whose usage starts over.
    /// A usage report also adds what it cost to the usage sums (CC-USAGE).
    /// Returns whether anything changed.
    pub(crate) async fn record_agent_state(
        &self,
        id: &SessionId,
        remote: &str,
        reported: SessionState,
        fresh: bool,
    ) -> Result<bool, String> {
        let id = id.clone();
        let remote = remote.to_owned();
        let day = super::usage::Day::today();
        self.call(move |db| {
            let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut session = saved_chat(&transaction, &id)?;
            let current = session.acp_binding.as_ref().is_some_and(|binding| {
                binding.remote_session_id.as_deref() == Some(remote.as_str())
                    && matches!(&session.target, Some(ChatTarget::Acp { agent, .. }) if agent == &binding.agent_id)
            });
            if !current {
                return Ok::<_, Error>(false);
            }
            if let (Some(options), Some(binding)) = (&reported.options, &session.acp_binding) {
                update_agent_catalogue(&transaction, &binding.agent_id, options)?;
            }
            let before = (session.agent_state.clone(), session.title.clone());
            if fresh {
                session.agent_state.usage = None;
                session.agent_state.counted = None;
            }
            if let Some(commands) = reported.commands.clone() {
                session.agent_state.commands = commands;
            }
            if let Some(usage) = reported.usage.clone() {
                count_usage(&transaction, &mut session, &usage, day)?;
                session.agent_state.usage = Some(usage);
            }
            if let Some(title) = &reported.title {
                session.title = title.chars().take(crate::chat::TITLE_CHARS).collect();
            }
            let mut changed = before != (session.agent_state.clone(), session.title.clone());
            match owner(&transaction, &id)? {
                Some(mut active) => {
                    if let Some(options) = reported.options_over(&active.live_config_options)
                        && options != active.live_config_options
                    {
                        active.live_config_options = options;
                        transaction.execute(
                            "UPDATE chat_active_turns SET data=?1 WHERE session_id=?2",
                            params![serde_json::to_string(&active)?, id],
                        )?;
                        changed = true;
                    }
                }
                None => {
                    if let Some(options) = reported.options_over(&session.cached_config_options)
                        && options != session.cached_config_options
                    {
                        session.cached_config_options = options;
                        changed = true;
                    }
                }
            }
            if changed {
                save(&transaction, &session)?;
            }
            transaction.commit()?;
            Ok(changed)
        })
        .await
    }

    /// Step 1 of Permission CAS: insert `PENDING` row in one `IMMEDIATE` transaction verifying
    /// `Owner.token == owner_token && !stop_requested` and open count `< MAX_PENDING_PERMISSIONS`.
    /// Returns `Ok(true)` if admitted, `Ok(false)` if rejected (caller immediately sends ACP `cancelled`).
    pub(crate) async fn insert_chat_permission(&self, perm: NewPermission) -> Result<bool, String> {
        self
            .call(move |db| {
                let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let Some(active) = owner(&transaction, &perm.session_id)? else {
                    return Ok::<_, Error>(false);
                };
                if active.token != perm.owner_token || active.stop_requested {
                    return Ok(false);
                }
                let open_count: i64 = transaction.query_row(
                    "SELECT COUNT(*) FROM chat_pending_permissions \
                     WHERE session_id=?1 AND status IN ('PENDING','SELECTED','DELIVERING')",
                    [&perm.session_id],
                    |row| row.get(0),
                )?;
                if open_count as usize >= MAX_PENDING_PERMISSIONS {
                    return Ok(false);
                }
                transaction.execute(
                    "INSERT INTO chat_pending_permissions(\
                        session_id, owner_token, permission_id, rpc_request_id, title, tool_kind, \
                        summary, detail, options_json, status, selected_option_id, created_at, resolved_at\
                    ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,'PENDING',NULL,?10,NULL)",
                    params![
                        perm.session_id,
                        perm.owner_token,
                        perm.permission_id,
                        perm.rpc_request_id,
                        perm.title,
                        perm.tool_kind.as_str(),
                        perm.summary,
                        perm.detail,
                        serde_json::to_string(&perm.options)?,
                        perm.created_at,
                    ],
                )?;
                transaction.commit()?;
                Ok(true)
            })
            .await
    }

    /// Settle the open permissions of the turn `owner_token` still owns (`PENDING`/`SELECTED` ->
    /// `CANCELLED`, `DELIVERING` -> `EXPIRED`) before it tells the agent they are cancelled: a
    /// concurrent [`Self::respond_chat_permission`] then finds no `PENDING` row to select.
    pub(crate) async fn cancel_open_chat_permissions(
        &self,
        session_id: &SessionId,
        owner_token: &str,
    ) -> Result<(), String> {
        let session_id = session_id.clone();
        let owner_token = owner_token.to_owned();
        self.call(move |db| {
            let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if owner(&transaction, &session_id)?.is_some_and(|active| active.token == owner_token) {
                cleanup_open_permissions(&transaction, &session_id, crate::broker::now())?;
            }
            transaction.commit()?;
            Ok::<_, Error>(())
        })
        .await
    }

    /// Step 2 of Permission CAS: user selects `option_id` (`PENDING -> SELECTED`), validating
    /// active owner token, `!stop_requested`, and membership in `options_json` in one `IMMEDIATE`
    /// transaction.
    pub(crate) async fn respond_chat_permission(
        &self,
        session_id: &SessionId,
        permission_id: &str,
        option_id: &str,
    ) -> Result<bool, String> {
        let session_id = session_id.clone();
        let permission_id = permission_id.to_owned();
        let option_id = option_id.to_owned();
        self
            .call(move |db| {
                let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let Some(active) = owner(&transaction, &session_id)? else {
                    return Err(Error::Invalid(
                        "No active Chat turn owns this permission request.".into(),
                    ));
                };
                if !active.live().map_err(Error::Invalid)? || active.stop_requested {
                    return Err(Error::Invalid(
                        "This Chat turn is stopping or no longer running.".into(),
                    ));
                }
                let options_json: Option<String> = transaction
                    .query_row(
                        "SELECT options_json FROM chat_pending_permissions \
                         WHERE session_id=?1 AND owner_token=?2 AND permission_id=?3 AND status='PENDING'",
                        params![session_id, active.token, permission_id],
                        |row| row.get(0),
                    )
                    .optional()?;
                let Some(options_json) = options_json else {
                    return Ok::<_, Error>(false);
                };
                let options: Vec<PermissionOption> = serde_json::from_str(&options_json)?;
                if !options.iter().any(|opt| opt.option_id == option_id) {
                    return Err(Error::Invalid(format!(
                        "Permission option {option_id:?} is not valid for this request."
                    )));
                }
                let updated = transaction.execute(
                    "UPDATE chat_pending_permissions SET status='SELECTED', selected_option_id=?1 \
                     WHERE session_id=?2 AND owner_token=?3 AND permission_id=?4 AND status='PENDING'",
                    params![option_id, session_id, active.token, permission_id],
                )?;
                transaction.commit()?;
                Ok(updated != 0)
            })
            .await
    }

    /// Whether a permission of the turn this owner runs still waits for the person's choice. A
    /// plain read without the write lock: a turn checks it before paying to revalidate its
    /// agent for the reply.
    pub(crate) async fn chat_permission_waits(
        &self,
        session_id: &SessionId,
        owner_token: &str,
        permission_id: &str,
    ) -> Result<bool, String> {
        let session_id = session_id.clone();
        let owner_token = owner_token.to_owned();
        let permission_id = permission_id.to_owned();
        Ok(read(self, move |db| {
            let status: Option<String> = db
                .query_row(
                    "SELECT status FROM chat_pending_permissions \
                     WHERE session_id=?1 AND owner_token=?2 AND permission_id=?3",
                    params![session_id, owner_token, permission_id],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(status.as_deref() == Some("PENDING"))
        })
        .await?
        .unwrap_or(false))
    }

    /// Deliver the person's choice to the agent: claim it (`SELECTED -> DELIVERING`) against the
    /// owner token and `stop_requested`, have `write` send `selected` with the chosen option, and
    /// record `DELIVERED` or `EXPIRED`, all in one `IMMEDIATE` transaction. The write lock is held
    /// while the reply goes out, so a Stop either committed before the claim, which then sees it
    /// and cancels, or waits until the delivery is recorded; never between the two.
    pub(crate) async fn deliver_chat_permission<W, F>(
        &self,
        session_id: &SessionId,
        owner_token: &str,
        permission_id: &str,
        write: W,
    ) -> Result<PermissionDelivery, String>
    where
        W: FnOnce(String) -> F,
        F: std::future::Future<Output = bool>,
    {
        let session_id = session_id.clone();
        let owner_token = owner_token.to_owned();
        let permission_id = permission_id.to_owned();
        let (claimed, claim) = tokio::sync::oneshot::channel::<String>();
        let (wrote, written) = std::sync::mpsc::channel::<bool>();
        let recorded = self.call(move |db| {
            let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let Some(active) = owner(&transaction, &session_id)? else {
                return Ok::<_, Error>(PermissionDelivery::Cancelled);
            };
            if active.token != owner_token || active.stop_requested {
                return Ok(PermissionDelivery::Cancelled);
            }
            let row: Option<(String, Option<String>)> = transaction
                .query_row(
                    "SELECT status, selected_option_id FROM chat_pending_permissions \
                     WHERE session_id=?1 AND owner_token=?2 AND permission_id=?3",
                    params![session_id, owner_token, permission_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let option_id = match row {
                Some((status, _)) if status == "PENDING" => return Ok(PermissionDelivery::StillPending),
                Some((status, Some(option_id))) if status == "SELECTED" => option_id,
                _ => return Ok(PermissionDelivery::Cancelled),
            };
            transaction.execute(
                "UPDATE chat_pending_permissions SET status='DELIVERING' \
                 WHERE session_id=?1 AND owner_token=?2 AND permission_id=?3 AND status='SELECTED'",
                params![session_id, owner_token, permission_id],
            )?;
            if claimed.send(option_id.clone()).is_err() {
                return Ok(PermissionDelivery::Cancelled);
            }
            // The write side answers within its own DELIVERY_WRITE_LIMIT, or by going away;
            // waiting on it here, not on a second clock, keeps the lock until the write ended.
            let delivered = written.recv().unwrap_or(false);
            transaction.execute(
                "UPDATE chat_pending_permissions SET status=?1, resolved_at=?2 \
                 WHERE session_id=?3 AND owner_token=?4 AND permission_id=?5 AND status='DELIVERING'",
                params![
                    if delivered { "DELIVERED" } else { "EXPIRED" },
                    crate::broker::now(),
                    session_id,
                    owner_token,
                    permission_id
                ],
            )?;
            transaction.commit()?;
            Ok(if delivered {
                PermissionDelivery::Delivered { option_id }
            } else {
                PermissionDelivery::Expired { option_id }
            })
        });
        let sent = async move {
            if let Ok(option_id) = claim.await {
                let delivered = tokio::time::timeout(DELIVERY_WRITE_LIMIT, write(option_id))
                    .await
                    .unwrap_or(false);
                let _ = wrote.send(delivered);
            }
        };
        let (recorded, ()) = tokio::join!(recorded, sent);
        recorded
    }

    /// Uniform SQLite Stop transaction used across ALL local and remote Stop paths:
    /// atomically commits `stop_requested = true` AND cancels all `PENDING`/`SELECTED` permission
    /// rows for the session in one `IMMEDIATE` transaction.
    pub(crate) async fn stop_chat(&self, id: &SessionId, expected: Owner) -> Result<bool, String> {
        let id = id.clone();
        self
            .call(move |db| {
                if !expected.live().map_err(Error::Invalid)? {
                    return Ok(false);
                }
                let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let updated = transaction.execute(
                    "UPDATE chat_active_turns SET data=json_set(data,'$.stop_requested',json('true')) \
                     WHERE session_id=?1 AND json_extract(data,'$.token')=?2",
                    params![id, expected.token],
                )?;
                if updated != 0 {
                    transaction.execute(
                        "UPDATE chat_pending_permissions SET status='CANCELLED', resolved_at=?1 \
                         WHERE session_id=?2 AND owner_token=?3 AND status IN ('PENDING','SELECTED','DELIVERING')",
                        params![crate::broker::now(), id, expected.token],
                    )?;
                }
                transaction.commit()?;
                Ok::<_, Error>(updated != 0)
            })
            .await
    }

    /// Stop by exact owner token (used by local `Chat::stop` / `Chat::close` before firing the
    /// in-memory cancellation token so delivery CAS always observes `stop_requested = true`).
    pub(crate) async fn stop_chat_by_token(
        &self,
        id: &SessionId,
        token: &str,
    ) -> Result<bool, String> {
        let id = id.clone();
        let token = token.to_owned();
        self
            .call(move |db| {
                let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let updated = transaction.execute(
                    "UPDATE chat_active_turns SET data=json_set(data,'$.stop_requested',json('true')) \
                     WHERE session_id=?1 AND json_extract(data,'$.token')=?2",
                    params![id, token],
                )?;
                if updated != 0 {
                    transaction.execute(
                        "UPDATE chat_pending_permissions SET status='CANCELLED', resolved_at=?1 \
                         WHERE session_id=?2 AND owner_token=?3 AND status IN ('PENDING','SELECTED','DELIVERING')",
                        params![crate::broker::now(), id, token],
                    )?;
                }
                transaction.commit()?;
                Ok::<_, Error>(updated != 0)
            })
            .await
    }

    pub(crate) async fn chat_stop_requested(
        &self,
        id: &SessionId,
        expected: &Owner,
    ) -> Result<bool, String> {
        let id = id.clone();
        let token = expected.token.clone();
        self.call(move |db| {
            Ok::<_, Error>(
                owner(db, &id)?
                    .is_some_and(|current| current.token == token && current.stop_requested),
            )
        })
        .await
    }

    /// Whether `expected` still owns the active turn for `id` and no Stop has been requested.
    pub(crate) async fn chat_turn_active(
        &self,
        id: &SessionId,
        expected: &Owner,
    ) -> Result<bool, String> {
        let id = id.clone();
        let token = expected.token.clone();
        self.call(move |db| {
            Ok::<_, Error>(
                owner(db, &id)?
                    .is_some_and(|current| current.token == token && !current.stop_requested),
            )
        })
        .await
    }

    /// An idle session can be prepared, but never claimed as a turn. Publish its binding only
    /// if no turn, target switch, or move superseded the startup snapshot.
    pub(crate) async fn save_prespawn(
        &self,
        id: &SessionId,
        expected_generation: Option<u64>,
        binding: AcpBinding,
        options: Vec<ConfigOption>,
    ) -> Result<bool, String> {
        let id = id.clone();
        self.call(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut session = saved_chat(&tx, &id)?;
            // An archived session's agent stays closed until a turn after unarchiving.
            if session.shelf == Shelf::Archived
                || session.outcome().is_some()
                || owner(&tx, &id)?.is_some()
                || session.acp_binding.as_ref().map(|b| b.generation) != expected_generation
                || session.worktree != binding.worktree
                || session.repository.as_ref() != Some(&binding.checkout)
                || !matches!(&session.target, Some(ChatTarget::Acp { agent, .. }) if *agent == binding.agent_id)
            {
                return Ok::<_, Error>(false);
            }
            session.acp_binding = Some(binding);
            session.cached_config_options = options;
            session.agent_state = Default::default();
            save(&tx, &session)?;
            tx.commit()?;
            Ok(true)
        }).await
    }

    /// Atomically update `acp_binding` with `generation` CAS (initializing if `expected_generation`
    /// is `None`, or checking `current.generation == expected_generation`).
    pub(crate) async fn save_acp_binding_cas(
        &self,
        id: &SessionId,
        expected_generation: Option<u64>,
        binding: AcpBinding,
    ) -> Result<bool, String> {
        let id = id.clone();
        self.call(move |db| {
            let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut current = saved_chat(&transaction, &id)?;
            let current_gen = current.acp_binding.as_ref().map(|b| b.generation);
            if current_gen != expected_generation {
                return Ok::<_, Error>(false);
            }
            current.acp_binding = Some(binding);
            save(&transaction, &current)?;
            transaction.commit()?;
            Ok(true)
        })
        .await
    }

    /// Bump `acp_binding.generation` and clear `remote_session_id` + `warm_owner` atomically
    /// (e.g. when refusing `session/load` for a dead/foreign `warm_owner` or digest mismatch).
    /// Take the binding for one turn: when its generation is still `expected`, advance it and
    /// return the new one, keeping its remote session and warm owner; `None` when it changed.
    pub(crate) async fn claim_acp_generation(
        &self,
        id: &SessionId,
        expected: u64,
    ) -> Result<Option<u64>, String> {
        let id = id.clone();
        self.call(move |db| {
            let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut current = saved_chat(&transaction, &id)?;
            let Some(binding) = current.acp_binding.as_mut() else {
                return Ok::<_, Error>(None);
            };
            if binding.generation != expected {
                return Ok(None);
            }
            binding.generation = expected.saturating_add(1);
            let claimed = binding.generation;
            save(&transaction, &current)?;
            transaction.commit()?;
            Ok(Some(claimed))
        })
        .await
    }

    /// The session's ACP binding as it is stored now.
    pub(crate) async fn acp_binding(&self, id: &SessionId) -> Result<Option<AcpBinding>, String> {
        let id = id.clone();
        self.call(move |db| Ok::<_, Error>(saved_chat(db, &id)?.acp_binding))
            .await
    }

    pub(crate) async fn bump_acp_generation(&self, id: &SessionId) -> Result<u64, String> {
        let id = id.clone();
        self.call(move |db| {
            let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut current = saved_chat(&transaction, &id)?;
            let next_gen = current
                .acp_binding
                .as_ref()
                .map_or(1, |b| b.generation.saturating_add(1));
            if let Some(binding) = current.acp_binding.as_mut() {
                binding.generation = next_gen;
                binding.remote_session_id = None;
                binding.warm_owner = None;
                save(&transaction, &current)?;
            }
            transaction.commit()?;
            Ok::<_, Error>(next_gen)
        })
        .await
    }

    /// Conditionally invalidate `session/load` eligibility (bump `generation` and clear
    /// `remote_session_id` + `warm_owner`) ONLY when `generation == expected_generation` and
    /// `warm_owner == Some(current_owner)`, so a stale non-quiescent eviction can never clobber a
    /// newer turn's binding (`C-ONE-TURN-OWNERSHIP`).
    pub(crate) async fn invalidate_acp_generation(
        &self,
        id: &SessionId,
        expected_generation: u64,
        current_owner: WarmOwner,
    ) -> Result<bool, String> {
        let id = id.clone();
        self.call(move |db| {
            let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut current = saved_chat(&transaction, &id)?;
            let mut invalidated = false;
            if let Some(binding) = current.acp_binding.as_mut()
                && binding.generation == expected_generation
                && binding.warm_owner == Some(current_owner)
            {
                binding.generation = binding.generation.saturating_add(1);
                binding.remote_session_id = None;
                binding.warm_owner = None;
                save(&transaction, &current)?;
                invalidated = true;
            }
            transaction.commit()?;
            Ok::<_, Error>(invalidated)
        })
        .await
    }

    /// Conditionally clear `warm_owner = None` only when `generation == expected_generation`
    /// and `warm_owner == current_owner`.
    pub(crate) async fn clear_acp_warm_owner(
        &self,
        id: &SessionId,
        expected_generation: u64,
        current_owner: WarmOwner,
    ) -> Result<bool, String> {
        let id = id.clone();
        self.call(move |db| {
            let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut current = saved_chat(&transaction, &id)?;
            let mut cleared = false;
            if let Some(binding) = current.acp_binding.as_mut()
                && binding.generation == expected_generation
                && binding.warm_owner == Some(current_owner)
            {
                binding.warm_owner = None;
                save(&transaction, &current)?;
                cleared = true;
            }
            transaction.commit()?;
            Ok::<_, Error>(cleared)
        })
        .await
    }

    /// Settle the turn, clean up remaining permissions (`PENDING`/`SELECTED` -> `CANCELLED`,
    /// `DELIVERING` -> `EXPIRED`), release active turn ownership, and optionally advance
    /// `acp_binding.settled_send` / `warm_owner` with `generation` CAS — all in one transaction.
    pub(crate) async fn finish_chat(
        &self,
        id: &SessionId,
        owner: &Owner,
        settled: Option<&Session>,
        settled_acp: Option<(u64, Option<usize>, Option<WarmOwner>)>,
    ) -> Result<bool, String> {
        let id = id.clone();
        let token = owner.token.clone();
        let settled = settled.cloned();
        self
            .call(move |db| {
                let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let released: Option<String> = transaction.query_row(
                    "DELETE FROM chat_active_turns WHERE session_id=?1 AND json_extract(data,'$.token')=?2 RETURNING data",
                    params![id, token],
                    |row| row.get(0),
                ).optional()?;
                if let Some(active) = &released {
                    cleanup_open_permissions(&transaction, &id, crate::broker::now())?;
                    if let Some(session) = settled {
                        let mut current = saved_chat(&transaction, &id)?;
                        current.settle_from(&session);
                        if session.outcome() == Some(crate::chat::Outcome::Completed) {
                            current.previous_engine = None;
                        }
                        if let Some((expected_gen, completed_send, warm_owner)) = settled_acp
                            && let Some(binding) = current.acp_binding.as_mut()
                            && binding.generation == expected_gen
                        {
                            if let Some(send) = completed_send {
                                binding.settled_send = binding.settled_send.max(send);
                            }
                            binding.warm_owner = warm_owner;
                            if matches!(&current.target, Some(ChatTarget::Acp { agent, .. }) if agent == &binding.agent_id)
                                && current.worktree == binding.worktree
                            {
                                let active: Owner = serde_json::from_str(active)?;
                                current.cached_config_options = active.live_config_options;
                            }
                        }
                        save(&transaction, &current)?;
                    }
                }
                transaction.commit()?;
                Ok::<_, Error>(released.is_some())
            })
            .await
    }
}

/// Count one usage report of `session`'s agent into the usage sums on `day`: the rise of its
/// running cost since the cost counted last, or a row without cost when it names none.
fn count_usage(
    db: &Connection,
    session: &mut Session,
    usage: &crate::acp::ContextUsage,
    day: super::usage::Day,
) -> Result<(), Error> {
    let Some(binding) = &session.acp_binding else {
        return Ok(());
    };
    let spent = usage
        .cost
        .as_ref()
        .map(|cost| super::usage::rise(session.agent_state.counted.as_ref(), cost));
    super::usage::record(
        db,
        &super::usage::Report {
            day,
            session: &session.id,
            agent: binding.agent_id.as_str(),
            project: &super::usage::Project::of(session)?,
            spent,
        },
    )?;
    if let Some(cost) = &usage.cost {
        session.agent_state.counted = Some(cost.clone());
    }
    Ok(())
}

fn saved_chat(db: &Connection, id: &SessionId) -> Result<Session, Error> {
    let data: String = db.query_row("SELECT data FROM chat_sessions WHERE id=?", [id], |row| {
        row.get(0)
    })?;
    Ok(Session::from_storage_json(&data)?)
}

fn save(db: &Connection, session: &Session) -> Result<(), Error> {
    db.execute(
        "UPDATE chat_sessions SET worktree=?, updated_at=?, data=? WHERE id=?",
        params![
            crate::platform::path_text(&session.worktree),
            session.updated_at,
            session.to_storage_json()?,
            session.id
        ],
    )?;
    Ok(())
}
