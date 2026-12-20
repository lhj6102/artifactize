//! Direct-provider review and its one tools-disabled format repair.

mod summary;

use artifactize_provider::llm::{Client, Failure as TransportFailure, driver};
use rig_core::{
    completion::CompletionRequest,
    message::{ImageMediaType, Message, ToolCall, ToolChoice, ToolResultContent},
};
use tokio::time::Instant;

use crate::{
    Content, Event, ImageMime, Io, Review, api,
    budgets::check_deadline,
    error::Failure,
    verdict::{Issues, Judgment, review_system},
};

pub async fn review(
    client: &Client,
    review: Review<'_>,
    io: &mut impl Io,
) -> Result<Judgment, Failure> {
    let issues = Issues::new(review.red_at);
    let mut request = CompletionRequest::new(review.prompt).preamble(review_system(review.system));
    request.tools = review.tools;
    let api = client.api().into();
    let mut parameters = api::parameters(api, review.reasoning, review.cache_key)?;
    let summary = summary::policy(client.api(), parameters.clone());
    api::output_format(api, &mut parameters, issues.schema.clone());
    request.additional_params = Some(parameters.clone());
    io.event(Event::Started {
        parameters,
        tools: &request.tools,
    });
    let mut driver = driver::Driver::new(
        client,
        driver::Options {
            model: review.model,
            deadline: review.limits.deadline,
            cancellation: review.cancellation,
            max_tokens: review.limits.max_tokens,
            max_tool_calls: review.limits.max_tool_calls,
        },
    )
    .with_summary(summary);
    let mut handler = Handler::new(io);
    for message in &request.chat_history {
        handler.io.event(Event::Message {
            turn: driver.next_number(),
            message,
            repair: false,
        });
    }
    let mut repairing = false;
    loop {
        let tools = if repairing {
            driver::Tools::Disabled
        } else {
            driver::Tools::Offered
        };
        let response = match driver.run(&mut request, tools, &mut handler).await? {
            driver::Answer::Final(response) => response,
            driver::Answer::ToolsDisabled => return Err(Issues::repair_tools_disabled()),
        };
        let result = issues.parse_model(&driver::text(&response));
        check_deadline(
            review.cancellation.is_cancelled(),
            review.limits.deadline,
            Instant::now(),
        )?;
        let repair = match result {
            Ok(value)
                if value.issues.iter().any(|issue| {
                    issue.reason.trim() == "INCOMPLETE_REVIEW"
                        || handler.quotes.copied(&issue.reason)
                }) =>
            {
                return Err(Failure::new(
                    crate::error::Code::ProviderError,
                    "Incomplete review: required evidence could not be recovered.",
                ));
            }
            Ok(value) => return Ok(value),
            Err(error) if repairing => return Err(Issues::repair_failed(error)),
            Err(error) => Message::user(Issues::repair_prompt(error)),
        };
        repairing = true;
        request.tools.clear();
        request.tool_choice = Some(ToolChoice::None);
        request.chat_history.push(Message::Assistant {
            id: response.message_id,
            content: response.choice,
        });
        handler.io.event(Event::Message {
            turn: driver.next_number(),
            message: &repair,
            repair: true,
        });
        request.chat_history.push(repair);
    }
}

/// The saved provider history and the new question, with no structured verdict format.
/// The caller records the question before handing off the turn.
pub struct FollowUp<'a> {
    pub model: &'a artifactize_provider::names::ModelId,
    pub request: CompletionRequest,
    pub limits: crate::budgets::Limits,
    pub cancellation: &'a tokio_util::sync::CancellationToken,
}

pub async fn follow_up(
    client: &Client,
    follow: FollowUp<'_>,
    io: &mut impl Io,
) -> Result<String, Failure> {
    let mut request = follow.request;
    let mut driver = driver::Driver::new(
        client,
        driver::Options {
            model: follow.model,
            deadline: follow.limits.deadline,
            cancellation: follow.cancellation,
            max_tokens: follow.limits.max_tokens,
            max_tool_calls: follow.limits.max_tool_calls,
        },
    );
    match driver
        .run(&mut request, driver::Tools::Offered, &mut Handler::new(io))
        .await?
    {
        driver::Answer::Final(response) => Ok(driver::text(&response)),
        driver::Answer::ToolsDisabled => unreachable!("follow-up permits tools"),
    }
}

struct Handler<'a, I> {
    io: &'a mut I,
    quotes: summary::Quotes,
}

impl<'a, I> Handler<'a, I> {
    fn new(io: &'a mut I) -> Self {
        Self {
            io,
            quotes: summary::Quotes::default(),
        }
    }
}

impl<I: Io> driver::Handler for Handler<'_, I> {
    fn accept_summary(&mut self, notes: &str) -> bool {
        self.quotes.accept(notes)
    }

    fn event(&mut self, event: driver::Event<'_>) {
        use driver::Event as Transport;
        match event {
            Transport::Delivery(delivery) => self.io.event(Event::Delivery(delivery)),
            Transport::Attempt(attempt) => self.io.event(Event::Attempt(attempt.into())),
            Transport::Output { turn, response } => self.io.event(Event::Message {
                turn,
                message: &Message::Assistant {
                    id: response.message_id.clone(),
                    content: response.choice.clone(),
                },
                repair: false,
            }),
            Transport::Tool {
                result,
                failed: false,
                ..
            } => self.quotes.observe(&result.content),
            Transport::Tool { failed: true, .. } => {}
            Transport::ToolBatch {
                turn,
                results,
                failed,
            } => self.io.event(Event::ToolResults {
                turn,
                results,
                failed,
            }),
        }
    }

    fn unavailable(&self, _name: &str) -> String {
        "Unknown registered Agent tool.".into()
    }

    async fn invoke(
        &mut self,
        call: &ToolCall,
        context: driver::ToolContext<'_>,
    ) -> Result<driver::Outcome, TransportFailure> {
        let result = tokio::select! {
            biased;
            _ = context.cancellation.cancelled() => return Err(TransportFailure::cancelled()),
            _ = tokio::time::sleep_until(context.deadline) => return Err(TransportFailure::timeout()),
            result = self.io.invoke(call.function.name.as_str(), call.function.arguments.clone(), context.cancellation.clone()) => result,
        };
        Ok(driver::Outcome {
            failed: result.failed,
            content: result
                .content
                .into_iter()
                .map(|block| match block {
                    Content::Text(text) => ToolResultContent::text(text),
                    Content::Json(value) => ToolResultContent::Json { value },
                    Content::Image { data, mime } => ToolResultContent::image_base64(
                        data,
                        Some(match mime {
                            ImageMime::Png => ImageMediaType::PNG,
                            ImageMime::Jpeg => ImageMediaType::JPEG,
                            ImageMime::Webp => ImageMediaType::WEBP,
                        }),
                        None,
                    ),
                })
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests;
