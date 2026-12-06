//! What a Run gives as evidence when a commit or a pull request cites it: its reference, how
//! many of its results were reused from earlier executions, and each Human sign-off it holds
//! with who submitted it. Read by the Run's ID alone, as a reference is (LIB-RUN-REFERENCE); it
//! reads a snapshot and changes nothing.
use super::{Reference, reference};
use crate::{
    config::ProfileKind,
    store::{self, RequestView},
    types::{EvalId, RequestStatus, ReviewerId, RunId},
};
use serde::Serialize;
use std::path::Path;

/// How a person settled a Human sign-off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SignoffVerdict {
    Green,
    Red,
}

/// A Human sign-off a Run holds: its eval, who submitted it (absent on a record saved before
/// reviewers were kept) and how they settled it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SignedOff {
    pub eval: EvalId,
    pub reviewer: Option<ReviewerId>,
    pub verdict: SignoffVerdict,
}

/// A Run as evidence: its reference (the sign-offs still waiting among its evals), how many of
/// its evals it has and how many of them reused a result, and its settled Human sign-offs, in
/// the Run's order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Evidence {
    pub reference: Reference,
    pub evals: usize,
    pub reused: usize,
    pub signed_off: Vec<SignedOff>,
}

impl Evidence {
    fn of(reference: Reference, requests: &[RequestView]) -> Self {
        let signed_off = requests
            .iter()
            .filter(|view| view.request.profile.kind() == ProfileKind::Human)
            .filter_map(|view| {
                let verdict = match view.request.status() {
                    RequestStatus::Green => SignoffVerdict::Green,
                    RequestStatus::Red => SignoffVerdict::Red,
                    _ => return None,
                };
                // The execution keeps who submitted it, reused or not; a reused request keeps
                // its own copy.
                let reviewer = view
                    .execution
                    .as_ref()
                    .and_then(|execution| execution.reviewer.clone())
                    .or_else(|| view.request.reviewer.clone());
                Some(SignedOff {
                    eval: view.request.eval_id.clone(),
                    reviewer,
                    verdict,
                })
            })
            .collect();
        Self {
            reference,
            evals: requests.len(),
            reused: requests
                .iter()
                .filter(|view| crate::query::reused(&view.request))
                .count(),
            signed_off,
        }
    }
}

/// Read Run `id` of the state directory `state` as evidence, whichever surface started it.
pub async fn evidence(state: &Path, id: &RunId) -> Result<Evidence, String> {
    let (run, requests) = store::read_run_requests_by_id(state, id).await?;
    Ok(Evidence::of(reference::of(&run), &requests))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_request::request;
    use serde_json::json;

    fn human(eval: &str, status: &str, extra: serde_json::Value) -> RequestView {
        let mut fields = json!({"profile":{"kind":"human"},"requestedProfile":{"kind":"human"}});
        fields
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        request(eval, status, fields)
    }

    fn reused_from(run: &str) -> serde_json::Value {
        json!({
            "executionId":"execution-source-1",
            "provenance":{
                "repoPath":"source","runId":run,"requestId":format!("{run}-1"),"evalId":"app/check",
                "evalDefHash":"dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
                "completedAt":"2026-01-01T00:00:01Z"
            }
        })
    }

    fn reference() -> Reference {
        Reference {
            run: "run-1".parse().unwrap(),
            state: super::super::State::WaitingHuman,
            failed: Vec::new(),
            waiting: vec!["web/signoff".parse().unwrap()],
        }
    }

    #[test]
    fn a_run_counts_its_reused_results_and_names_who_signed_off() {
        let mut reused = reused_from("run-0");
        reused
            .as_object_mut()
            .unwrap()
            .insert("reviewer".into(), json!("bob"));
        let requests = [
            request("app/check", "GREEN", reused_from("run-0")),
            request("app/lint", "RED", json!({})),
            human("app/signoff", "GREEN", reused),
            human("docs/signoff", "RED", json!({})),
            human("web/signoff", "DEFERRED", json!({})),
        ];
        let evidence = Evidence::of(reference(), &requests);
        assert_eq!((evidence.evals, evidence.reused), (5, 2));
        assert_eq!(
            evidence.signed_off,
            [
                SignedOff {
                    eval: "app/signoff".parse().unwrap(),
                    reviewer: Some("bob".parse().unwrap()),
                    verdict: SignoffVerdict::Green,
                },
                SignedOff {
                    eval: "docs/signoff".parse().unwrap(),
                    reviewer: None,
                    verdict: SignoffVerdict::Red,
                },
            ]
        );
        // What still waits for a person is the reference's.
        assert_eq!(evidence.reference, reference());
    }

    #[test]
    fn a_result_that_ran_in_the_run_itself_is_not_reused() {
        let requests = [request("app/check", "GREEN", json!({}))];
        let evidence = Evidence::of(reference(), &requests);
        assert_eq!((evidence.evals, evidence.reused), (1, 0));
        assert!(evidence.signed_off.is_empty());
    }
}
