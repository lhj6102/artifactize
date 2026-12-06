//! Asking an agent to fix a failed scheduled Run (J-SET-SCHEDULE-RUNS): a new Chat session on
//! the schedule's branch, with the branch's default target, named for the Run, and one message
//! with the Run attached as a `@` mention attaches one (J-CHAT-MENTION). Standard ACP only: the daemon opens
//! the session (`session/new`) and sends the message (`session/prompt`) as for any message a
//! person sends, and knows nothing of schedules or Runs (CD-NO-ARTIFACTIZE). Human sign-offs stay
//! people's: the message says so, and the agent's MCP tools cannot submit one.
use super::{ChatAttachment, mention::ChatMention, session_id, session_reply};
use crate::{App, Failure, browse::BranchKey};
use artifactize_chat_client::{Reply, Request};
use artifactize_core::types::RunId;
use std::path::Path;

/// The session asked, by its key and its title.
pub struct Asked {
    pub session: artifactize_core::types::SessionId,
    pub title: String,
}

/// What the agent is asked, for Run `run` that ended `verdict`.
fn message(run: &RunId, verdict: &str) -> String {
    format!(
        "The scheduled verify of this branch ended {verdict} in Run {run}, attached. Read what \
         it found, fix it, and verify again. Leave Human sign-offs to people in Review: never \
         submit one."
    )
}

/// Open a session on `branch` in `workspace` and ask its agent to fix `run`. A session whose
/// agent this workspace has not trusted yet is removed again, and nothing is asked.
pub async fn ask(
    app: &App,
    workspace: &Path,
    branch: &BranchKey,
    run: &RunId,
    verdict: &str,
) -> Result<Asked, String> {
    let said = |failure: Failure| failure.to_string();
    let created = session_reply(
        app,
        Request::CreateDefault {
            workspace: workspace.to_owned(),
            branch: Some(super::chat_place(branch)),
        },
        Failure::Action,
    )
    .await
    .map_err(said)?;
    let id = session_id(created.id);
    let named = session_reply(
        app,
        Request::Rename {
            id: id.clone(),
            name: Some(format!("Fix {verdict} Run {run}")),
        },
        Failure::Action,
    )
    .await
    .map_err(said)?;
    let attached = vec![ChatAttachment::Mention {
        mention: ChatMention::Run {
            id: run.clone().into(),
        },
    }];
    let sent = match super::mention::contents(app, &id, attached).await {
        Ok(attachments) => {
            app.chat
                .call(Request::Send {
                    id: id.clone(),
                    text: message(run, verdict),
                    target: None,
                    attachments,
                })
                .await
        }
        Err(failure) => Err(failure.to_string()),
    };
    let refused = match sent {
        Ok(Reply::Accepted) => None,
        Ok(Reply::TrustRequired(_)) => Some(
            "The agent is not trusted in this workspace yet: send it a message there in Chat \
             once, then the schedule can ask it."
                .to_owned(),
        ),
        Ok(_) => Some(super::service::unexpected()),
        Err(error) => Some(error),
    };
    if let Some(reason) = refused {
        // An empty session would only stand in the way; the reason goes to the schedule.
        let _ = app.chat.call(Request::Remove { id }).await;
        return Err(reason);
    }
    Ok(Asked {
        session: named.id.into_inner(),
        title: named.title,
    })
}
