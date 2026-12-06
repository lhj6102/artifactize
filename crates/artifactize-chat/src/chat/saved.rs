//! Recent agent-owned sessions, mediated by the same catalog and trust as Chat turns.

use std::{
    collections::{BTreeMap, HashSet},
    time::Instant,
};

use artifactize_chat_client as client;
use futures_util::{StreamExt as _, stream};
use sha2::{Digest as _, Sha256};

use super::*;
use crate::{
    acp::{Problem, engine::record_replay, transport::ListedSession},
    children::Registration,
};

/// Do not drain a CLI's entire session history or start every CLI at once.
const RECENT_SESSIONS: usize = 50;
/// Limit subprocesses for a folder without one slow agent serializing every other agent.
const DISCOVERY_CONCURRENCY: usize = 4;
/// A server can page through nonmatching entries, but cannot keep a discovery request open forever.
const MAX_PAGES: usize = 4;
/// Reuse one worktree's discovered agent sessions briefly so concurrent opens and worktree
/// switches do not re-spawn every CLI back to back.
const AGENT_SESSIONS_TTL: Duration = Duration::from_secs(30);
/// Remember CLIs that do not advertise `session/list` + `session/load` for this long while their
/// runtime fingerprint stays unchanged, avoiding pointless ACP spawn-and-initialize probes.
const UNSUPPORTED_LISTING_TTL: Duration = Duration::from_secs(300);

#[derive(Clone)]
struct CachedAgentRecords {
    agent: AgentId,
    name: String,
    records: Vec<ListedSession>,
}

#[derive(Clone)]
struct CachedWorktreeListing {
    fetched_at: Instant,
    agents: Vec<CachedAgentRecords>,
    trust_required: Vec<client::settings::TrustRequirement>,
}

#[derive(Default)]
pub(crate) struct DiscoveryCache {
    worktree_locks: Mutex<BTreeMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>,
    worktrees: Mutex<BTreeMap<PathBuf, CachedWorktreeListing>>,
    unsupported_listing: Mutex<BTreeMap<(AgentId, String), Instant>>,
}

impl DiscoveryCache {
    fn worktree_lock(&self, worktree: &Path) -> Arc<tokio::sync::Mutex<()>> {
        self.worktree_locks
            .lock()
            .expect("discovery worktree lock")
            .entry(worktree.to_owned())
            .or_default()
            .clone()
    }

    fn cached_worktree(&self, worktree: &Path) -> Option<CachedWorktreeListing> {
        let mut cache = self.worktrees.lock().expect("discovery cache lock");
        let entry = cache.get(worktree)?;
        if entry.fetched_at.elapsed() < AGENT_SESSIONS_TTL {
            Some(entry.clone())
        } else {
            cache.remove(worktree);
            None
        }
    }

    fn store_worktree(&self, worktree: &Path, listing: CachedWorktreeListing) {
        self.worktrees
            .lock()
            .expect("discovery cache lock")
            .insert(worktree.to_owned(), listing);
    }

    fn find_record(
        &self,
        worktree: &Path,
        agent: &AgentId,
        imported_id: &SessionId,
    ) -> Option<ListedSession> {
        let cached = self.cached_worktree(worktree)?;
        cached
            .agents
            .into_iter()
            .filter(|entry| &entry.agent == agent)
            .flat_map(|entry| entry.records)
            .find(|record| import_id(worktree, agent, &record.id) == *imported_id)
    }

    fn is_unsupported_listing(&self, agent: &AgentId, runtime_fingerprint: &str) -> bool {
        let mut map = self
            .unsupported_listing
            .lock()
            .expect("unsupported listing cache lock");
        let key = (agent.clone(), runtime_fingerprint.to_owned());
        if let Some(at) = map.get(&key) {
            if at.elapsed() < UNSUPPORTED_LISTING_TTL {
                return true;
            }
            map.remove(&key);
        }
        false
    }

