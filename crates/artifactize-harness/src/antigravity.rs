//! The `antigravity` backend, an experiment: the user's own Antigravity CLI (`agy`), signed
//! in with `agy login`, runs each review. artifactize starts it in headless stream-json mode
//! with an agent of its own, serves the eval's tools to it from its own process over
//! loopback HTTP, and reads the conversation back. It never reads the CLI's login or changes
//! its settings.
//!
//! `agy` ends some broken reviews with a verdict that looks valid: when the tools never
//! connected, when it cut the middle out of a tool result, or when it summarized the
//! conversation. The harness prevents what it can ([`parts`]) and fails the review for the
//! rest ([`conversation`]).

pub mod auth;
mod command;
mod conversation;
mod names;
mod parts;
mod server;
mod transcript;
mod wire;

use std::time::Duration;

use artifactize_provider::{json_lines, llm::models::ListedModel, names::ModelId};

pub use crate::cli::{Host, Question, Turn};
use crate::{
    Io, Review,
    api::Api,
    cli::{self, CommandHost, Exchange, Running, judge},
    error::{Code, Failure},
    verdict::{Issues, Judgment},
};
pub use command::PROGRAM;
use command::{CLI, Launch};
use conversation::Conversation;
pub use parts::with_continue as offered;
use server::Server;

/// The version the limits this harness works around were measured with; they are not
/// documented, so an older CLI is not assumed to have the same ones.
pub const MINIMUM_VERSION: semver::Version = semver::Version::new(1, 6, 2);

const MISSING: &str =
    "The Antigravity CLI (`agy`) is not on PATH; install it and sign in with `agy login`.";

/// The CLI exits on its own once its input closes after an answer; past this it is stopped.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// The CLI names its conversation within a second or two of starting.
const IDENTIFY_GRACE: Duration = Duration::from_secs(5);

/// Another `agy` may hold the conversation store for a moment; ask this often to delete.
const DELETE_ATTEMPTS: usize = 3;
/// Wait this long between those.
const DELETE_PAUSE: Duration = Duration::from_millis(500);

/// Run the supplied eval in a new isolated Antigravity conversation.
pub async fn review(
    review: Review<'_>,
    host: Host<'_>,
    io: &mut impl Io,
) -> Result<Judgment, Failure> {
    let issues = Issues::new(review.red_at);
    // The conversation is saved with every tool the model gets, so with the parts tool too.
    let review = Review {
        tools: parts::with_continue(&review.tools),
        ..review
    };
    let system = cli::begin(Api::Antigravity, &review, &issues, io)?;
    let turn = Turn::of(&review, &system);
    let mut session = Session::open(&turn, &host, Some(&issues.schema), io).await?;
    let result = judge(&mut session.conversation, &review.prompt, &issues).await;
    session.close(&host, result).await
}

/// Answer a question about a finished review in a new isolated conversation.
pub async fn converse(
    turn: Turn<'_>,
    question: &Question<'_>,
    host: Host<'_>,
    io: &mut impl Io,
) -> Result<String, Failure> {
    let tools = parts::with_continue(turn.tools);
    let turn = Turn {
        tools: &tools,
        ..turn
    };
    let mut session = Session::open(&turn, &host, None, io).await?;
    let message = session.conversation.question(question);
    let answer = session.conversation.ask(&message).await;
    session.close(&host, answer).await
}

struct Session<'a, I> {
    conversation: Conversation<'a, I, tokio::process::ChildStdout, tokio::process::ChildStdin>,
    running: Running,
}

impl<'a, I: Io> Session<'a, I> {
    async fn open(
        turn: &'a Turn<'a>,
        host: &Host<'_>,
        schema: Option<&serde_json::Value>,
        io: &'a mut I,
    ) -> Result<Self, Failure> {
        let isolated = |error: &dyn std::fmt::Display| {
            Failure::new(
                Code::AgentError,
                format!("Cannot prepare the isolated directory for the antigravity eval: {error}."),
            )
        };
        tokio::select! {
            biased;
            _ = turn.cancellation.cancelled() => return Err(Failure::cancelled()),
            _ = tokio::time::sleep_until(turn.limits.deadline) => return Err(Failure::timeout()),
            checked = check_version(host.commands()) => checked?,
        }
        let server = Server::start(turn.tools).await?;
        let directory = host
            .directory("artifactize-antigravity-")
            .map_err(|error| isolated(&error))?;
        let launch = Launch {
            model: turn.model.as_str(),
            effort: turn.reasoning,
            schema,
        };
        command::write_agent(directory.path(), turn.system, &server, schema)
            .map_err(|error| isolated(&error))?;
        let (stdout, stdin, running) = Running::start(
            &CLI,
            launch.args(),
            directory,
            host.environment.clone(),
            MISSING,
        )
        .await?;
        let channel = json_lines::Channel::of(CLI.name, stdout, stdin);
        Ok(Self {
            conversation: Conversation::new(turn, schema.is_some(), server, channel, io),
            running,
        })
    }

