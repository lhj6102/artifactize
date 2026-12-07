//! Each updatable CLI admits concurrent readers and one exclusive updater.

use std::{collections::BTreeMap, path::Path, sync::Arc};
use tokio::sync::{OwnedRwLockReadGuard, RwLock};
use tokio_util::sync::CancellationToken;

use super::{AgentId, Chat, Mutex, acp, catalog};

#[derive(Default)]
pub(super) struct AgentAccess {
    // Only IDs from the static built-in catalog can create a lock.
    agents: Mutex<BTreeMap<&'static str, Arc<RwLock<()>>>>,
}

impl AgentAccess {
    fn for_agent(&self, agent: &AgentId) -> Option<Arc<RwLock<()>>> {
        let preset = catalog::preset_by_id(agent.as_str())?;
        preset.agent().update?;
        Some(
            self.agents
                .lock()
                .expect("Chat agent access lock")
                .entry(preset.id)
                .or_default()
                .clone(),
        )
    }
}

impl Chat {
    /// Keep an updater out while running a Chat turn or an isolated operation on this CLI.
    pub(crate) async fn agent_read(&self, agent: &AgentId) -> Option<OwnedRwLockReadGuard<()>> {
        Some(self.agent_access.for_agent(agent)?.read_owned().await)
    }

    pub(crate) async fn update_agent(
        &self,
        agent: &AgentId,
        repo: Option<&Path>,
        shutdown: &CancellationToken,
    ) -> Result<String, String> {
        let preset = catalog::preset_by_id(agent.as_str())
            .ok_or_else(|| format!("{agent} is not a built-in agent."))?;
        let access = self.agent_access.for_agent(agent).ok_or_else(|| {
            format!(
                "{} has no built-in update command. {}",
                preset.agent().name,
                preset.install_hint()
            )
        })?;
        // Tokio's FIFO lock does not admit a later reader ahead of a waiting update.
        let _write = tokio::select! {
            biased;
            _ = shutdown.cancelled() => return Err("Chat stopped before the agent could update.".into()),
            write = access.write() => write,
        };
        for child in self.pool.take_agent(preset.id) {
            // Idle children keep an image in use on Windows and must not be reused after an update.
            self.retire_warm(child).await;
        }
        acp::sign_in::update(
            agent,
            repo,
            &crate::inventory(&self.state),
            shutdown.clone(),
        )
        .await
    }
}

#[cfg(test)]
mod tests;