    fn mark_unsupported_listing(&self, agent: AgentId, runtime_fingerprint: String) {
        self.unsupported_listing
            .lock()
            .expect("unsupported listing cache lock")
            .insert((agent, runtime_fingerprint), Instant::now());
    }

    pub(crate) fn invalidate_all(&self) {
        self.worktrees.lock().expect("discovery cache lock").clear();
        self.unsupported_listing
            .lock()
            .expect("unsupported listing cache lock")
            .clear();
    }
}

impl Chat {
    pub(crate) async fn agent_sessions(
        &self,
        workspace: &Path,
    ) -> Result<client::AgentSessions, String> {
        let (worktree, _) = checkout_for(workspace, None).await?;
        crate::workspace::check_state(&self.state, &worktree)?;
        let worktree_lock = self.discovery.worktree_lock(&worktree);
        let _coalesced = worktree_lock.lock().await;
        let known = store::chat::list(&self.receipts, Some(&worktree)).await?;
        let owned = known
            .iter()
            .flat_map(|session| {
                let remote = session.acp_binding.as_ref().and_then(|binding| {
                    Some(import_id(
                        &worktree,
                        &binding.agent_id,
                        binding.remote_session_id.as_deref()?,
                    ))
                });
                [Some(session.id.clone()), remote].into_iter().flatten()
            })
            .collect::<HashSet<_>>();
        let cached = if let Some(hit) = self.discovery.cached_worktree(&worktree) {
            hit
        } else {
            let agents = catalog::list_catalog(self.acp_state(), None)?;
            let mut listings = stream::iter(agents.into_iter().map(|agent| {
                let worktree = &worktree;
                async move {
                    let _busy = self.agent_read(&agent.id).await;
                    match self.agent_launch(worktree, &agent.id).await {
                        Ok(launch) => {
                            let listing = self.list_agent(worktree, &launch).await;
                            Ok((agent.id, agent.name, listing.unwrap_or_default()))
                        }
                        Err(problem) => Err(problem),
                    }
                }
            }))
            .buffer_unordered(DISCOVERY_CONCURRENCY);
            let mut discovered_agents = Vec::new();
            let mut trust_required = Vec::new();
            while let Some(listing) = listings.next().await {
                match listing {
                    Ok((agent, name, records)) => {
                        discovered_agents.push(CachedAgentRecords {
                            agent,
                            name,
                            records,
                        });
                    }
                    Err(Problem::TrustRequired(requirement)) => {
                        trust_required.push(
                            serde_json::from_value(
                                serde_json::to_value(requirement)
                                    .map_err(|error| error.to_string())?,
                            )
                            .map_err(|error| error.to_string())?,
                        );
                    }
                    Err(_) => {}
                }
            }
            trust_required.sort_by(|a: &client::settings::TrustRequirement, b| {
                a.agent_name.cmp(&b.agent_name)
            });
            let fresh = CachedWorktreeListing {
                fetched_at: Instant::now(),
                agents: discovered_agents,
                trust_required,
            };
            self.discovery.store_worktree(&worktree, fresh.clone());
            fresh
        };
        let mut sessions = Vec::new();
        for entry in cached.agents {
            for record in entry.records {
                let id = import_id(&worktree, &entry.agent, &record.id);
                if !owned.contains(&id) {
                    sessions.push(client::AgentSession {
                        id: id.as_str().parse()?,
                        agent: entry.agent.as_str().parse()?,
                        title: title(&record, &entry.name),
                        agent_name: entry.name.clone(),
                        updated_at: record
                            .updated_at
                            .and_then(Timestamp::new)
                            .map(|time| time.to_string()),
                    });
                }
            }
        }
        sessions.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(client::AgentSessions {
            sessions,
            trust_required: cached.trust_required,
        })
    }

    async fn agent_launch(
        &self,
        worktree: &Path,
        agent: &AgentId,
    ) -> Result<VerifiedAcpLaunch, Problem> {
        let (state, worktree, agent) = (self.acp_state.clone(), worktree.to_owned(), agent.clone());
        crate::task::blocking(move || {
            verify_launch(&state, &worktree, &agent)
                .map_err(|error| Problem::Failed(error.to_string()))
        })
        .await
        .map_err(Problem::Failed)??
        .map_err(|required| Problem::TrustRequired(Box::new(required)))
    }

