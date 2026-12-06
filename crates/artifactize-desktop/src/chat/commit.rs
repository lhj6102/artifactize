//! Commit with evidence (J-CHAT-COMMIT): asking a session's agent to commit, or to open a pull
//! request, with the branch's latest Run cited in the message: its ID, its verdict, how many of
//! its results were reused, and its Human sign-offs, by whom, or which still wait. The app runs
//! no Git for it. It sends one message over standard ACP only, as Send does (`session/prompt`),
//! with the Run attached as an embedded `resource` as a `@` mention attaches one
//! (J-CHAT-MENTION); each Git command the agent then runs asks on its own Permission card
//! (`session/request_permission`). The Run is read through the Verify library
//! (DS-VERIFY-BY-LIBRARY), and whether the checkout has a remote as its branch is read; the
//! Chat daemon learns of neither (CD-NO-ARTIFACTIZE).
use super::{ChatRunState, mention};
use crate::{App, Failure, browse::PathKey, ids::RunKey};
use artifactize_core::{repository, runs};
use serde::Serialize;
use specta::Type;

/// The most sign-offs of one kind the message lists by name; the rest it counts. A Run's
/// evidence stays a few lines at the end of a commit message, while the attached Run lists
/// every eval.
const MAX_LISTED: usize = 20;

/// How a person settled a Human sign-off the Run holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ChatSignoffVerdict {
    Green,
    Red,
}

/// A Human sign-off the Run holds: its eval, who submitted it when the Run says, and how.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatSignedOff {
    pub eval: String,
    pub reviewer: Option<String>,
    pub verdict: ChatSignoffVerdict,
}

/// The branch's latest Run as the message cites it.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatEvidence {
    pub id: RunKey,
    pub state: ChatRunState,
    /// How many evals the Run has, and how many of them reused a result.
    pub evals: u32,
    pub reused: u32,
    pub signed_off: Vec<ChatSignedOff>,
    /// The sign-offs that still wait for a person.
    pub waiting: Vec<String>,
}

/// What Commit with evidence offers for a checkout, read now.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatCommitOffer {
    /// The branch's latest Run; none when the branch has no Run yet.
    pub run: Option<ChatEvidence>,
    /// Why the evidence deserves a second look before going ahead: the Run is not GREEN, or
    /// there is none. A person may still go ahead.
    pub warning: Option<String>,
    /// The message that asks the agent to commit.
    pub commit: String,
    /// The message that asks it to open a pull request, offered only when the checkout has a
    /// remote to push to.
    pub pull_request: Option<String>,
}

/// A Run's state as the library names it: `GREEN`, `WAITING_HUMAN`, ….
fn word(state: runs::State) -> String {
    mention::state_word(state)
}

/// A settled sign-off as a person reads it: `release/signoff by bob (GREEN)`.
pub(super) fn signed_off_text(signoff: &runs::SignedOff) -> String {
    let verdict = match signoff.verdict {
        runs::SignoffVerdict::Green => "GREEN",
        runs::SignoffVerdict::Red => "RED",
    };
    match &signoff.reviewer {
        Some(reviewer) => format!("{} by {reviewer} ({verdict})", signoff.eval),
        None => format!("{} ({verdict})", signoff.eval),
    }
}

/// One Git trailer per item of `items`, within [`MAX_LISTED`], and how many more there are.
fn listed(key: &str, items: impl ExactSizeIterator<Item = String>) -> Vec<String> {
    let more = items.len().saturating_sub(MAX_LISTED);
    let mut lines: Vec<String> = items
        .take(MAX_LISTED)
        .map(|item| format!("{key}: {item}"))
        .collect();
    if more > 0 {
        lines.push(format!("{key}: {more} more"));
    }
    lines
}

/// The lines a commit message ends with, as Git trailers: the Run with its verdict, the
/// results it reused, each sign-off it holds by whom, and each that still waits.
fn trailers(evidence: Option<&runs::Evidence>) -> String {
    let Some(evidence) = evidence else {
        return "Artifactize-Run: none".to_owned();
    };
    let reference = &evidence.reference;
    let mut lines = vec![
        format!(
            "Artifactize-Run: {} ({})",
            reference.run,
            word(reference.state)
        ),
        format!(
            "Artifactize-Reused: {} of {} evals",
            evidence.reused, evidence.evals
        ),
    ];
    lines.extend(listed(
        "Artifactize-Signed-off",
        evidence.signed_off.iter().map(signed_off_text),
    ));
    lines.extend(listed(
        "Artifactize-Waiting",
        reference.waiting.iter().map(ToString::to_string),
    ));
    lines.join("\n")
}

