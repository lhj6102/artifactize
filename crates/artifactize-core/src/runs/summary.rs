//! The scheduler's action judgment, projected from saved Run and request state.
use super::{Activity, Context, State, observe};
use crate::{
    store::{Blocker, Run, RunView},
    types::{ArtifactName, EvalId, FailureCode, RequestId, RequestStatus, RunId},
};
use serde::Serialize;
use std::{collections::BTreeMap, time::Duration};
use tokio_util::sync::CancellationToken;

/// Leave room for the inline MCP reply under a host's 45-second deadline.
pub const INLINE_WAIT_SECONDS: u64 = 40;

/// Inline callers get a fresh snapshot at the deadline. A Task owns its observation
/// until action is needed or its connection or Task is cancelled.
pub enum ActionWaitBound {
    Inline,
    Task,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Settled,
    RequestFailed,
    NoMachineWork,
}

#[derive(Debug, Serialize)]
pub struct RunActionSummary {
    pub run: RunId,
    pub state: State,
    pub action: Option<Action>,
    pub profile_variables: BTreeMap<String, Option<String>>,
    pub counts: BTreeMap<RequestStatus, u64>,
    pub requests_needing_action: Vec<ActionRequest>,
    pub waiting_signoffs: Vec<WaitingSignoff>,
    pub unmet_obligations: Vec<ArtifactName>,
}

#[derive(Debug, Serialize)]
pub struct ActionRequest {
    pub request: RequestId,
    pub eval: EvalId,
    #[serde(flatten)]
    pub status: ActionStatus,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ActionStatus {
    Red,
    Error {
        code: Option<FailureCode>,
    },
    Blocked {
        blocked_by: Vec<Blocker>,
        reason: Option<String>,
    },
}

#[derive(Debug, Serialize)]
pub struct WaitingSignoff {
    pub request: RequestId,
    pub eval: EvalId,
    pub status: SignoffStatus,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SignoffStatus {
    WaitingHuman,
    Deferred,
}

fn failed(status: RequestStatus, code: Option<FailureCode>) -> bool {
    status == RequestStatus::Red
        || (status == RequestStatus::Error && code != Some(FailureCode::Superseded))
}

fn action(
    state: State,
    control: Option<&super::Control>,
    counts: &BTreeMap<RequestStatus, u64>,
    failed: bool,
) -> Option<Action> {
    if state.is_terminal() {
        Some(Action::Settled)
    } else if failed {
        Some(Action::RequestFailed)
    } else if state == State::WaitingHuman
        && control
            .is_some_and(|control| control.activity == Activity::Waiting && control.only_signoffs)
        && !counts.contains_key(&RequestStatus::Running)
    {
        Some(Action::NoMachineWork)
    } else {
        None
    }
}

impl From<&RunView> for RunActionSummary {
    fn from(view: &RunView) -> Self {
        let Run {
            id,
            control,
            definitions,
            validation,
            ..
        } = &view.run;
        let mut counts = BTreeMap::new();
        let mut requests_needing_action = Vec::new();
        let mut waiting_signoffs = Vec::new();
        for request in &view.requests {
            let status = request.status();
            *counts.entry(status).or_insert(0) += 1;
            let code = request.error_code();
            let action_status = match status {
                RequestStatus::Red => ActionStatus::Red,
                RequestStatus::Error if failed(status, code) => ActionStatus::Error { code },
                RequestStatus::Blocked => ActionStatus::Blocked {
                    blocked_by: request.blocked_by.clone(),
                    reason: request.blocked_reason.clone(),
                },
                RequestStatus::WaitingHuman | RequestStatus::Deferred => {
                    waiting_signoffs.push(WaitingSignoff {
                        request: request.id.clone(),
                        eval: request.eval_id.clone(),
                        status: if status == RequestStatus::Deferred {
                            SignoffStatus::Deferred
                        } else {
                            SignoffStatus::WaitingHuman
                        },
                    });
                    continue;
                }
                _ => continue,
            };
            requests_needing_action.push(ActionRequest {
                request: request.id.clone(),
                eval: request.eval_id.clone(),
                status: action_status,
            });
        }
        let state = observe::state_for(
            view.run.status(),
            control.as_ref(),
            &observe::counts(counts.iter().map(|(&status, &count)| (status, count))),
        );
        let failed = requests_needing_action.iter().any(|request| {
            matches!(
                request.status,
                ActionStatus::Red | ActionStatus::Error { .. }
            )
        });
        Self {
            run: id.clone(),
            state,
            action: action(state, control.as_ref(), &counts, failed),
            profile_variables: definitions.environment(),
            counts,
            requests_needing_action,
            waiting_signoffs,
            unmet_obligations: if state.is_terminal() {
                validation
                    .snapshot()
                    .and_then(|v| v.obligations.value())
                    .cloned()
                    .unwrap_or_default()
            } else {
                Vec::new()
            },
        }
    }
}

/// Read a Run's current action summary without waiting.
pub async fn summary(context: &Context, id: &RunId) -> Result<RunActionSummary, String> {
    Ok(RunActionSummary::from(&observe::view(context, id).await?))
}

/// Subscribe before reading. While active, check compact state; load the full summary only
/// for a candidate stop or at the deadline. The observer never cancels the Run.
pub async fn wait_for_action(
    context: &Context,
    id: &RunId,
    bound: ActionWaitBound,
    cancellation: CancellationToken,
) -> Result<RunActionSummary, String> {
    let duration = match bound {
        ActionWaitBound::Inline => Some(Duration::from_secs(INLINE_WAIT_SECONDS)),
        ActionWaitBound::Task => None,
    };
    let reached = observe::wait_until(
        context,
        id,
        duration,
        cancellation,
        action_snapshot,
        |snapshot, _| snapshot.is_some(),
    )
    .await?;
    match reached {
        Some(snapshot) => Ok(snapshot),
        None => summary(context, id).await,
    }
}

async fn action_snapshot(
    context: &Context,
    id: &RunId,
) -> Result<Option<RunActionSummary>, String> {
    let saved = observe::read(context, id, true).await?;
    let state = observe::state_for(
        saved.status,
        saved.control.as_ref(),
        &observe::counts(saved.counts.iter().map(|(&status, &count)| (status, count))),
    );
    let failed_request = saved.counts.contains_key(&RequestStatus::Red)
        || saved
            .error_codes
            .into_iter()
            .any(|code| failed(RequestStatus::Error, code));
    if action(state, saved.control.as_ref(), &saved.counts, failed_request).is_none() {
        return Ok(None);
    }
    // A sign-off might have been submitted between the compact check and this read.
    let snapshot = summary(context, id).await?;
    Ok(snapshot.action.is_some().then_some(snapshot))
}