    async fn list_agent(
        &self,
        worktree: &Path,
        launch: &VerifiedAcpLaunch,
    ) -> Result<Vec<ListedSession>, Problem> {
        if self
            .discovery
            .is_unsupported_listing(launch.agent(), launch.runtime_fingerprint())
        {
            return Ok(Vec::new());
        }
        let owner = self.owner().clone();
        let (mut connection, child) = launch
            .spawn_registered(worktree, &crate::inventory(&self.state), move |identity| {
                Registration::new(&owner, identity)
            })
            .await?;
        let listed = async {
            let capabilities = connection.initialize().await?.capabilities;
            if !capabilities.list_sessions || !capabilities.load_session {
                self.discovery.mark_unsupported_listing(
                    launch.agent().clone(),
                    launch.runtime_fingerprint().to_owned(),
                );
                return Ok(Vec::new());
            }
            let mut cursor = None;
            let mut visited = HashSet::new();
            let mut found = Vec::new();
            let mut seen = HashSet::new();
            for _ in 0..MAX_PAGES {
                let page = connection.session_list(worktree, cursor.as_deref()).await?;
                found.extend(
                    page.sessions
                        .into_iter()
                        .filter(|entry| seen.insert(entry.id.clone()))
                        .take(RECENT_SESSIONS - found.len()),
                );
                cursor = page.next_cursor.filter(|next| visited.insert(next.clone()));
                if cursor.is_none() || found.len() == RECENT_SESSIONS {
                    break;
                }
            }
            Ok(found)
        }
        .await;
        drop(connection);
        let _ = child.terminate().await;
        listed
    }

