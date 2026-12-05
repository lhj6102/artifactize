//! Prepare the first ACP session without creating a turn or exercising its tools.

use std::sync::Arc;

use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::{ActiveTurns, Chat, ChatTarget, Shelf};
use crate::{
    acp::{
        AcpBinding, WarmOwner,
        engine::{new_remote_session, save_opened_catalogue},
        pool::{MAX_WARM_SESSIONS, PRESPAWN_IDLE_TTL, PreparedSession, WarmChild},
        transport::{redact_options, verify_launch},
    },
    plugins::{Skills, relay::Relays},
    types::SessionId,
};

pub(super) struct Warming {
    pub done: watch::Receiver<()>,
    pub cancel: CancellationToken,
}

/// Prevent a new Send or preparation until the caller has committed a session's closure.
#[must_use = "hold until the session mutation is committed"]
pub(super) struct ClosedAgent {
    active: Arc<ActiveTurns>,
    id: SessionId,
}

impl Drop for ClosedAgent {
    fn drop(&mut self) {
        self.active
            .state
            .lock()
            .expect("Chat active turns lock")
            .closing_agent
            .remove(&self.id);
    }
}

impl Chat {
    /// Join pending preparation and retire a parked agent through the same cleanup as idle
    /// expiry. Hold the returned guard through the caller's remove/archive transaction, so no
    /// new startup can publish an ACP binding to a session being closed.
    pub(super) async fn close_session_agent(&self, id: &SessionId) -> Result<ClosedAgent, String> {
        let (closed, done) = {
            let mut active = self.active.state.lock().expect("Chat active turns lock");
            if active.turns.contains_key(id) {
                return Err("Cannot close a Chat session during its turn.".into());
            }
            if !active.closing_agent.insert(id.clone()) {
                return Err("This Chat session is already closing its agent.".into());
            }
            let done = active.warming.get(id).map(|warming| {
                warming.cancel.cancel();
                warming.done.clone()
            });
            (
                ClosedAgent {
                    active: self.active.clone(),
                    id: id.clone(),
                },
                done,
            )
        };
        if let Some(mut done) = done {
            let _ = done.changed().await;
        }
        if let Some(child) = self.pool.take_any(id) {
            self.retire_warm(child).await;
        }
        Ok(closed)
    }

    /// Queue preparation without waiting for the executable or opening a Trust prompt.
    pub(crate) fn prespawn(&self, id: &SessionId) {
        let mut active = self.active.state.lock().expect("Chat active turns lock");
        if active.closed
            || active.turns.contains_key(id)
            || active.closing_agent.contains(id)
            || active.warming.contains_key(id)
            || active.warming.len() >= MAX_WARM_SESSIONS
            || self.pool.contains(id)
        {
            return;
        }
        let (ready, done) = watch::channel(());
        let cancel = self.shutdown.child_token();
        active.warming.insert(
            id.clone(),
            Warming {
                done,
                cancel: cancel.clone(),
            },
        );
        let chat = self.clone();
        let id = id.clone();
        self.work.spawn(async move {
            let _ = chat.open_first_acp_session(&id, &cancel).await;
            chat.active
                .state
                .lock()
                .expect("Chat active turns lock")
                .warming
                .remove(&id);
            drop(ready);
        });
    }

