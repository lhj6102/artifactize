//! Conversational turns reuse the Agent provider loop without the verdict schema or repair.
use std::{borrow::Cow, path::Path, time::Duration};

use artifactize_provider::llm::driver;
use rig_core::{
    completion::{CompletionRequest, ToolDefinition},
    message::{AssistantContent, Message},
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::session::{self, Kind, Recorder};
use crate::{
    chat::{DirectSelection, tools::Tools},
    llm::{self, Client},
};
use artifactize_provider::{
    llm::{Code, Failure, delivery},
    secret::Inventory,
};

/// A stuck model or tool cannot occupy a turn forever.
pub(crate) const TURN_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const SYSTEM: &str = "You are a coding assistant working in the user's selected workspace. Use the supplied tools to inspect and change the workspace. Explain what changed and any tools that could not run.";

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
        skills: &str,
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
        let system = if skills.is_empty() {
            system
        } else {
            Cow::Owned(format!("{system}{skills}"))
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
    state: &Path,
    tools: &Tools<'_>,
    (plugins, plugin_turn, skills): (
        &crate::plugins::Catalog,
        &crate::plugins::Turn,
        &crate::plugins::Skills,
    ),
    prompt: Prompt,
    recorder: &mut Recorder,
    cancellation: &CancellationToken,
) -> Result<String, Failure> {
    let route = llm::route(&selection.backend, state)?;
    let client = Client::at(route, &selection.model, crate::credentials(state))?;
    let mut request = CompletionRequest::new(prompt.text);
    request.chat_history.splice(..0, prompt.history);
    request = request.preamble(prompt.system.into_owned());
    request.tools = tools.list();
    request.tools.extend(plugins.definitions());
    request.tools.extend(skills.definition().map(|tool| {
        ToolDefinition {
            name: tool.name.into_owned(),
            description: tool
                .description
                .map(|value| value.into_owned())
                .unwrap_or_default(),
            parameters: serde_json::Value::Object((*tool.input_schema).clone()),
        }
    }));
    request.additional_params = Some(Client::parameters_unchecked(
        client.api(),
        selection.effort.as_deref(),
        recorder.id(),
    ));
    let mut driver = driver::Driver::new(
        &client,
        driver::Options {
            model: &selection.model,
            deadline: Instant::now() + TURN_TIMEOUT,
            cancellation,
            max_tokens: None,
            max_tool_calls: None,
        },
    );
    let inventory = crate::inventory(state);
    let mut handler = Handler {
        tools,
        recorder,
        inventory: &inventory,
        plugins,
        plugin_turn,
        skills,
    };
    match driver
        .run(&mut request, driver::Tools::Offered, &mut handler)
        .await
    {
        Ok(driver::Answer::Final(response)) => Ok(inventory.scrub(&driver::text(&response))),
        Ok(driver::Answer::ToolsDisabled) => unreachable!("direct chat permits tools"),
        Err(failure) if failure.message == driver::NO_CALLABLE_TOOL => Err(Failure::new(
            Code::ProviderError,
            "Provider ended without an answer or a callable tool.",
        )),
        Err(mut failure) => {
            failure.message = inventory.scrub(&failure.message);
            Err(failure)
        }
    }
}
struct Handler<'a> {
    tools: &'a Tools<'a>,
    recorder: &'a mut Recorder,
    inventory: &'a Inventory,
    plugins: &'a crate::plugins::Catalog,
    plugin_turn: &'a crate::plugins::Turn,
    skills: &'a crate::plugins::Skills,
}

impl driver::Handler for Handler<'_> {
    fn event(&mut self, event: driver::Event<'_>) {
        match event {
            driver::Event::Delivery(delivery) => {
                let Ok(block) = self.inventory.scrub(&delivery.block.to_string()).parse() else {
                    return;
                };
                self.recorder.event(Kind::Delivery(session::Delivery {
                    turn: delivery.turn,
                    attempt: delivery.attempt,
                    block,
                    kind: match delivery.kind {
                        delivery::DeliveryKind::Text => session::DeliveryKind::Text,
                        delivery::DeliveryKind::Summary => session::DeliveryKind::Summary,
                    },
                    state: match delivery.state {
                        delivery::DeliveryState::Delta => session::DeliveryState::Delta,
                        delivery::DeliveryState::Complete => session::DeliveryState::Complete,
                        delivery::DeliveryState::Interrupted => session::DeliveryState::Interrupted,
                    },
                    text: self.inventory.scrub(&delivery.text),
                }));
            }
            driver::Event::Output { turn, response } => {
                let identities = response
                    .choice
                    .iter()
                    .enumerate()
                    .filter_map(|(index, part)| {
                        let AssistantContent::ToolCall(call) = part else {
                            return None;
                        };
                        self.plugins.identity(index, &call.function.name)
                    })
                    .collect();
                self.recorder.event(Kind::Message(
                    session::MessageEvent::new(
                        turn,
                        Message::Assistant {
                            id: response.message_id.clone(),
                            content: response.choice.clone(),
                        },
                        false,
                        Vec::new(),
                        None,
                    )
                    .with_plugin_tools(identities),
                ));
            }
            driver::Event::Tool {
                turn,
                result,
                failed,
                batch_size,
            } if batch_size > 1 => {
                self.recorder
                    .event(Kind::ToolOutcome(session::MessageEvent::new(
                        turn,
                        Message::tool_results(vec![result.clone()]),
                        false,
                        vec![failed],
                        None,
                    )));
            }
            driver::Event::ToolBatch {
                turn,
                results,
                failed,
            } => self.recorder.tool_results(turn, results, failed),
            driver::Event::Attempt(_) | driver::Event::Tool { .. } => {}
        }
    }

    async fn invoke(
        &mut self,
        call: &rig_core::message::ToolCall,
        context: driver::ToolContext<'_>,
    ) -> Result<driver::Outcome, Failure> {
        use rig_core::message::ToolResultContent;
        let mut arguments = call.function.arguments.clone();
        if self.inventory.scrub_json(&mut arguments) {
            return Ok(driver::Outcome {
                content: vec![ToolResultContent::text(
                    "Tool arguments contain a managed credential.",
                )],
                failed: true,
            });
        }
        let name = call.function.name.as_str();
        let invoke = async {
            if name == crate::plugins::LOAD_SKILL {
                return self.skills.load(arguments, self.inventory);
            }
            if let Some(result) = self
                .plugins
                .call(self.plugin_turn, name, arguments.clone())
                .await
            {
                let result = result?;
                let text = serde_json::to_string(&result).map_err(|error| error.to_string())?;
                if result.is_error == Some(true) {
                    return Err(text);
                }
                return Ok(text);
            }
            self.tools.call(name, arguments, context.cancellation).await
        };
        let result = tokio::select! {
            biased;
            _ = context.cancellation.cancelled() => return Err(Failure::cancelled()),
            _ = tokio::time::sleep_until(context.deadline) => return Err(Failure::timeout()),
            result = invoke => result,
        };
        let failed = result.is_err();
        let text = result.unwrap_or_else(|error| error);
        Ok(driver::Outcome {
            content: vec![ToolResultContent::text(self.inventory.scrub(&text))],
            failed,
        })
    }
}
