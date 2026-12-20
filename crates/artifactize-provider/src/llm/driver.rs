//! A model conversation with caller-supplied tools and observations.

mod projection;
use projection::Projection;
pub use projection::Summary;
use std::{borrow::Cow, collections::HashSet, future::Future};

/// Request and tool types for callers of this driver.
pub use rig_core::{
    completion::{CompletionRequest, ToolDefinition},
    message::{ToolCall, ToolResultContent},
};
use rig_core::{
    completion::{CompletionResponse, FinishReason},
    message::{AssistantContent, CallId, Message, ProviderCallId, ToolResult},
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::secret::{Inventory, append_scalar_values};

use super::{Attempt, Client, Code, Failure, ModelId, Turn, delivery::Delivery, protection};

pub const NO_CALLABLE_TOOL: &str = "Provider ended with tool calls but supplied no callable tool.";
pub const TOKEN_BUDGET: &str = "Provider token budget exceeded.";
pub const TOOL_BUDGET: &str = "Provider tool-call budget exceeded.";

pub struct Options<'a> {
    pub model: &'a ModelId,
    pub deadline: Instant,
    pub cancellation: &'a CancellationToken,
    pub max_tokens: Option<u64>,
    pub max_tool_calls: Option<u64>,
}

/// A model turn sends requests until it answers. Budgets and call IDs persist when the caller
/// asks a subsequent question using the same driver.
pub struct Driver<'a> {
    client: &'a Client,
    options: Options<'a>,
    number: usize,
    tokens: u64,
    calls: u64,
    call_ids: HashSet<CallId>,
    projection: Option<Projection>,
}

#[derive(Clone, Copy)]
pub struct ToolContext<'a> {
    pub deadline: Instant,
    pub cancellation: &'a CancellationToken,
}

pub struct Outcome {
    pub content: Vec<ToolResultContent>,
    pub failed: bool,
}

pub enum Event<'a> {
    Delivery(Delivery),
    Attempt(Attempt),
    Output {
        turn: usize,
        response: &'a CompletionResponse,
    },
    Tool {
        turn: usize,
        result: &'a ToolResult,
        failed: bool,
        batch_size: usize,
    },
    ToolBatch {
        turn: usize,
        results: &'a Message,
        failed: &'a [bool],
    },
}

