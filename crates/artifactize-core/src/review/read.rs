//! Resolve the exact review and the owner that receives Human actions.
use std::path::Path;

use crate::{
    inspect::RequestView,
    store::{self, Shown},
    types::RequestId,
};

use super::HumanClaim;

/// The exact request the person opened, the request that owns its live review, and the distinct
/// Runs currently waiting on that Human execution.
pub struct Review {
    pub exact: RequestView,
    pub owner: RequestView,
    pub waiting_runs: Vec<crate::types::RunId>,
}

/// Read an exact review receipt without loading the Run's definitions.
pub async fn request(state: &Path, id: &RequestId) -> Result<RequestView, String> {
    request_with(state, id, Shown::Requests).await
}

pub(super) async fn request_with(
    state: &Path,
    id: &RequestId,
    shown: Shown,
) -> Result<RequestView, String> {
    store::read_request_by_id(state, id, shown).await
}

pub async fn read(state: &Path, id: &RequestId) -> Result<Review, String> {
    resolve(state, request(state, id).await?).await
}

/// Resolve the owner of an exact receipt already returned by a review search.
pub async fn resolve(state: &Path, mut exact: RequestView) -> Result<Review, String> {
    let mut owner = store::read_review_owner(state, &exact).await?;
    // If a direct open hit a waiting follower whose recorded owner is already settled (pre-fix
    // inconsistent state), repair on demand and re-read so actions and tools see a live owner.
    if exact.request.status().is_human_wait()
        && exact.execution.as_ref().is_some_and(|execution| {
            execution.provenance.request_id != owner.request.id
                || execution.status() != crate::types::ExecutionStatus::WaitingHuman
        })
        && store::repair_orphaned_human_signoffs(state).await?
    {
        exact = request(state, &exact.request.id).await?;
        owner = store::read_review_owner(state, &exact).await?;
    }
    let waiting_runs = if owner.request.status().is_human_wait() {
        match &owner.request.execution_id {
            Some(execution_id) => {
                let mut runs = store::read_waiting_runs(state, execution_id).await?;
                if runs.is_empty() {
                    runs.push(owner.request.run_id.clone());
                }
                runs
            }
            None => vec![owner.request.run_id.clone()],
        }
    } else {
        Vec::new()
    };
    Ok(Review {
        exact,
        owner,
        waiting_runs,
    })
}

/// Test the exact acquisition, not just the reviewer name: a later claim by the same
/// person is not the claim this surface remembers taking.
pub async fn claim_is_current(state: &Path, claim: &HumanClaim) -> Result<bool, String> {
    Ok(
        store::read_optional_request(state, &claim.request_id, Shown::Requests)
            .await?
            .is_some_and(|view| view.claim.as_ref() == Some(claim)),
    )
}
