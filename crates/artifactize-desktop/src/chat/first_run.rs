//! The first-run path (J-PROJECT-OPEN, J-CHAT-FIRST-RUN, J-CHAT-STARTERS): opening any folder
//! as a project, so Chat works in it before its first Run (ACP `session/new` takes its folder
//! as `cwd`); whether this machine has verified anything yet; and the starters an empty session
//! offers for its checkout's state, each one prompt. The Chat daemon keeps the opened folders;
//! declarations and Runs are read through the Verify library, never by the daemon.
use super::{ChatBranch, branch_key, unexpected};
use crate::{App, Failure, browse::PathKey, ids::RunKey};
use artifactize_chat_client::{Reply, Request};
use artifactize_core::{platform, runs, types::RunId};
use serde::Serialize;
use specta::Type;
use std::path::Path;

/// Where a project's Artifacts are declared, from its checkout's root.
const DECLARATIONS: &str = ".artifactize";
/// The newest Runs of a checkout looked through for the last one that ended: a few verifies in
/// a row may still be running.
const RECENT_RUNS: u32 = 5;
/// How Artifactize's tools name a Run in a link they read.
const RUN_LINK: &str = "artifactize:run/";

/// What an empty session offers to start with, by what it asks the agent to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ChatStarterKind {
    /// Verify the session's branch.
    Verify,
    /// Draft the project's first Artifact declarations.
    Declare,
    /// Fix what the branch's newest ended Run found.
    Fix,
}

/// One starter: its name, a line saying what it is about, and the one prompt it sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatStarter {
    pub kind: ChatStarterKind,
    pub title: String,
    pub detail: String,
    pub prompt: String,
    /// The Run a fix starter is about.
    pub run: Option<RunKey>,
}

/// How far this machine is on the first-run path, beyond its agents (J-ONBOARD reads those).
#[derive(Debug, Clone, Copy, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatFirstRun {
    /// A Run was started on this machine, whatever its outcome.
    pub verified: bool,
}

/// The starters for a checkout, what most needs doing first: fixing its newest ended Run while
/// that one is RED or ERROR; drafting declarations while it has none; verifying its branch
/// always.
fn starters(declared: bool, ended: Option<(&RunId, runs::State)>) -> Vec<ChatStarter> {
    let verify = ChatStarter {
        kind: ChatStarterKind::Verify,
        title: "Verify this branch".into(),
        detail: "Run its evals and say what fails or waits for a person.".into(),
        prompt: "Verify this branch with Artifactize, then tell me the verdict: what fails and what waits for a person.".into(),
        run: None,
    };
    let declare = (!declared).then(|| ChatStarter {
        kind: ChatStarterKind::Declare,
        title: "Draft Artifact declarations".into(),
        detail: "This project has no .artifactize/ folder yet.".into(),
        prompt: "This project has no Artifact declarations yet. Read the project, then draft its Artifacts and the evals that check each in .artifactize/, and explain each one before I verify.".into(),
        run: None,
    });
    let fix = ended.and_then(|(run, state)| {
        let word = match state {
            runs::State::Red => "RED",
            runs::State::Error => "ERROR",
            _ => return None,
        };
        Some(ChatStarter {
            kind: ChatStarterKind::Fix,
            title: "Fix the latest failing Run".into(),
            detail: format!("{run} ended {word}."),
            prompt: format!(
                "Run {run} of this branch ended {word}. Read it ({RUN_LINK}{run}), fix what it found, and verify again."
            ),
            run: Some(run.clone().into()),
        })
    });
    fix.into_iter().chain(declare).chain([verify]).collect()
}

/// The newest Run of `worktree` that has ended, with how it ended.
async fn ended_run(state: &Path, worktree: &Path) -> Option<(RunId, runs::State)> {
    for run in runs::list(state, Some(worktree), RECENT_RUNS, 0)
        .await
        .ok()?
    {
        let Ok(reference) = runs::reference(state, &run.id).await else {
            continue;
        };
        if reference.state.is_terminal() {
            return Some((reference.run, reference.state));
        }
    }
    None
}

/// Keep `folder`, a folder's full path, as a project of Chat's, and return the branch a new
/// Chat in it works on: the checkout it is in, or the folder itself outside Git.
#[tauri::command]
#[specta::specta]
pub async fn chat_open_project(
    app: tauri::State<'_, App>,
    folder: PathKey,
) -> Result<ChatBranch, Failure> {
    let folder = folder.to_path();
    if !artifactize_chat_client::platform::is_absolute(&folder) {
        return Err(Failure::Invalid(
            "Give the folder's full path, from the top of the disk.".into(),
        ));
    }
    match app
        .chat
        .call(Request::OpenProject { folder })
        .await
        .map_err(Failure::Action)?
    {
        Reply::Project(branch) => Ok(ChatBranch {
            key: branch_key(&branch.place),
            project: branch.project,
            name: branch.name,
            workspace: PathKey::new(&branch.workspace),
        }),
        _ => Err(Failure::Action(unexpected())),
    }
}

/// Whether this machine has started a Run yet: the first-run checklist's last step.
#[tauri::command]
#[specta::specta]
pub async fn chat_first_run(app: tauri::State<'_, App>) -> Result<ChatFirstRun, Failure> {
    let listed = runs::list(&app.launch.state, None, 1, 0)
        .await
        .map_err(Failure::Read)?;
    Ok(ChatFirstRun {
        verified: !listed.is_empty(),
    })
}

/// What an empty session in `worktree` offers to start with, read from the checkout now.
#[tauri::command]
#[specta::specta]
pub async fn chat_starters(
    app: tauri::State<'_, App>,
    worktree: PathKey,
) -> Result<Vec<ChatStarter>, Failure> {
    let worktree = worktree.to_path();
    let declared = platform::is_directory(&worktree.join(DECLARATIONS));
    let ended = ended_run(&app.launch.state, &worktree).await;
    Ok(starters(
        declared,
        ended.as_ref().map(|(run, state)| (run, *state)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(starters: &[ChatStarter]) -> Vec<ChatStarterKind> {
        starters.iter().map(|starter| starter.kind).collect()
    }

    #[test]
    fn a_declared_branch_without_a_failing_run_offers_only_to_verify() {
        let run: RunId = "run-4FT2KQ".parse().unwrap();
        for ended in [
            None,
            Some((&run, runs::State::Green)),
            Some((&run, runs::State::Yellow)),
        ] {
            assert_eq!(kinds(&starters(true, ended)), [ChatStarterKind::Verify]);
        }
    }

    #[test]
    fn a_project_without_declarations_offers_to_draft_them() {
        let offered = starters(false, None);
        assert_eq!(
            kinds(&offered),
            [ChatStarterKind::Declare, ChatStarterKind::Verify]
        );
        assert!(offered[0].prompt.contains(".artifactize/"));
    }

    #[test]
    fn a_red_or_error_run_is_offered_first_with_its_link() {
        let run: RunId = "run-4FT2KQ".parse().unwrap();
        for (state, word) in [(runs::State::Red, "RED"), (runs::State::Error, "ERROR")] {
            let offered = starters(true, Some((&run, state)));
            assert_eq!(
                kinds(&offered),
                [ChatStarterKind::Fix, ChatStarterKind::Verify]
            );
            let fix = &offered[0];
            assert_eq!(fix.detail, format!("run-4FT2KQ ended {word}."));
            assert!(fix.prompt.contains("artifactize:run/run-4FT2KQ"));
            assert_eq!(fix.run, Some(run.clone().into()));
        }
    }
}
