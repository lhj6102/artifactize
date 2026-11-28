//! Conversational turns reuse the Agent provider loop without the verdict schema or repair.
use std::{borrow::Cow, path::Path, time::Duration};

use artifactize_provider::llm::driver;
use rig_core::{completion::CompletionRequest, message::Message};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{
    Toolset, TurnHandler, check_deadline, definitions,
    error::{Code, Failure},
    session::Recorder,
};
use crate::{
    chat::{DirectSelection, tools::Tools},
    llm::{self, Client, Route},
    runs,
};

/// One turn may do several calls, but a stuck model or tool cannot run forever.
pub(crate) const TURN_TIMEOUT: Duration = Duration::from_secs(20 * 60);

pub(super) const SYSTEM: &str = "You are Artifactize Chat, working in the user's selected worktree. Use only the supplied tools to read or change files and run commands. Use the Verify tools to verify changes and observe the Run, and explain failures or waiting Human reviews. Run acceptance is not approval. Never claim a Human review or submit a verdict for a person.";

/// Transport input, separate from the user message and recorded transcript.
pub(crate) struct Prompt {
    history: Vec<Message>,
    text: String,
    pub(super) system: Cow<'static, str>,
}

impl Prompt {
    pub(crate) fn new(
        history: Vec<Message>,
        text: String,
        moved_from: Option<&Path>,
        worktree: &Path,
    ) -> Self {
        let system = match moved_from {
            Some(from) => {
                let from = crate::platform::path_text(from);
                let to = crate::platform::path_text(worktree);
                Cow::Owned(format!(
                    "{SYSTEM}\n\nThis Chat session moved from {from:?} to {to:?}. Tools now use the new worktree."
                ))
            }
            None => Cow::Borrowed(SYSTEM),
        };
        Self {
            history,
            text,
            system,
        }
    }
}

pub(crate) async fn turn(
    selection: &DirectSelection,
    context: &runs::Context,
    tools: &Tools<'_>,
    prompt: Prompt,
    recorder: &mut Recorder,
    cancellation: &CancellationToken,
) -> Result<String, Failure> {
    let deadline = Instant::now() + TURN_TIMEOUT;
    check_deadline(cancellation.is_cancelled(), deadline, Instant::now())?;
    let backend = crate::config::Backend::from(&selection.backend);
    let route = llm::route(
        &backend,
        Some(context.state()),
        Some(context.repo()),
        "for this Chat model",
    )?;
    let route = match route {
        Route::Http(route) => route,
        Route::ClaudeAgent => {
            return Err(Failure::new(
                Code::AgentError,
                "Legacy claude-agent Chat execution has been retired. Switch this session to the `claude-acp` ACP Chat agent or a direct API provider.",
            ));
        }
    };
    let client = Client::at(route, &selection.model, context.state(), context.repo())?;
    let mut request = CompletionRequest::new(prompt.text);
    request.chat_history.splice(..0, prompt.history);
    request = request.preamble(prompt.system.into_owned());
    request.tools = definitions(tools.list());
    request.additional_params = Some(Client::chat_parameters(
        client.api(),
        selection.effort.as_deref(),
        recorder.id(),
    ));
    let mut driver = driver::Driver::new(
        &client.0,
        driver::Options {
            model: &selection.model,
            deadline,
            cancellation,
            max_tokens: None,
            max_tool_calls: None,
        },
    );
    let mut attempts = Vec::new();
    let mut handler = TurnHandler {
        registry: Toolset::Chat(tools),
        output: tools.output(),
        recorder,
        attempts: &mut attempts,
    };
    match driver
        .run(&mut request, driver::Tools::Offered, &mut handler)
        .await
    {
        Ok(driver::Answer::Final(response)) => Ok(driver::text(&response)),
        Ok(driver::Answer::ToolsDisabled) => unreachable!("direct chat permits tools"),
        Err(failure) if failure.message == driver::NO_CALLABLE_TOOL => Err(Failure::new(
            Code::ProviderError,
            "Provider ended without an answer or a callable tool.",
        )),
        Err(failure) => Err(failure.into()),
    }
}
