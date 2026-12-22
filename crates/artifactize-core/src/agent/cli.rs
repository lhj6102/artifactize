//! Reviews and follow-ups that an agent CLI runs: what it is told about where it runs, and the
//! saved review as the evidence of a follow-up, since no CLI session outlives its review.

use artifactize_harness::{antigravity, claude};
use rig_core::message::Message;
use tokio_util::sync::CancellationToken;

use super::{
    Continuation, FOLLOW_UP, ReviewSink, StartedFollowUp, definitions,
    error::{Code, Failure},
    follow_up_limits,
    session::{self, Recorder},
};
use crate::{
    config::{Eval, RepoConfig},
    llm::{self, cli::CliAgent},
};

/// What a CLI is told about where it runs, before artifactize's evaluator prompt.
pub(super) fn host_note(cli: CliAgent) -> &'static str {
    match cli {
        CliAgent::Claude => {
            "You are running inside artifactize as an Agent eval reviewer, not as a coding assistant. Your only tools are artifactize's Artifact tools (mcp__artifactize__*); there is no shell, file system or network access besides them.\n\n"
        }
        CliAgent::Antigravity => {
            "You are running inside artifactize as an Agent eval reviewer, not as a coding assistant. artifactize's Artifact tools (mcp_afzreview_*) are all you can read or run anything with; there is no shell, file system or network access besides them. A long tool result comes in parts, and its end says how many are left and which tool reads the next one. Read them all, in order, before you judge what they hold: an unread part may contain the issue.\n\n"
        }
    }
}

/// The CLI that ran the review a follow-up continues, if one did.
pub(super) fn continues(config: &RepoConfig, continuation: &Continuation<'_>) -> Option<CliAgent> {
    let backend = continuation.conversation.header().backend.as_ref()?;
    match llm::route(
        backend,
        Some(continuation.state),
        Some(&config.root),
        "for this Agent backend",
    ) {
        Ok(llm::Route::Cli(cli)) => Some(cli),
        _ => None,
    }
}

/// Answer a person's question about a review `cli` ran. The review's own session is gone, so
/// the new one starts with the saved conversation as evidence, then the question.
pub(super) async fn follow_up(
    cli: CliAgent,
    config: &RepoConfig,
    eval: &Eval,
    continuation: &Continuation<'_>,
    message: &str,
    recorder: &mut Recorder,
    cancellation: &CancellationToken,
) -> Result<StartedFollowUp, Failure> {
    let header = continuation.conversation.header();
    let model = header.model.as_ref().ok_or_else(|| {
        Failure::new(
            Code::AgentError,
            "The saved session does not name its backend and model.",
        )
    })?;
    let history = continuation
        .conversation
        .history()
        .map_err(|error| Failure::new(Code::AgentError, error))?;
    let system = history
        .iter()
        .find_map(|message| match message {
            Message::System { content } => Some(content.clone()),
            _ => None,
        })
        .unwrap_or_default();
    let evidence: Vec<String> = history
        .iter()
        .filter(|message| !matches!(message, Message::System { .. }))
        .map(|message| serde_json::to_string(message).expect("messages serialize as JSON"))
        .collect();
    let framing = format!(
        "{FOLLOW_UP}{}",
        match continuation.files_changed {
            Some(true) => {
                " The Artifact files changed since this review; read them again before relying on what you saw."
            }
            _ => "",
        }
    );
    let asked = Message::user(format!("{framing}\n\nQuestion:\n{message}"));
    let registry = crate::tools::Registry::new(config, &eval.id)?;
    let tools = registry.sessions(continuation.state, None, cancellation.clone());
    let registry = registry.with_sessions(&tools);
    let definitions = definitions(registry.list());
    let offered = match cli {
        CliAgent::Claude => definitions.clone(),
        CliAgent::Antigravity => antigravity::offered(&definitions),
    };
    let limits = follow_up_limits(continuation.conversation)?;
    recorder.event(session::Kind::Send(session::Send {
        text: Some(message.into()),
        framing: Some(framing.clone()),
        files_changed: continuation.files_changed,
        tools: Some(
            offered
                .iter()
                .map(|tool| tool.name.parse())
                .collect::<Result<_, String>>()?,
        ),
    }));
    recorder.event(session::Kind::Message(session::MessageEvent::new(
        1,
        asked,
        false,
        Vec::new(),
        Some(message.into()),
    )));
    let turn = claude::Turn {
        model,
        reasoning: header.reasoning.map(crate::config::Reasoning::as_str),
        system: &system,
        tools: &definitions,
        limits,
        cancellation,
    };
    let mut attempts = Vec::new();
    let mut sink = ReviewSink {
        registry: &registry,
        output: continuation.output,
        recorder,
        attempts: &mut attempts,
        header: None,
    };
    let temporary = crate::platform::temporary_directory();
    let host = llm::cli::host(&temporary, Some(&config.root));
    let question = claude::Question {
        framing: &framing,
        evidence: &evidence,
        question: message,
    };
    let answer = match cli {
        CliAgent::Claude => claude::converse(turn, &question, host, &mut sink).await,
        CliAgent::Antigravity => antigravity::converse(turn, &question, host, &mut sink).await,
    };
    let answer = tools
        .close()
        .await
        .map_err(|error| Failure::new(Code::AgentError, error))
        .and(answer);
    Ok(StartedFollowUp { answer, attempts })
}