pub trait Handler {
    fn event(&mut self, event: Event<'_>);

    /// Validate intermediate notes without publishing them as model output.
    /// A caller opting into summaries must accept their format explicitly.
    fn accept_summary(&mut self, _notes: &str) -> bool {
        false
    }

    /// Adjust caller context before replaying tool results, without handling provider details.
    fn before_tool_replies(&mut self, _request: &mut CompletionRequest) {}

    /// The caller's result text for an unoffered tool. No executor is called.
    fn unavailable(&self, name: &str) -> String {
        format!("Unknown tool {name:?}.")
    }

    /// A tool may need caller-specific cancellation or commit semantics. The driver checks
    /// cancellation and deadline before dispatch and again before the next tool or request.
    fn invoke(
        &mut self,
        call: &ToolCall,
        context: ToolContext<'_>,
    ) -> impl Future<Output = Result<Outcome, Failure>> + Send;
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tools {
    Offered,
    Disabled,
}

pub enum Answer {
    Final(Box<CompletionResponse>),
    ToolsDisabled,
}

impl<'a> Driver<'a> {
    pub fn new(client: &'a Client, options: Options<'a>) -> Self {
        Self {
            client,
            options,
            number: 0,
            tokens: 0,
            calls: 0,
            call_ids: HashSet::new(),
            projection: None,
        }
    }

    /// Opt a fresh review into rolling summaries. The canonical transcript and
    /// all other conversations (including saved-session follow-ups) stay intact.
    pub fn with_summary(mut self, summary: Summary) -> Self {
        self.projection = Some(Projection::new(
            summary,
            super::context::input_limit(self.client.api(), self.options.model.as_str()),
        ));
        self
    }

    /// The next provider request's sequence number (also the destination of newly added input).
    pub fn next_number(&self) -> usize {
        self.number + 1
    }

    pub async fn run(
        &mut self,
        request: &mut CompletionRequest,
        tools: Tools,
        handler: &mut impl Handler,
    ) -> Result<Answer, Failure> {
        self.run_turn(request, tools, handler)
            .await
            .map_err(|failure| self.client.scrub_failure(failure))
    }

    async fn run_turn(
        &mut self,
        request: &mut CompletionRequest,
        tools: Tools,
        handler: &mut impl Handler,
    ) -> Result<Answer, Failure> {
        loop {
            let response = self.next(request, handler).await?;
            let calls = response
                .choice
                .iter()
                .filter_map(|part| match part {
                    AssistantContent::ToolCall(call) => Some(call.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            if calls.is_empty() {
                return if response.finish_reason() == Some(FinishReason::Stop) {
                    Ok(Answer::Final(Box::new(response)))
                } else {
                    Err(Failure::new(Code::ProviderError, NO_CALLABLE_TOOL))
                };
            }
            if tools == Tools::Disabled {
                return Ok(Answer::ToolsDisabled);
            }
            handler.before_tool_replies(request);
            request.chat_history.push(Message::Assistant {
                id: response.message_id,
                content: response.choice,
            });
            let results = self.call_tools(request, calls, handler).await?;
            request.chat_history.push(results);
            if let Some(projection) = &mut self.projection {
                projection.batch(request, response.usage);
            }
        }
    }

    async fn next(
        &mut self,
        request: &CompletionRequest,
        handler: &mut impl Handler,
    ) -> Result<CompletionResponse, Failure> {
        self.number += 1;
        let mut attempts = Vec::new();
        let mut replacement = None;
        let mut target = self.projection.as_ref().and_then(Projection::crossing);
        let response = loop {
            if let Some(target) = target {
                let attempt = replacement.unwrap_or(1);
                self.summarize(request, target, attempt, handler).await?;
                replacement = Some(attempt + 1);
            }
            let outgoing = self
                .projection
                .as_ref()
                .map_or(Cow::Borrowed(request), |plan| plan.view(request));
            let response = self
                .client
                .turn_classified(
                    &outgoing,
                    Turn {
                        number: self.number,
                        model: self.options.model,
                        deadline: self.options.deadline,
                        cancellation: self.options.cancellation,
                        max_tokens: self.options.max_tokens,
                        tokens_used: &mut self.tokens,
                    },
                    &mut attempts,
                    &mut |event| handler.event(Event::Delivery(event)),
                    replacement,
                )
                .await;
            let next_attempt = attempts.len() + 1;
            for attempt in attempts.drain(..) {
                handler.event(Event::Attempt(attempt));
            }
            let failure = match response {
                Ok(response) => break response,
                Err(failure) => failure,
            };
            let (Some(plan), Some(overflow)) = (&mut self.projection, failure.overflow) else {
                return Err(failure.into());
            };
            if replacement.is_some() {
                return Err(projection::no_room());
            }
            if self
                .options
                .max_tokens
                .is_some_and(|limit| self.tokens >= limit)
            {
                return Err(Failure::new(Code::BudgetExceeded, TOKEN_BUDGET));
            }
            target = Some(plan.rejected(overflow));
            replacement = Some(next_attempt);
        };
        self.check_deadline()?;
        handler.event(Event::Output {
            turn: self.number,
            response: &response,
        });
        if self
            .options
            .max_tokens
            .is_some_and(|limit| self.tokens > limit)
        {
            return Err(Failure::new(Code::BudgetExceeded, TOKEN_BUDGET));
        }
        Ok(response)
    }

    async fn summarize(
        &mut self,
        request: &CompletionRequest,
        target: u64,
        attempt: usize,
        handler: &mut impl Handler,
    ) -> Result<(), Failure> {
        let plan = self.projection.as_mut().expect("summary enabled");
        let cut = plan.cut(request, target)?;
        let mut attempts = Vec::new();
        // Audit and bill this single request on the pending turn, but never
        // deliver notes as an answer or append them to the caller's history.
        let response = self
            .client
            .turn_classified(
                &cut.request,
                Turn {
                    number: self.number,
                    model: self.options.model,
                    deadline: self.options.deadline,
                    cancellation: self.options.cancellation,
                    max_tokens: self.options.max_tokens,
                    tokens_used: &mut self.tokens,
                },
                &mut attempts,
                &mut |_| {},
                Some(attempt),
            )
            .await;
        for attempt in attempts {
            handler.event(Event::Attempt(attempt));
        }
        let response = response.map_err(|failure| match failure.code {
            Code::Cancelled | Code::Timeout => Failure::from(failure),
            _ => projection::summary_failed(),
        })?;
        if self
            .options
            .max_tokens
            .is_some_and(|limit| self.tokens >= limit)
        {
            return Err(Failure::new(Code::BudgetExceeded, TOKEN_BUDGET));
        }
        plan.commit(cut, response, handler)
    }

    async fn call_tools(
        &mut self,
        request: &CompletionRequest,
        calls: Vec<ToolCall>,
        handler: &mut impl Handler,
    ) -> Result<Message, Failure> {
        use crate::auth::codex::import_stamp;
        let import_changed = || {
            Failure::new(
                Code::Configuration,
                "Imported credentials changed during tool execution; tool output was withheld.",
            )
        };
        let import = import_stamp().map_err(|_| import_changed())?;
        let mut results = Vec::new();
        let mut failed = Vec::new();
        let mut stopped = None;
        let turn = self.next_number();
        let batch_size = calls.len();
        // A response never makes tool calls concurrent or admits a tool the caller did not offer.
        for call in calls {
            let result = self.call_tool(request, &call, handler).await;
            match result {
                Ok(Outcome {
                    content,
                    failed: is_error,
                }) => {
                    results.push(call.result(content));
                    failed.push(is_error);
                }
                Err(failure) => {
                    stopped = Some(failure);
                    break;
                }
            }
            if let Err(failure) = self.check_deadline() {
                stopped = Some(failure);
                break;
            }
        }
        if import_stamp().map_err(|_| import_changed())? != import {
            return Err(import_changed());
        }
        let inventory = self.client.inventory();
        scrub_results(&inventory, &mut results)
            .map_err(|_| Failure::new(Code::Configuration, "Cannot sanitize tool results."))?;
        // Individual events are emitted only once the joined text is clean. Otherwise
        // two tools could disclose the two halves of a credential in separate events.
        for (result, &failed) in results.iter().zip(&failed) {
            handler.event(Event::Tool {
                turn,
                result,
                failed,
                batch_size,
            });
        }
        let message = Message::tool_results(results);
        if !failed.is_empty() {
            handler.event(Event::ToolBatch {
                turn,
                results: &message,
                failed: &failed,
            });
        }
        match stopped {
            Some(failure) => Err(failure),
            None => Ok(message),
        }
    }

    async fn call_tool(
        &mut self,
        request: &CompletionRequest,
        call: &ToolCall,
        handler: &mut impl Handler,
    ) -> Result<Outcome, Failure> {
        self.check_deadline()?;
        self.calls = self.calls.saturating_add(1);
        if self
            .options
            .max_tool_calls
            .is_some_and(|limit| self.calls > limit)
        {
            return Err(Failure::new(Code::BudgetExceeded, TOOL_BUDGET));
        }
        // An OpenAI Responses output-item ID is not its tool-result correlation ID.
        let identity = match &call.id {
            CallId::Provider(provider) => ProviderCallId::new(provider.call_id.clone())
                .expect("validated call ID")
                .into(),
            CallId::Local(local) => (*local).into(),
        };
        if !self.call_ids.insert(identity) {
            return Err(Failure::new(
                Code::ProviderError,
                "Provider repeated a tool-call ID; no further tools were executed.",
            ));
        }
        let name = call.function.name.as_str();
        if request.tools.iter().any(|tool| tool.name == name) {
            let mut checked = call.clone();
            let inventory = self.client.inventory();
            if protection::protected_arguments(&call.function.arguments, &inventory)
                || inventory.scrub_typed(&mut checked).unwrap_or(true)
            {
                return Err(Failure::new(
                    Code::ProviderError,
                    "Provider supplied a tool call containing a protected credential.",
                ));
            }
            handler
                .invoke(
                    call,
                    ToolContext {
                        deadline: self.options.deadline,
                        cancellation: self.options.cancellation,
                    },
                )
                .await
        } else {
            Ok(Outcome {
                content: vec![ToolResultContent::text(handler.unavailable(name))],
                failed: true,
            })
        }
    }

    fn check_deadline(&self) -> Result<(), Failure> {
        if self.options.cancellation.is_cancelled() {
            return Err(Failure::cancelled());
        }
        if Instant::now() >= self.options.deadline {
            return Err(Failure::timeout());
        }
        Ok(())
    }
}

fn scrub_results(
    inventory: &Inventory,
    results: &mut [ToolResult],
) -> Result<(), serde_json::Error> {
    if inventory.is_empty() {
        return Ok(());
    }
    if joined_results_contain_secret(inventory, results) {
        for result in &mut *results {
            result.content = vec![ToolResultContent::text("")];
        }
    }
    inventory.scrub_joined(
        &mut results
            .iter_mut()
            .flat_map(|result| result.content.iter_mut())
            .filter_map(|item| match item {
                ToolResultContent::Text(text) => Some(&mut text.text),
                _ => None,
            })
            .collect::<Vec<_>>(),
    );
    for result in &mut *results {
        inventory.scrub_typed(result)?;
    }
    if joined_results_contain_secret(inventory, results) {
        for result in results {
            result.content = vec![ToolResultContent::text("")];
        }
    }
    Ok(())
}

fn joined_results_contain_secret(inventory: &Inventory, results: &[ToolResult]) -> bool {
    let items = results.iter().flat_map(|result| &result.content);
    // A text-only batch goes through the line-preserving text scrubber. When a
    // spelling crosses structured content, don't rewrite its values as prose.
    if items.clone().all(
        |item| matches!(item, ToolResultContent::Text(text) if text.additional_params.is_none()),
    ) {
        return false;
    }
    let mut ordered = String::new();
    let mut payload = String::new();
    let mut structured = String::new();
    for item in items {
        let start = payload.len();
        let params = match item {
            ToolResultContent::Text(text) => {
                payload.push_str(&text.text);
                text.additional_params.as_ref()
            }
            ToolResultContent::Image(image) => {
                let text = protection::image_text(image);
                payload.push_str(text);
                structured.push_str(text);
                image.additional_params.as_ref()
            }
            ToolResultContent::Json { value } => {
                append_scalar_values(value, &mut payload);
                structured.push_str(&payload[start..]);
                None
            }
        };
        ordered.push_str(&payload[start..]);
        if let Some(params) = params {
            let start = structured.len();
            for value in params.as_map().values() {
                append_scalar_values(value, &mut structured);
            }
            ordered.push_str(&structured[start..]);
        }
    }
    inventory.contains(&ordered) || inventory.contains(&payload) || inventory.contains(&structured)
}

pub fn text(response: &CompletionResponse) -> String {
    response
        .choice
        .iter()
        .filter_map(|part| match part {
            AssistantContent::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests;
