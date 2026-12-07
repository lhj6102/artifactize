//! Warm ACP child process pool (`C-ONE-TURN-OWNERSHIP`).
//!
//! Decouples long-lived ACP child process supervision (`process_cancel`) from individual turn
//! cancellation and timeouts (`turn_cancel`). Bounds Windows CWD lock lifetime with `IDLE_TTL`
//! (`P-FILES`) and caps concurrent warm children via LRU (`MAX_WARM_SESSIONS`).

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use super::{
    AcpBinding, AgentId, Inventory, Problem, WarmOwner,
    follow::Follower,
    transport::{AgentProcess, Connection, OpenedSession, VerifiedAcpLaunch},
};
use crate::children::Registration;
use crate::{store::Receipts, types::SessionId};
use tokio::sync::Notify;

/// Bound idle warm child lifetime so Windows CWD locks do not outlive inactive sessions (`P-FILES`).
pub const IDLE_TTL: Duration = Duration::from_secs(5 * 60);
/// Speculative children have not done any user work: release their resources and checkout
/// locks after a short typing window, sooner than children that have already served a prompt.
pub(crate) const PRESPAWN_IDLE_TTL: Duration = Duration::from_secs(60);
/// Maximum number of idle warm ACP children retained concurrently across sessions (LRU).
pub const MAX_WARM_SESSIONS: usize = 4;
/// One supervised ACP child process and its active JSON-RPC wire connection.
pub struct WarmChild {
    pub session_id: SessionId,
    pub agent_id: AgentId,
    pub generation: u64,
    pub executable_sha256: String,
    pub runtime_fingerprint: String,
    pub remote_session_id: Option<String>,
    pub connection: Connection,
    pub(crate) child: AgentProcess,
    last_used: Instant,
    quiescent: bool,
    follower: Option<Follower>,
    pub(crate) prepared: Option<PreparedSession>,
    pub(crate) mcp: crate::store::mcp::SessionMcp,
}

/// An opened session and the exact MCP routes it advertised, owned by the warm child until
/// its first prompt or cleanup. Routes have not been admitted to call tools yet.
pub(crate) struct PreparedSession {
    pub opened: OpenedSession,
    pub relays: crate::plugins::relay::Relays,
    pub plugins: Vec<artifactize_chat_client::settings::Plugin>,
}

impl WarmChild {
    /// Spawn a fresh supervised ACP child in `worktree` using an already-verified Workspace Trust
    /// proof (`VerifiedAcpLaunch`), with `process_cancel` decoupled from any turn timeout
    /// (`C-TRUST-BEFORE-WORKTREE`).
    pub(crate) async fn spawn(
        session_id: SessionId,
        launch: &VerifiedAcpLaunch,
        generation: u64,
        worktree: &Path,
        (managed, owner): (&Inventory, &artifactize_chat_client::platform::Owner),
        mcp: crate::store::mcp::SessionMcp,
    ) -> Result<Self, Problem> {
        let owner = owner.clone();
        let (connection, child) = launch
            .spawn_registered(worktree, managed, move |identity| {
                Registration::new(&owner, identity)
            })
            .await?;
        let executable_sha256 = launch.fingerprint().executable_sha256.clone();
        let runtime_fingerprint = launch.runtime_fingerprint().to_owned();
        Ok(Self {
            session_id,
            agent_id: launch.agent().clone(),
            generation,
            executable_sha256,
            runtime_fingerprint,
            remote_session_id: None,
            connection,
            child,
            last_used: Instant::now(),
            quiescent: false,
            follower: None,
            prepared: None,
            mcp,
        })
    }

    /// Keep the Chat session's agent state current from what this process reports, from now
    /// until it ends.
    pub(crate) fn follow_state(&mut self, receipts: &Receipts, changed: &Arc<Notify>) {
        if self.follower.is_none() {
            self.follower = Some(Follower::start(
                self.session_id.clone(),
                self.connection.follow_state(),
                receipts.clone(),
                changed.clone(),
            ));
        }
    }

    /// The remote session this process now works on for its Chat session.
    pub(crate) fn bind_state(&self, remote: &str) {
        if let Some(follower) = &self.follower {
            follower.bind(remote);
        }
    }

    pub fn mark_quiescent(&mut self, remote_session_id: Option<String>) {
        self.quiescent = true;
        self.remote_session_id = remote_session_id;
        self.last_used = Instant::now();
        self.connection.mark_quiescent();
    }

    fn expired(&self) -> bool {
        self.last_used.elapsed()
            >= if self.prepared.is_some() {
                PRESPAWN_IDLE_TTL
            } else {
                IDLE_TTL
            }
    }

    /// Only a settled turn, not an unused speculative session, is eligible for cold load.
    pub(crate) fn resumable(&self) -> bool {
        self.prepared.is_none() && self.connection.is_quiescent()
    }

    /// Terminate the process tree via `platform`/`process` (`P-ONE-LAYER`) and return captured stderr.
    pub async fn terminate(mut self) -> String {
        if (self.quiescent || self.prepared.is_some())
            && let Some(id) = self.remote_session_id.as_deref()
        {
            let _ = self.connection.session_close(id).await;
        }
        drop(self.connection);
        self.child.terminate().await
    }
}