/// What the message says the evidence is.
fn citing(evidence: Option<&runs::Evidence>) -> String {
    match evidence {
        Some(evidence) => format!(
            "citing the attached Artifactize Run {} as its evidence",
            evidence.reference.run
        ),
        None => "noting that no Artifactize Run has verified this branch yet".to_owned(),
    }
}

/// What every message ends with: Git stays the agent's, under its permissions, and sign-offs
/// stay people's.
const OWN_TOOLS: &str = "Run each Git command with your own tools, as you always do, so I can \
                         allow it. Leave Human sign-offs to people in Review: never submit one.";

/// The message asking the agent to commit.
fn commit_message(evidence: Option<&runs::Evidence>) -> String {
    format!(
        "Commit the changes in this checkout with Git, {}. Look at what changed, write a commit \
         message that says what it does, and end it with these lines as they are:\n\n{}\n\n\
         Do not push. {OWN_TOOLS}",
        citing(evidence),
        trailers(evidence),
    )
}

/// The message asking the agent to open a pull request.
fn pull_request_message(evidence: Option<&runs::Evidence>) -> String {
    format!(
        "Open a pull request for this branch, {}. Commit what is not committed yet, push the \
         branch to its remote, and open the pull request with the tool this repository uses for \
         it. End the commit message and the pull request's description with these lines as \
         they are:\n\n{}\n\n{OWN_TOOLS}",
        citing(evidence),
        trailers(evidence),
    )
}

/// Why the evidence deserves a second look: any Run that is not GREEN, or none.
fn warning(state: Option<runs::State>) -> Option<String> {
    match state {
        Some(runs::State::Green) => None,
        Some(state) if state.is_terminal() => {
            Some(format!("The branch's latest Run ended {}.", word(state)))
        }
        Some(_) => Some("The branch's latest Run has not ended yet.".to_owned()),
        None => Some("The branch has no Run yet.".to_owned()),
    }
}

fn offer(evidence: Option<&runs::Evidence>, remote: bool) -> ChatCommitOffer {
    ChatCommitOffer {
        run: evidence.map(|evidence| ChatEvidence {
            id: evidence.reference.run.clone().into(),
            state: evidence.reference.state.into(),
            evals: u32::try_from(evidence.evals).unwrap_or(u32::MAX),
            reused: u32::try_from(evidence.reused).unwrap_or(u32::MAX),
            signed_off: evidence
                .signed_off
                .iter()
                .map(|signoff| ChatSignedOff {
                    eval: signoff.eval.to_string(),
                    reviewer: signoff.reviewer.as_ref().map(ToString::to_string),
                    verdict: match signoff.verdict {
                        runs::SignoffVerdict::Green => ChatSignoffVerdict::Green,
                        runs::SignoffVerdict::Red => ChatSignoffVerdict::Red,
                    },
                })
                .collect(),
            waiting: evidence
                .reference
                .waiting
                .iter()
                .map(ToString::to_string)
                .collect(),
        }),
        warning: warning(evidence.map(|evidence| evidence.reference.state)),
        commit: commit_message(evidence),
        pull_request: remote.then(|| pull_request_message(evidence)),
    }
}