    pub(crate) async fn open_agent_session(
        &self,
        workspace: &Path,
        agent: &AgentId,
        id: &SessionId,
    ) -> Result<Session, Problem> {
        let (worktree, checkout) = checkout_for(workspace, None)
            .await
            .map_err(Problem::Failed)?;
        crate::workspace::check_state(&self.state, &worktree).map_err(Problem::Failed)?;
        if !id.as_str().starts_with("agent-") {
            return Err(Problem::Failed(
                "Invalid agent conversation selection.".into(),
            ));
        }
        let _importing = self.importing.lock().await;
        let _busy = self.agent_read(agent).await;
        if let Some(existing) = store::chat::find(&self.receipts, id)
            .await
            .map_err(Problem::Failed)?
        {
            return Ok(existing);
        }
        let launch = self.agent_launch(&worktree, agent).await?;
        let record = match self.discovery.find_record(&worktree, agent, id) {
            Some(record) => record,
            None => self
                .list_agent(&worktree, &launch)
                .await?
                .into_iter()
                .find(|record| import_id(&worktree, agent, &record.id) == *id)
                .ok_or_else(|| {
                    Problem::Failed(
                        "This conversation is no longer in the agent’s recent sessions.".into(),
                    )
                })?,
        };
        let (plugins, session_mcp) = self
            .project_mcp(&worktree, Some(&checkout))
            .await
            .map_err(Problem::Failed)?;
        let turn = self.plugin_turn(id, &worktree, 1, session_mcp.secrets());
        let skills = crate::plugins::Skills::new(&plugins);
        let relays =
            crate::plugins::relay::Relays::prepare(&turn, &plugins, &skills, &self.shutdown)
                .map_err(Problem::Failed)?;
        let mut inventory = crate::inventory(&self.state);
        inventory.merge(turn.mcp_secrets.clone());
        for secret in relays.secrets() {
            inventory.include(secret);
        }
        let owner = self.owner().clone();
        let (mut connection, child) = launch
            .spawn_registered(&worktree, &inventory, move |identity| {
                Registration::new(&owner, identity)
            })
            .await?;
        let replay = async {
            let capabilities = connection.initialize().await?.capabilities;
            if !capabilities.load_session {
                return Err(Problem::Failed(
                    "The agent no longer supports loading sessions.".into(),
                ));
            }
            let (servers, mcp) = session_mcp.for_agent(&relays.servers, capabilities.mcp);
            Ok((
                connection
                    .session_replay(&record.id, &worktree, &servers)
                    .await?,
                mcp,
            ))
        }
        .await;
        if let Ok((replay, _)) = &replay {
            let _ = connection.session_close(&replay.opened.session_id).await;
        }
        drop(connection);
        let _ = child.terminate().await;
        let (replay, mcp) = replay?;
        let remote_id = if replay.pending_fork.is_some() {
            record.id.clone()
        } else {
            replay.opened.session_id
        };
        let now = crate::broker::now();
        let target = ChatTarget::Acp {
            agent: agent.clone(),
            config: Vec::new(),
        };
        let name = configured_engine_label(&target, &self.state);
        let title = title(&record, launch.name());
        let (owner, key) = (self.owner().clone(), id.clone());
        let settled = crate::task::blocking(move || {
            // A daemon stopped before publishing a row can leave an unreachable replay file.
            agent::session::remove(&owner, &key)?;
            record_replay(&owner, &key, &name, replay.history, replay.truncated)
        })
        .await
        .map_err(Problem::Failed)?
        .map_err(Problem::Failed)?;
        let session = Session {
            id: id.clone(),
            title,
            name: None,
            shelf: Shelf::Listed,
            worktree: worktree.clone(),
            repository: Some(checkout.clone()),
            target: Some(target),
            view: SessionView::default(),
            created_at: now,
            updated_at: record.updated_at.and_then(Timestamp::new).unwrap_or(now),
            activity: (settled > 0).then_some(Activity {
                outcome: Outcome::Completed,
                unseen: false,
            }),
            moved_from: None,
            next_workspace: None,
            acp_binding: Some(AcpBinding {
                agent_id: agent.clone(),
                worktree,
                checkout,
                remote_session_id: Some(remote_id),
                pending_fork: replay.pending_fork,
                generation: 1,
                settled_send: settled,
                runtime_fingerprint: launch.runtime_fingerprint().into(),
                warm_owner: None,
                handoff_owed: false,
                mcp: Some(mcp),
            }),
            running: false,
            waiting_permission: false,
            live_config_options: Vec::new(),
            cached_config_options: replay.opened.config_options,
            agent_state: Default::default(),
            legacy_migration_notice: false,
            previous_engine: None,
            unavailable: None,
            side_of: None,
        };
        let session = crate::task::blocking(move || session.with_checkout())
            .await
            .map_err(Problem::Failed)?;
        if let Some(reason) = session.unavailable.as_ref() {
            return Err(Problem::Failed(reason.clone()));
        }
        self.receipts
            .create_chat(&session)
            .await
            .map_err(Problem::Failed)?;
        self.changed.notify_waiters();
        Ok(session)
    }
}

/// Keep the provider's opaque identifier inside the daemon and collapse duplicate imports.
fn import_id(worktree: &Path, agent: &AgentId, remote: &str) -> SessionId {
    let mut hash = Sha256::new();
    for part in [
        crate::platform::path_text(worktree).as_ref(),
        agent.as_str(),
        remote,
    ] {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    use std::fmt::Write as _;
    let mut id = String::from("agent-");
    for byte in hash.finalize() {
        write!(id, "{byte:02x}").expect("writing a String cannot fail");
    }
    id.parse().expect("SHA-256 is a valid Chat ID")
}

fn title(record: &ListedSession, agent_name: &str) -> String {
    record
        .title
        .as_deref()
        .and_then(|title| title.lines().map(str::trim).find(|line| !line.is_empty()))
        .map_or_else(
            || format!("{agent_name} conversation"),
            |title| title.chars().take(TITLE_CHARS).collect(),
        )
}
