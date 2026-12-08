use std::{collections::BTreeSet, io::Write, path::Path};

use serde::Serialize;

use super::session::record;
use crate::{
    auth::remote::{self, TokenSource},
    store::history,
};

/// Bound retained local execution payloads per push batch while paging the whole key history.
const PAGE_ENTRIES: usize = 100;

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Push {
    pub dry_run: bool,
    /// Sent and created, or with `--dry-run` not yet in the store.
    pub pushed: usize,
    pub existing: usize,
    /// Kept local: Human sign-offs with a CI token, or records over their limit.
    pub skipped: usize,
}

/// Send the latest local GREEN/RED record of each key, never a mirror; records the store
/// already holds are no-ops. Unlike verify, this explicit command fails on any remote failure.
pub async fn push(
    state: Option<&Path>,
    repo: Option<&Path>,
    dry_run: bool,
) -> Result<Push, String> {
    push_with_clock(state, repo, dry_run, crate::types::Timestamp::now).await
}

/// Push results and use the supplied clock when recording a completed publication.
pub async fn push_with_clock(
    state: Option<&Path>,
    repo: Option<&Path>,
    dry_run: bool,
    clock: impl FnOnce() -> crate::types::Timestamp,
) -> Result<Push, String> {
    let remote = remote::remote(state, repo)?
        .ok_or("The remote review store is disabled by ARTIFACTIZE_REMOTE=off.")?;
    if remote.token_source() == TokenSource::None {
        return Err(
            "No remote token; run `artifactize remote login` or set ARTIFACTIZE_REMOTE_TOKEN."
                .into(),
        );
    }
    let identity = remote.whoami().await?;
    if !identity.can_publish() {
        return Err(format!(
            "Remote token {} lacks the publish scope.",
            identity.principal()
        ));
    }
    let team = remote.selected_team(&identity).ok_or(
        "No team in use. Create or join a team, or select one with `artifactize remote team use`.",
    )?;
    let state = crate::store::state_dir(state)?;
    let mut report = Push {
        dry_run,
        ..Push::default()
    };
    let mut after = None;
    loop {
        let page = history::local(&state, after.take(), PAGE_ENTRIES).await?;
        let Some((last_key, _)) = page.last() else {
            break;
        };
        after = Some(last_key.clone());
        let mut records = Vec::new();
        for (_, execution) in &page {
            match record(execution, &identity, remote.share) {
                Ok(record) => records.push(record),
                Err(reason) => {
                    report.skipped += 1;
                    let _ = writeln!(
                        std::io::stderr().lock(),
                        "Skipped {} ({}): {reason}.",
                        execution.key.as_deref().unwrap_or_default(),
                        execution.provenance.eval_id
                    );
                }
            }
        }
        let keys: Vec<_> = records.iter().map(|record| record.key.clone()).collect();
        let existing: BTreeSet<_> = remote
            .lookup(&team.id, &keys)
            .await?
            .into_iter()
            .filter_map(Result::ok)
            .filter(|entry| entry.validate().is_ok() && entry.published_at.is_some())
            .map(|entry| (entry.key, entry.execution_id))
            .collect();
        for record in records {
            if !existing.contains(&(record.key.clone(), record.execution_id.clone())) {
                if !dry_run {
                    remote.publish(&team.id, &record).await?;
                }
                report.pushed += 1;
            } else {
                report.existing += 1;
            }
        }
    }
    if !dry_run && report.pushed > 0 {
        super::pushed::record_at(&state, report.pushed, clock())?;
    }
    Ok(report)
}