    async fn open_first_acp_session(
        &self,
        id: &SessionId,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let session = self.available(id).await?;
        // An archived session's agent stays closed; `save_prespawn` refuses it again in its
        // transaction, so an archive committed meanwhile wins.
        if session.shelf == Shelf::Archived {
            return Ok(());
        }
        let (Some(ChatTarget::Acp { agent, .. }), Some(checkout)) =
            (&session.target, &session.repository)
        else {
            return Ok(());
        };
        if session.activity.is_some()
            || session
                .acp_binding
                .as_ref()
                .is_some_and(|b| b.remote_session_id.is_some() && b.warm_owner.is_none())
        {
            return Ok(());
        }
        crate::workspace::check_state(&self.state, &session.worktree)?;
        let _access = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            access = self.agent_read(agent) => access,
        };
        let (state, worktree, agent) = (
            self.acp_state.clone(),
            session.worktree.clone(),
            agent.clone(),
        );
        let Ok(launch) = crate::task::blocking(move || {
            verify_launch(&state, &worktree, &agent).map_err(|error| error.to_string())
        })
        .await??
        else {
            return Ok(()); // Only Send can ask the person to trust a workspace.
        };
        let warm_owner = WarmOwner::current()?;
        let expected = session
            .acp_binding
            .as_ref()
            .map(|binding| binding.generation);
        let generation = expected.map_or(1, |generation| generation.saturating_add(1));
        let (definitions, session_mcp) =
            self.project_mcp(&session.worktree, Some(checkout)).await?;
        // Direct ACP descriptors have no turn-scoped relay gate. Defer opening these
        // sessions until Send, so focusing the composer cannot enable their tools.
        if session_mcp.has_servers() {
            return Ok(());
        }
        let turn = self.plugin_turn(&session.id, &session.worktree, 1, Default::default());
        let skills = Skills::new(&definitions);
        let relays = Relays::prepare(&turn, &definitions, &skills, cancel)?;
        let mut inventory = crate::inventory(&self.state);
        for secret in relays.secrets() {
            inventory.include(secret);
        }
        if cancel.is_cancelled() {
            return Ok(());
        }
        let mut child = WarmChild::spawn(
            id.clone(),
            &launch,
            generation,
            &session.worktree,
            (&inventory, self.owner()),
            session_mcp.clone(),
        )
        .await
        .map_err(|error| error.to_string())?;
        child.follow_state(&self.receipts, &self.changed);
        let opened = tokio::select! {
            biased;
            _ = cancel.cancelled() => None,
            opened = async {
                let capabilities = child.connection.initialize().await?.capabilities;
                let (servers, mcp) = session_mcp.for_agent(&relays.servers, capabilities.mcp);
                let opened = new_remote_session(&mut child.connection, &session.worktree, &servers).await?;
                Ok::<_, artifactize_acp::Problem>((opened, mcp))
            } => opened.ok(),
        };
        let Some((opened, mcp)) = opened else {
            child.terminate().await;
            return Ok(());
        };
        let remote = opened.session_id.clone();
        let redactor = launch.redactor(&inventory);
        let options = redact_options(&opened.config_options, &redactor);
        save_opened_catalogue(
            &self.receipts,
            &launch,
            &child.connection,
            &options,
            &redactor,
        )
        .await;
        child.prepared = Some(PreparedSession {
            opened,
            relays,
            plugins: definitions,
        });
        child.mark_quiescent(Some(remote.clone()));
        let binding = AcpBinding {
            agent_id: launch.agent().clone(),
            worktree: session.worktree,
            checkout: checkout.clone(),
            remote_session_id: Some(remote.clone()),
            pending_fork: None,
            generation,
            settled_send: 0,
            runtime_fingerprint: launch.runtime_fingerprint().to_owned(),
            warm_owner: Some(warm_owner),
            handoff_owed: false,
            mcp: Some(mcp),
        };
        if cancel.is_cancelled()
            || self
                .receipts
                .save_prespawn(id, expected, binding, options)
                .await
                != Ok(true)
        {
            child.terminate().await;
            return Ok(());
        }
        child.bind_state(&remote);
        let evicted = self.pool.park(child);
        if cancel.is_cancelled()
            && let Some(child) = self.pool.take_any(id)
        {
            self.retire_warm(child).await;
        }
        self.changed.notify_waiters();
        self.schedule_idle_reaper(PRESPAWN_IDLE_TTL);
        for child in evicted {
            self.retire_warm(child).await;
        }
        Ok(())
    }
}