    /// Stop the CLI, at once after a failure, then delete the conversation it saved.
    async fn close<T>(self, host: &Host<'_>, result: Result<T, Failure>) -> Result<T, Failure> {
        let Self {
            mut conversation,
            running,
        } = self;
        // Without its ID, the conversation could not be deleted. Past the wait there is none
        // to name.
        let _ = tokio::time::timeout(IDENTIFY_GRACE, conversation.identify()).await;
        let grace = if result.is_ok() {
            STOP_GRACE
        } else {
            Duration::ZERO
        };
        let (channel, id, mut record) = conversation.end();
        let (result, stopped) = match running.stop(channel, grace).await {
            Ok(stderr) => (
                result.map_err(|failure| wire::explained(failure, &stderr)),
                Ok(()),
            ),
            Err(cleanup) => (result, Err(cleanup)),
        };
        if let Err(failure) = &result {
            record.fail(failure);
        }
        let result = cli::after_cleanup(result, stopped);
        match id {
            Some(id) => {
                let deleted = delete(host, &id).await;
                if deleted.is_ok() {
                    transcript::remove(&host.environment, &id).await;
                }
                cli::after_cleanup(result, deleted)
            }
            None => result,
        }
    }
}

async fn check_version(host: CommandHost<'_>) -> Result<(), Failure> {
    match CLI.version(host).await {
        Ok(Some(version)) if version >= MINIMUM_VERSION => Ok(()),
        Ok(Some(version)) => Err(Failure::new(
            Code::AgentError,
            format!(
                "The Antigravity CLI {version} is older than {MINIMUM_VERSION}, which the antigravity backend needs; run `agy update`."
            ),
        )),
        Ok(None) => Err(Failure::new(Code::Authentication, MISSING)),
        Err(error) => Err(Failure::new(Code::AgentError, error)),
    }
}

/// Delete one conversation from the CLI's own store, by its ID.
async fn delete(host: &Host<'_>, id: &wire::ConversationId) -> Result<(), Failure> {
    let mut problem = String::new();
    for attempt in 0..DELETE_ATTEMPTS {
        if attempt > 0 {
            tokio::time::sleep(DELETE_PAUSE).await;
        }
        let args = ["conversations", "clean", "--yes", id.as_str()];
        problem = match CLI.ask(host.commands(), &args).await {
            Ok(Some(output)) if output.status.success() => return Ok(()),
            Ok(Some(output)) => {
                let said = CLI.said(
                    "could not delete it",
                    &output.stdout,
                    &output.stderr,
                    &output.status,
                );
                // A conversation that failed before its first step was never saved.
                if said.contains("not found") {
                    return Ok(());
                }
                said
            }
            Ok(None) => MISSING.into(),
            Err(error) => error,
        };
    }
    Err(Failure::new(
        Code::AgentError,
        format!(
            "The review's conversation {} is still in the Antigravity CLI's store; delete it with `agy conversations clean {}`. {problem}",
            id.as_str(),
            id.as_str()
        ),
    ))
}

/// The models the CLI offers. It lists one model per effort (`gemini-4-hydrogen-low`); these
/// are listed once, by the name `--model` takes beside `--effort`, with their efforts.
pub async fn models(host: CommandHost<'_>) -> Result<Vec<ListedModel>, String> {
    let output = CLI.ask(host, &["models"]).await?.ok_or(MISSING)?;
    if !output.status.success() {
        return Err(CLI.said(
            "could not list its models",
            &output.stdout,
            &output.stderr,
            &output.status,
        ));
    }
    Ok(listed(&crate::platform::output_text(&output.stdout)))
}

/// `agy models` prints one tab-separated slug and name per line, after a progress line.
fn listed(text: &str) -> Vec<ListedModel> {
    let mut models: Vec<(ModelId, String, Vec<String>)> = Vec::new();
    for (slug, name) in text.lines().filter_map(|line| line.split_once('\t')) {
        let (slug, name) = (slug.trim(), name.trim());
        let (base, name, effort) = by_effort(slug, name).unwrap_or((slug, name, None));
        let Ok(base) = base.parse::<ModelId>() else {
            continue;
        };
        let efforts = effort.map(str::to_owned);
        match models.iter_mut().find(|(listed, ..)| *listed == base) {
            Some((_, _, listed)) => listed.extend(efforts),
            None => models.push((base, name.to_owned(), efforts.into_iter().collect())),
        }
    }
    models
        .into_iter()
        .map(|(slug, name, efforts)| ListedModel::new(slug, name).with_efforts(efforts, None))
        .collect()
}

/// `gemini-4-hydrogen-low` and `Gemini Hydrogen (Low)` as the model and its effort.
fn by_effort<'a>(slug: &'a str, name: &'a str) -> Option<(&'a str, &'a str, Option<&'a str>)> {
    let (base, effort) = slug.rsplit_once('-')?;
    let (shown, label) = name.strip_suffix(')')?.rsplit_once(" (")?;
    label
        .eq_ignore_ascii_case(effort)
        .then_some((base, shown, Some(effort)))
}

#[cfg(test)]
mod tests;