/// What Commit with evidence offers for the checkout `worktree`: its latest Run read now
/// through the Verify library, and whether it has a remote for a pull request.
#[tauri::command]
#[specta::specta]
pub async fn chat_commit_offer(
    app: tauri::State<'_, App>,
    worktree: PathKey,
) -> Result<ChatCommitOffer, Failure> {
    let worktree = mention::checkout(&worktree.to_path())?;
    let state = &app.launch.state;
    let latest = runs::list(state, Some(&worktree), 1, 0)
        .await
        .map_err(Failure::Read)?;
    let evidence =
        match latest.first() {
            Some(run) => Some(runs::evidence(state, &run.id).await.map_err(|error| {
                Failure::Read(format!("Run {} cannot be read: {error}", run.id))
            })?),
            None => None,
        };
    let remote = crate::failure::joined(
        tokio::task::spawn_blocking(move || repository::has_remote(&worktree)).await,
    )?;
    Ok(offer(evidence.as_ref(), remote))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence(state: runs::State, signed_off: usize, waiting: &[&str]) -> runs::Evidence {
        runs::Evidence {
            reference: runs::Reference {
                run: "run-4FT2KQ".parse().unwrap(),
                state,
                failed: Vec::new(),
                waiting: waiting.iter().map(|eval| eval.parse().unwrap()).collect(),
            },
            evals: 40,
            reused: 12,
            signed_off: (0..signed_off)
                .map(|at| runs::SignedOff {
                    eval: format!("app{at}/signoff").parse().unwrap(),
                    reviewer: Some("bob".parse().unwrap()),
                    verdict: runs::SignoffVerdict::Green,
                })
                .collect(),
        }
    }

    #[test]
    fn the_message_ends_with_the_run_its_reuse_and_its_sign_offs_as_trailers() {
        let mut cited = evidence(runs::State::Yellow, 1, &["web/signoff"]);
        cited.signed_off.push(runs::SignedOff {
            eval: "docs/signoff".parse().unwrap(),
            reviewer: None,
            verdict: runs::SignoffVerdict::Red,
        });
        assert_eq!(
            trailers(Some(&cited)),
            "Artifactize-Run: run-4FT2KQ (YELLOW)\n\
             Artifactize-Reused: 12 of 40 evals\n\
             Artifactize-Signed-off: app0/signoff by bob (GREEN)\n\
             Artifactize-Signed-off: docs/signoff (RED)\n\
             Artifactize-Waiting: web/signoff"
        );
        let commit = commit_message(Some(&cited));
        assert!(commit.starts_with(
            "Commit the changes in this checkout with Git, citing the attached Artifactize Run \
             run-4FT2KQ as its evidence."
        ));
        assert!(commit.contains(&format!("as they are:\n\n{}\n\n", trailers(Some(&cited)))));
        assert!(commit.contains("Do not push."));
        assert!(commit.ends_with("never submit one."));
    }

    #[test]
    fn a_long_list_of_sign_offs_is_counted_past_its_bound() {
        let cited = evidence(runs::State::Green, MAX_LISTED + 3, &[]);
        let lines = trailers(Some(&cited));
        let signed: Vec<_> = lines
            .lines()
            .filter(|line| line.starts_with("Artifactize-Signed-off: "))
            .collect();
        assert_eq!(signed.len(), MAX_LISTED + 1);
        assert_eq!(signed.last(), Some(&"Artifactize-Signed-off: 3 more"));
    }

    #[test]
    fn only_a_green_run_goes_without_a_warning() {
        assert_eq!(warning(Some(runs::State::Green)), None);
        for (state, said) in [
            (runs::State::Red, "The branch's latest Run ended RED."),
            (runs::State::Yellow, "The branch's latest Run ended YELLOW."),
            (runs::State::Error, "The branch's latest Run ended ERROR."),
            (
                runs::State::WaitingHuman,
                "The branch's latest Run has not ended yet.",
            ),
            (
                runs::State::Running,
                "The branch's latest Run has not ended yet.",
            ),
        ] {
            assert_eq!(warning(Some(state)).as_deref(), Some(said), "{state:?}");
        }
        assert_eq!(warning(None).as_deref(), Some("The branch has no Run yet."));
    }

    #[test]
    fn a_pull_request_is_offered_only_with_a_remote() {
        let cited = evidence(runs::State::Green, 1, &[]);
        assert_eq!(offer(Some(&cited), false).pull_request, None);
        let offered = offer(Some(&cited), true);
        let asked = offered.pull_request.unwrap();
        assert!(asked.starts_with("Open a pull request for this branch, citing the attached"));
        assert!(asked.contains("push the branch to its remote"));
        assert!(asked.contains("Artifactize-Signed-off: app0/signoff by bob (GREEN)"));
        assert!(offered.warning.is_none());
        let run = offered.run.unwrap();
        assert_eq!((run.evals, run.reused), (40, 12));
        assert_eq!(
            run.signed_off,
            [ChatSignedOff {
                eval: "app0/signoff".into(),
                reviewer: Some("bob".into()),
                verdict: ChatSignoffVerdict::Green,
            }]
        );
    }

    #[test]
    fn a_branch_without_a_run_says_so_in_the_message() {
        let offered = offer(None, false);
        assert!(offered.run.is_none());
        assert_eq!(
            offered.warning.as_deref(),
            Some("The branch has no Run yet.")
        );
        assert!(
            offered
                .commit
                .contains("noting that no Artifactize Run has verified this branch yet")
        );
        assert!(offered.commit.contains("\n\nArtifactize-Run: none\n\n"));
    }
}