/// Result of querying the warm pool for a session before starting a turn.
pub enum TakeOutcome {
    /// Path A candidate: quiescent warm child matching `generation`, `agent_id`,
    /// `executable_sha256` and `runtime_fingerprint`.
    Warm(Box<WarmChild>),
    /// A warm child existed but had to be retired (e.g. executable SHA-256 changed, generation
    /// bumped, or idle TTL expired). Caller should bump `generation` if digest mismatched.
    Retired {
        stale: Box<WarmChild>,
        digest_mismatch: bool,
    },
    /// No warm child held in this process for the session.
    Absent,
}

/// Process-local pool of idle warm ACP children.
#[derive(Default)]
pub struct Pool {
    entries: Mutex<BTreeMap<SessionId, WarmChild>>,
}

impl Pool {
    /// Check out a warm child for Path A reuse, validating quiescence, generation, agent ID,
    /// spawn-time `executable_sha256`, `runtime_fingerprint`, and `IDLE_TTL`.
    pub fn take_for_turn(
        &self,
        session_id: &SessionId,
        binding: Option<&AcpBinding>,
        owner: WarmOwner,
        agent_id: &AgentId,
        verified_sha256: &str,
        runtime_fingerprint: &str,
    ) -> TakeOutcome {
        let mut entries = self.entries.lock().expect("ACP warm pool lock");
        let Some(mut child) = entries.remove(session_id) else {
            return TakeOutcome::Absent;
        };
        let digest_mismatch = child.executable_sha256 != verified_sha256;
        let matches = child.quiescent
            && child.connection.is_quiescent()
            && !digest_mismatch
            && child.agent_id == *agent_id
            && child.runtime_fingerprint == runtime_fingerprint
            && !child.expired()
            && binding
                .is_some_and(|b| b.generation == child.generation && b.warm_owner == Some(owner));
        if matches {
            child.quiescent = false;
            child.last_used = Instant::now();
            TakeOutcome::Warm(Box::new(child))
        } else {
            TakeOutcome::Retired {
                stale: Box::new(child),
                digest_mismatch,
            }
        }
    }

    pub(crate) fn contains(&self, id: &SessionId) -> bool {
        self.entries
            .lock()
            .expect("ACP warm pool lock")
            .contains_key(id)
    }

    /// Park a quiescent warm child and return any LRU/expired victims that must be terminated
    /// and have their `warm_owner` cleared in SQLite.
    pub fn park(&self, mut child: WarmChild) -> Vec<WarmChild> {
        child.last_used = Instant::now();
        let mut entries = self.entries.lock().expect("ACP warm pool lock");
        let mut evicted = Vec::new();
        if let Some(previous) = entries.insert(child.session_id.clone(), child) {
            evicted.push(previous);
        }
        // Evict any TTL-expired entries first.
        let expired_ids: Vec<SessionId> = entries
            .iter()
            .filter(|(_, entry)| entry.expired())
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired_ids {
            if let Some(victim) = entries.remove(&id) {
                evicted.push(victim);
            }
        }
        // Enforce MAX_WARM_SESSIONS via LRU eviction.
        while entries.len() > MAX_WARM_SESSIONS {
            let Some(oldest_id) = entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            if let Some(victim) = entries.remove(&oldest_id) {
                evicted.push(victim);
            }
        }
        evicted
    }

    /// Evict a session's warm child unconditionally (on `set_worktree`, agent switch, etc.).
    pub fn take_any(&self, session_id: &SessionId) -> Option<WarmChild> {
        self.entries
            .lock()
            .expect("ACP warm pool lock")
            .remove(session_id)
    }

    /// Collect and remove all idle children past `IDLE_TTL`.
    pub fn take_expired(&self) -> Vec<WarmChild> {
        let mut entries = self.entries.lock().expect("ACP warm pool lock");
        let expired: Vec<SessionId> = entries
            .iter()
            .filter(|(_, entry)| entry.expired())
            .map(|(id, _)| id.clone())
            .collect();
        expired
            .into_iter()
            .filter_map(|id| entries.remove(&id))
            .collect()
    }

    /// Remove the parked children of a CLI before it updates.
    pub fn take_agent(&self, agent: &str) -> Vec<WarmChild> {
        let mut entries = self.entries.lock().expect("ACP warm pool lock");
        let ids: Vec<_> = entries
            .iter()
            .filter(|(_, child)| child.agent_id.as_str() == agent)
            .map(|(id, _)| id.clone())
            .collect();
        ids.into_iter()
            .filter_map(|id| entries.remove(&id))
            .collect()
    }

    /// Drain all warm children (called on `Chat::close()`).
    pub fn drain_all(&self) -> Vec<WarmChild> {
        let mut entries = self.entries.lock().expect("ACP warm pool lock");
        let ids: Vec<SessionId> = entries.keys().cloned().collect();
        ids.into_iter()
            .filter_map(|id| entries.remove(&id))
            .collect()
    }
}
