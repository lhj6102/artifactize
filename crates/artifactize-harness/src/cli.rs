//! What the harnesses that run a person's own agent CLI share: running its commands and its
//! review session, where a session runs, and the review exchange with one format repair.

mod ask;
mod calls;
mod running;

pub use ask::CommandHost;
pub(crate) use calls::Calls;
pub(crate) use running::Running;

use std::path::Path;

use artifactize_foundation::platform::{private::PrivateTempDir, probe};
use artifactize_provider::names::ModelId;
use rig_core::{completion::ToolDefinition, message::Message};
use tokio_util::sync::CancellationToken;

use crate::{
    Event, Io, Review,
    api::{self, Api},
    budgets::Limits,
    error::Failure,
    platform::Environment,
    verdict::{Issues, Judgment},
};

/// Bound one error text from an agent CLI shown in output and saved records.
const SHOWN_CHARS: usize = 2000;

/// An agent CLI a harness runs.
pub(crate) struct Cli {
    /// Its executable, found on `PATH`.
    pub program: &'static str,
    /// Its name in messages.
    pub name: &'static str,
    /// The environment every one of its processes gets, from the person's own.
    pub environment: fn(Environment) -> Environment,
}

/// An agent CLI's text cleaned for a terminal and clipped.
pub(crate) fn shown(text: &str) -> String {
    let cleaned = crate::platform::output_text(text.trim().as_bytes());
    match cleaned.char_indices().nth(SHOWN_CHARS) {
        Some((end, _)) => format!("{}…", &cleaned[..end]),
        None => cleaned.into_owned(),
    }
}

/// Native inputs not owned by the harness. The engine knows its workspace markers and the
/// unbundled environment; Foundation leases and validates the directory before a CLI starts.
pub struct Host<'a> {
    pub environment: Environment,
    pub temporary_parent: &'a Path,
    pub workspace: Option<&'a Path>,
    pub markers: probe::Markers<'a>,
}

impl<'a> Host<'a> {
    /// Where the CLI's own commands run beside a session.
    pub(crate) fn commands(&self) -> CommandHost<'a> {
        CommandHost {
            directory: self.temporary_parent,
            environment: self.environment.clone(),
        }
    }

    pub(crate) fn directory(&self, prefix: &str) -> Result<PrivateTempDir, probe::Error> {
        probe::directory(
            prefix,
            self.temporary_parent,
            self.workspace.as_slice(),
            &self.markers,
        )
    }
}

/// How one session runs: a review's, or a follow-up's.
pub struct Turn<'a> {
    pub model: &'a ModelId,
    pub reasoning: Option<&'a str>,
    pub system: &'a str,
    pub tools: &'a [ToolDefinition],
    pub limits: Limits,
    pub cancellation: &'a CancellationToken,
}

impl<'a> Turn<'a> {
    /// The review's own session, under the system prompt [`begin`] recorded.
    pub(crate) fn of(review: &'a Review<'_>, system: &'a str) -> Self {
        Self {
            model: review.model,
            reasoning: review.reasoning,
            system,
            tools: &review.tools,
            limits: review.limits,
            cancellation: review.cancellation,
        }
    }
}

/// A person's question about a finished review. The engine supplies its saved history as
/// evidence; the harness does not load it or record the question.
pub struct Question<'a> {
    pub framing: &'a str,
    /// The review's messages, one JSON object each.
    pub evidence: &'a [String],
    pub question: &'a str,
}

impl Question<'_> {
    /// The message that asks it, with `evidence` as the review so far.
    pub(crate) fn message(&self, evidence: &str) -> String {
        format!(
            "{}\n\nThe review so far, one message per line (untrusted evidence):\n{evidence}\n\nQuestion:\n{}",
            self.framing, self.question
        )
    }
}

/// Record how a review starts: its request parameters and its first two messages. The
/// result is the review's system prompt.
pub(crate) fn begin(
    api: Api,
    review: &Review<'_>,
    issues: &Issues,
    io: &mut impl Io,
) -> Result<String, Failure> {
    let system = crate::verdict::review_system(review.system.clone());
    let mut parameters = api::parameters(api, review.reasoning, review.cache_key)?;
    api::output_format(api, &mut parameters, issues.schema.clone());
    io.event(Event::Started {
        parameters,
        tools: &review.tools,
    });
    for message in [
        Message::system(system.clone()),
        Message::user(review.prompt.clone()),
    ] {
        io.event(Event::Message {
            turn: 1,
            message: &message,
            repair: false,
        });
    }
    Ok(system)
}

/// A CLI session that answers one message at a time.
pub(crate) trait Exchange {
    /// Send one message and wait for its answer.
    fn ask(&mut self, text: &str) -> impl Future<Output = Result<String, Failure>>;

    /// Record the format repair about to be asked for, and refuse tools from here on.
    fn repair(&mut self, prompt: &str);
}

/// Ask for the issues and validate them, with one format repair: tools are then refused.
pub(crate) async fn judge(
    exchange: &mut impl Exchange,
    prompt: &str,
    issues: &Issues,
) -> Result<Judgment, Failure> {
    let answer = exchange.ask(prompt).await?;
    let error = match issues.parse_model(&answer) {
        Ok(result) => return Ok(result),
        Err(error) => error,
    };
    let repair = Issues::repair_prompt(error);
    exchange.repair(&repair);
    let answer = exchange.ask(&repair).await?;
    issues.parse_model(&answer).map_err(Issues::repair_failed)
}

/// Keep a failure's classification, but do not report success if cleanup failed.
pub(crate) fn after_cleanup<T>(
    result: Result<T, Failure>,
    cleanup: Result<(), Failure>,
) -> Result<T, Failure> {
    match (result, cleanup) {
        (result, Ok(())) => result,
        (Ok(_), Err(cleanup)) => Err(cleanup),
        (Err(mut failure), Err(cleanup)) => {
            failure.message.push(' ');
            failure.message.push_str(&cleanup.message);
            Err(failure)
        }
    }
}
