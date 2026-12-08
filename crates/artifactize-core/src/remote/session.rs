use std::{
    collections::HashMap,
    io::Write,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use tokio::sync::OnceCell;

use super::Record;
use crate::{
    auth::remote::{self, Failure, Identity, Remote, Scope, Share, TeamSummary, TokenSource},
    store::{Execution, Receipts, Request},
};

/// A key is looked up again at most once per second, however often verify polls,
/// so concurrent waiters cannot flood the optional remote store with duplicate lookups.
pub(crate) const REFRESH: Duration = Duration::from_secs(1);

/// One process's use of the remote review store.
///
/// Outages (network errors, timeouts, 5xx) fail open: one warning, then the process
/// continues without the remote. Every other failure is an error.
pub struct Session {
    remote: Remote,
    target: OnceCell<Option<Target>>,
    offline: AtomicBool,
    looked_up: Mutex<HashMap<crate::types::ReuseKey, Instant>>,
    diagnostic: Option<(std::path::PathBuf, crate::types::RunId)>,
}

struct Target {
    identity: Identity,
    team: TeamSummary,
}

impl Session {
    fn warn(&self, message: &str) {
        if let Some((state, run_id)) = &self.diagnostic {
            crate::process::append_worker_diagnostic(state, run_id, message);
        } else {
            let _ = writeln!(std::io::stderr().lock(), "{message}");
        }
    }

    /// Resolve the configuration offline; `None` when no remote is configured.
    pub fn open(state: Option<&Path>, repo: Option<&Path>) -> Result<Option<Arc<Self>>, String> {
        Self::open_with_env(state, repo, None)
    }

    pub(crate) fn open_with_env(
        state: Option<&Path>,
        repo: Option<&Path>,
        caller_env: Option<&std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>>,
    ) -> Result<Option<Arc<Self>>, String> {
        Self::open_inner(state, repo, caller_env, None)
    }

    pub(crate) fn open_for_run(
        state: &Path,
        repo: &Path,
        run_id: crate::types::RunId,
        caller_env: Option<&std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>>,
    ) -> Result<Option<Arc<Self>>, String> {
        Self::open_inner(
            Some(state),
            Some(repo),
            caller_env,
            Some((state.to_path_buf(), run_id)),
        )
    }

    fn open_inner(
        state: Option<&Path>,
        repo: Option<&Path>,
        caller_env: Option<&std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>>,
        diagnostic: Option<(std::path::PathBuf, crate::types::RunId)>,
    ) -> Result<Option<Arc<Self>>, String> {
        Ok(remote::remote_with_env(state, repo, caller_env)?
            .filter(|remote| remote.token_source() != TokenSource::None)
            .map(|remote| {
                Arc::new(Self {
                    remote,
                    target: OnceCell::new(),
                    offline: AtomicBool::new(false),
                    looked_up: Mutex::default(),
                    diagnostic,
                })
            }))
    }

    fn failed<T: Default>(&self, failure: Failure) -> Result<T, String> {
        if !matches!(
            failure,
            crate::auth::remote::Failure::Transport(_)
                | crate::auth::remote::Failure::ServerOutage(_)
        ) {
            return Err(failure.into());
        }
        if !self.offline.swap(true, Ordering::SeqCst) {
            self.warn(&format!(
                "{}; continuing without the remote review store.",
                failure.message().trim_end_matches('.')
            ));
        }
        Ok(T::default())
    }

    /// Resolve once to the user's selected team or the CI token's own team.
    async fn target(&self) -> Result<Option<&Target>, String> {
        if self.offline.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let target = self
            .target
            .get_or_try_init(|| async {
                match self.remote.whoami().await {
                    Ok(identity) => Ok(self
                        .remote
                        .selected_team(&identity)
                        .map(|team| Target { identity, team })),
                    Err(failure) => self.failed(failure),
                }
            })
            .await?;
        Ok(target.as_ref())
    }

    /// Read-only: the latest remote record of each key as a self-contained execution, not yet
    /// stored.
    pub async fn lookup(&self, keys: &[crate::types::ReuseKey]) -> Result<Vec<Execution>, String> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let Some(target) = self.target().await? else {
            return Ok(Vec::new());
        };
        if !target.identity.scopes().contains(&Scope::Read) {
            return Ok(Vec::new());
        }
        let entries = match self.remote.lookup(&target.team.id, keys).await {
            Ok(entries) => entries,
            Err(failure) => return self.failed(failure),
        };
        let mut executions = Vec::new();
        for entry in entries {
            // A record that does not validate is skipped; reviewing locally is always correct.
            let mirrored = entry.and_then(|record| {
                record.mirror_for_team(self.remote.url().as_str(), &target.team.id)
            });
            match mirrored {
                Ok(execution) => executions.push(execution),
                Err(error) => self.warn(&format!(
                    "Ignoring an invalid remote review record: {error}"
                )),
            }
        }
        Ok(executions)
    }

    /// Look up the store's latest record of each key and mirror it into the local history when
    /// it was published after the key's latest local record, so the normal reuse path takes the
    /// newer of the two. Each key is looked up at most once per second.
    pub async fn refresh(
        &self,
        receipts: &Receipts,
        keys: Vec<crate::types::ReuseKey>,
    ) -> Result<(), String> {
        let now = Instant::now();
        let keys: Vec<_> = {
            let mut looked_up = self.looked_up.lock().expect("lookup times");
            keys.into_iter()
                .filter(|key| {
                    let due = looked_up
                        .get(key)
                        .is_none_or(|at| now.duration_since(*at) >= REFRESH);
                    if due {
                        looked_up.insert(key.clone(), now);
                    }
                    due
                })
                .collect()
        };
        if keys.is_empty() || self.offline.load(Ordering::SeqCst) {
            return Ok(());
        }
        for execution in self.lookup(&keys).await? {
            receipts.mirror_execution(&execution).await?;
        }
        Ok(())
    }

    /// Publish a request's result when its own settle just appended it to the local history:
    /// a GREEN/RED with a key, forced or not, never a mirror or an error.
    pub async fn publish_request(
        &self,
        receipts: &Receipts,
        request: &Request,
    ) -> Result<(), String> {
        let (Some(_), Some(execution_id)) = (&request.key, &request.execution_id) else {
            return Ok(());
        };
        match receipts.published_execution(execution_id).await? {
            Some(execution) => self.publish(&execution).await,
            None => Ok(()),
        }
    }

    /// Publish a result whose local settle published its cache entry. Nothing is sent while
    /// the remote is unavailable or without the publish scope; Human results need a user.
    async fn publish(&self, execution: &Execution) -> Result<(), String> {
        let Some(target) = self.target().await? else {
            return Ok(());
        };
        if !target.identity.can_publish() {
            return Ok(());
        }
        let record = match record(execution, &target.identity, self.remote.share) {
            Ok(record) => record,
            Err(reason) => {
                self.warn(&format!("This result stays local: {reason}."));
                return Ok(());
            }
        };
        match self.remote.publish(&target.team.id, &record).await {
            Ok(()) => Ok(()),
            Err(failure) => self.failed(failure),
        }
    }
}

/// The record a publishing identity may send for a local result, or why it stays local.
pub(super) fn record(
    execution: &Execution,
    identity: &Identity,
    share: Share,
) -> Result<Record, String> {
    if matches!(
        execution.result(),
        Some(crate::store::ExecutionResult::Human { .. })
    ) && matches!(identity, Identity::Ci { .. })
    {
        return Err("CI tokens cannot publish Human sign-offs".into());
    }
    Record::new(execution, share == Share::Full)
}
