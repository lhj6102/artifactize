//! One Antigravity conversation: the lines the CLI writes and the tool calls it makes, turned
//! into tool runs, budget checks, recorded messages and attempts, live text, and the turn's
//! answer. It fails a review whose verdict rests on less than the review was given: tools
//! that never connected, a result the CLI changed, or a summarized conversation.

use artifactize_provider::{
    json_lines::Channel,
    llm::delivery::{self, Block, DeliveryKind, Sink},
};
use rig_core::message::{
    AssistantContent, CallId, ImageMediaType, Message, ToolName, ToolResultContent, UserContent,
};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};

use super::{
    Question, Turn,
    parts::{Parts, Rest},
    server::{Call, Server},
    wire::{
        self, ConversationId, Event as Line, State, Status, Step, StepType, ToolInfo, TurnResult,
    },
};
use crate::{
    Content, Event, ImageMime, Io, ToolOutput,
    budgets::Limits,
    cli::{Calls, Exchange},
    error::{Attempt, Code, Failure},
    mcp,
    usage::Counters,
};
use tokio_util::sync::CancellationToken;

/// The CLI cuts the middle out of a message at about 190 KB; stay well below it.
const MESSAGE_BYTES: usize = 160 * 1024;
/// Kept free in a follow-up's message for the note that points to the parts left out.
const NOTE_BYTES: usize = 512;

/// The CLI offers every agent these. They read nothing of the review or the machine: there
/// are no background tasks and the review's server has no MCP resources.
const OWN_TOOLS: [&str; 3] = ["manage_task", "list_resources", "read_resource"];

/// The session's stream; its lines are [`wire::Event`]s.
pub type Stream<R, W> = Channel<R, W, Line>;

/// An answer of the model being received: its text, the tools it called, and their results.
struct Response {
    step: u64,
    turn: usize,
    text: String,
    calls: Vec<ToolStep>,
    counters: Counters,
}

/// One tool call of an answer, by the CLI's step.
struct ToolStep {
    step: u64,
    name: String,
    arguments: Value,
    result: Option<(Vec<ToolResultContent>, bool)>,
}

/// A result the server sent, until the CLI reports the step it belongs to.
struct Sent {
    name: String,
    arguments: Value,
    output: ToolOutput,
}

/// What the review records: each answer of the model with its tool results and attempt, and
/// its text while it arrives.
pub(super) struct Record<'a, I> {
    io: &'a mut I,
    /// The answers so far: each is one provider request, a turn.
    turn: usize,
    response: Option<Response>,
    sink: Sink,
}

pub(super) struct Conversation<'a, I, R, W> {
    record: Record<'a, I>,
    channel: Stream<R, W>,
    server: Server,
    limits: Limits,
    cancellation: &'a CancellationToken,
    /// Whether the answer must be the structured verdict.
    structured: bool,
    id: Option<ConversationId>,
    calls: Calls<'a>,
    parts: Parts,
    sent: Vec<Sent>,
    tokens: u64,
}

impl<I: Io, R: AsyncRead + Unpin, W: AsyncWrite + Unpin> Exchange for Conversation<'_, I, R, W> {
    /// Send one user message and follow the conversation to its answer: the text, or the
    /// structured verdict the model gives once it has all of every result it asked for.
    async fn ask(&mut self, text: &str) -> Result<String, Failure> {
        let mut answer = self.exchange(text).await?;
        if !self.structured {
            return Ok(answer.response);
        }
        while let Some(rest) = self.parts.rest(MESSAGE_BYTES) {
            match rest {
                Rest::Message(text) => {
                    self.record.message(&text, false);
                    answer = self.exchange(&text).await?;
                }
                Rest::Image(call) => {
                    return Err(Failure::new(
                        Code::ProviderError,
                        format!(
                            "The evaluator gave its verdict without an image {call} returned in a later part, and the Antigravity CLI takes no images in a message."
                        ),
                    ));
                }
            }
        }
        answer
            .structured_output
            .map(|output| output.to_string())
            .ok_or_else(|| {
                Failure::new(
                    Code::InvalidResult,
                    "The Antigravity CLI ended the review without a structured verdict.",
                )
            })
    }

    fn repair(&mut self, prompt: &str) {
        self.record.message(prompt, true);
        self.calls.close();
    }
}

impl<I: Io, R: AsyncRead + Unpin, W: AsyncWrite + Unpin> Conversation<'_, I, R, W> {
    /// Send one user message and follow the turn it starts to its end.
    async fn exchange(&mut self, text: &str) -> Result<TurnResult, Failure> {
        if text.len() > MESSAGE_BYTES {
            return Err(Failure::new(
                Code::AgentError,
                format!(
                    "The message for the evaluator is {} bytes; the Antigravity CLI would cut one over {MESSAGE_BYTES}.",
                    text.len()
                ),
            ));
        }
        self.channel.send(&wire::user(text)).await.map_err(broken)?;
        let mut cadence = tokio::time::interval(delivery::CADENCE);
        cadence.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let line = tokio::select! {
                biased;
                _ = self.cancellation.cancelled() => return Err(Failure::cancelled()),
                _ = tokio::time::sleep_until(self.limits.deadline) => return Err(Failure::timeout()),
                _ = cadence.tick() => {
                    self.record.deliver();
                    continue;
                }
                Some(call) = self.server.calls.recv() => {
                    self.call(call).await?;
                    continue;
                }
                line = self.channel.next() => line.map_err(broken)?,
            };
            let Some(line) = line else {
                return Err(Failure::new(
                    Code::ProviderError,
                    "The Antigravity CLI exited before it answered.",
                ));
            };
            if let Some(result) = self.line(line)? {
                return Ok(result);
            }
        }
    }
}

impl<I, R: AsyncRead + Unpin, W: AsyncWrite + Unpin> Conversation<'_, I, R, W> {
    /// Read on until the CLI names its conversation, if a review ended before that; it does
    /// so as it starts, and its output ends if it could not.
    pub async fn identify(&mut self) {
        while self.id.is_none() {
            match self.channel.next().await {
                Ok(Some(Line::Init { conversation_id })) => self.id = Some(conversation_id),
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => return,
            }
        }
    }
}

impl<'a, I: Io, R, W> Conversation<'a, I, R, W> {
    pub fn new(
        turn: &'a Turn<'a>,
        structured: bool,
        server: Server,
        channel: Stream<R, W>,
        io: &'a mut I,
    ) -> Self {
        Self {
            record: Record {
                io,
                turn: 0,
                response: None,
                sink: Sink::default(),
            },
            channel,
            server,
            limits: turn.limits,
            cancellation: turn.cancellation,
            structured,
            id: None,
            calls: Calls::new(turn.tools, turn.limits, turn.cancellation),
            parts: Parts::new(turn.tools),
            sent: Vec::new(),
            tokens: 0,
        }
    }

    /// The stream to close, the conversation the CLI saved, and the record a failure goes to.
    pub fn end(self) -> (Stream<R, W>, Option<ConversationId>, Record<'a, I>) {
        (self.channel, self.id, self.record)
    }

    /// The message that asks a follow-up. The review's last messages come with it, up to the
    /// size the CLI passes on whole; the ones before them wait as parts of a long result.
    pub fn question(&mut self, question: &Question<'_>) -> String {
        let room = MESSAGE_BYTES.saturating_sub(question.message("").len());
        let whole = question.evidence.join("\n");
        if whole.len() <= room {
            return question.message(&whole);
        }
        let mut free = room.saturating_sub(NOTE_BYTES);
        let kept = question
            .evidence
            .iter()
            .rev()
            .take_while(|line| {
                let fits = line.len() < free;
                free = free.saturating_sub(line.len() + 1);
                fits
            })
            .count();
        let (earlier, last) = question.evidence.split_at(question.evidence.len() - kept);
        let (parts, cursor) = self.parts.hold(earlier.join("\n"));
        let note = format!(
            "[The review's first {} messages are not here, but in {parts} parts to read with {}, starting with cursor \"{cursor}\". Read them if the question needs them.]",
            earlier.len(),
            self.parts.tool(),
        );
        let evidence: Vec<&str> = std::iter::once(note.as_str())
            .chain(last.iter().map(String::as_str))
            .collect();
        question.message(&evidence.join("\n"))
    }

    /// Run a tool call, or read a part, which is no run of its own, and answer the CLI.
    async fn call(&mut self, call: Call) -> Result<(), Failure> {
        let Call {
            id,
            name,
            arguments,
            reply,
        } = call;
        let name = self.server.names.own(&name).to_owned();
        let output = if self.parts.reads(&name) {
            self.calls
                .check_open()
                .map(|()| self.parts.read(&arguments))
        } else {
            self.calls
                .run(self.record.io, &name, arguments.clone())
                .await
                .map(|output| self.parts.first(format!("{name} {arguments}"), output))
        };
        match output {
            Ok(output) => {
                // The CLI may have given up on the call; its step then says so.
                let _ = reply.send(mcp::call_reply(&id, output.clone()));
                self.sent.push(Sent {
                    name,
                    arguments,
                    output,
                });
                Ok(())
            }
            Err(failure) => {
                let _ = reply.send(mcp::call_error(&id, &failure.message));
                Err(failure)
            }
        }
    }

    /// Handle one line; the turn's result once it ended.
    fn line(&mut self, line: Line) -> Result<Option<TurnResult>, Failure> {
        match line {
            Line::Init { conversation_id } => self.id = Some(conversation_id),
            Line::StepUpdate { step_update: step } => match step.step_type {
                StepType::AgentResponse => self.answer(step)?,
                StepType::Tool => self.tool(step)?,
                StepType::Checkpoint => {
                    return Err(Failure::new(
                        Code::ProviderError,
                        "The Antigravity CLI summarized the conversation to fit the model's context, so the evaluator no longer had all it read. Split what this eval judges into smaller Artifacts.",
                    ));
                }
                StepType::Other => {}
            },
            Line::Result { result } => {
                self.record.end_response(None);
                self.record.deliver();
                if result.status != Status::Success {
                    return Err(wire::failure(result.error.as_deref()));
                }
                self.check_connected()?;
                return Ok(Some(result));
            }
            Line::Other => {}
        }
        Ok(None)
    }

    /// The CLI answers without its MCP server when it cannot connect to it, and says nothing.
    fn check_connected(&self) -> Result<(), Failure> {
        if self.server.listed() {
            Ok(())
        } else {
            Err(Failure::new(
                Code::ProviderError,
                "The Antigravity CLI did not connect to the review's tools, so the evaluator could not read anything.",
            ))
        }
    }

    /// Text or usage of one answer of the model, a turn of its own.
    fn answer(&mut self, step: Step) -> Result<(), Failure> {
        self.check_connected()?;
        if self
            .record
            .response
            .as_ref()
            .is_none_or(|response| response.step != step.step_index)
        {
            self.record.end_response(None);
            self.record.turn += 1;
            self.record.response = Some(Response {
                step: step.step_index,
                turn: self.record.turn,
                text: String::new(),
                calls: Vec::new(),
                counters: Counters::default(),
            });
        }
        let response = self.record.response.as_mut().expect("begun above");
        if !step.text_delta.is_empty() {
            response.text.push_str(&step.text_delta);
            self.record
                .sink
                .delta(DeliveryKind::Text, Block::text(0), &step.text_delta);
        }
        if let Some(usage) = step.usage {
            response.counters = Counters {
                input: Some(usage.input_tokens),
                output: Some(usage.output_tokens),
                cache_read: Some(usage.cache_read_tokens),
                reasoning: Some(usage.thinking_tokens),
                ..Counters::default()
            };
        }
        if step.state != State::Active {
            if !response.text.is_empty() {
                self.record.sink.finished(
                    DeliveryKind::Text,
                    Block::text(0),
                    response.text.clone(),
                );
            }
            self.tokens = self.tokens.saturating_add(response.counters.total());
            self.record.deliver();
            self.limits.check_tokens(self.tokens)?;
        }
        Ok(())
    }

    /// A tool call of the last answer started or ended.
    fn tool(&mut self, step: Step) -> Result<(), Failure> {
        let called = step.tool_name.unwrap_or_default();
        let own = self.server.names.called(&called).map(str::to_owned);
        let name = own.clone().unwrap_or_else(|| called.clone());
        let info = step.tool_info.unwrap_or(ToolInfo {
            parameters: Value::Null,
            output: String::new(),
            error: None,
        });
        let arguments = match &info.parameters {
            Value::Null => json!({}),
            parameters => parameters.clone(),
        };
        let result = match step.state {
            State::Done | State::Error => {
                let sent = own.and_then(|name| self.take_sent(&name, &arguments));
                Some(received(&called, sent, info, step.state)?)
            }
            State::Active | State::Other => None,
        };
        let Some(response) = &mut self.record.response else {
            return Ok(());
        };
        match response
            .calls
            .iter_mut()
            .find(|call| call.step == step.step_index)
        {
            Some(call) => call.result = result,
            None => response.calls.push(ToolStep {
                step: step.step_index,
                name,
                arguments,
                result,
            }),
        }
        Ok(())
    }

    /// The result the server sent for this call. The CLI may fill in or drop arguments, so
    /// without an equal call the oldest one of the tool is meant.
    fn take_sent(&mut self, name: &str, arguments: &Value) -> Option<ToolOutput> {
        let of_tool = |sent: &Sent| sent.name == name;
        let at = self
            .sent
            .iter()
            .position(|sent| of_tool(sent) && sent.arguments == *arguments)
            .or_else(|| self.sent.iter().position(of_tool))?;
        Some(self.sent.remove(at).output)
    }
}

impl<I: Io> Record<'_, I> {
    /// Record a message about to be sent to the model.
    fn message(&mut self, text: &str, repair: bool) {
        self.io.event(Event::Message {
            turn: self.turn + 1,
            message: &Message::user(text),
            repair,
        });
    }

    /// Record the answer being received, its tool results and its attempt.
    fn end_response(&mut self, failure: Option<&Failure>) {
        let Some(response) = self.response.take() else {
            return;
        };
        let text = (!response.text.trim().is_empty())
            .then(|| AssistantContent::text(response.text.clone()));
        let mut content: Vec<AssistantContent> = text.into_iter().collect();
        let (mut results, mut failed) = (Vec::new(), Vec::new());
        for call in response.calls {
            let Ok(name) = ToolName::new(&call.name) else {
                continue;
            };
            let id = format!("step-{}", call.step);
            content.push(AssistantContent::tool_call(
                id.as_str(),
                name.clone(),
                call.arguments,
            ));
            if let Some((result, was_failed)) = call.result {
                results.push(UserContent::tool_result(
                    CallId::from_wire(&id),
                    name,
                    result,
                ));
                failed.push(was_failed);
            }
        }
        if !content.is_empty() {
            self.io.event(Event::Message {
                turn: response.turn,
                message: &Message::Assistant { id: None, content },
                repair: false,
            });
        }
        if !results.is_empty() {
            self.io.event(Event::ToolResults {
                turn: response.turn + 1,
                results: &Message::User { content: results },
                failed: &failed,
            });
        }
        self.attempt(response.turn, response.counters, failure);
    }

    fn attempt(&mut self, turn: usize, counters: Counters, failure: Option<&Failure>) {
        self.io.event(Event::Attempt(Attempt {
            turn,
            attempt: 1,
            usage: counters.usage().into(),
            error: failure.map(|failure| failure.message.clone()),
            error_code: failure.map(|failure| failure.code),
        }));
    }

    /// Record how the conversation failed: on the answer being received, or on the turn that
    /// could not start.
    pub fn fail(&mut self, failure: &Failure) {
        self.deliver();
        if self.response.is_some() {
            self.end_response(Some(failure));
        } else {
            self.attempt(self.turn + 1, Counters::default(), Some(failure));
        }
    }

    /// Pass the text received since the last delivery on to the live view.
    fn deliver(&mut self) {
        let turn = self.turn.max(1);
        for delivery in self.sink.take(turn, 1) {
            self.io.event(Event::Delivery(delivery));
        }
    }
}

/// What a finished tool step gave the model, and whether it is an error. The result the
/// server sent must have reached the model whole, and nothing else may have answered.
fn received(
    called: &str,
    sent: Option<ToolOutput>,
    step: ToolInfo,
    state: State,
) -> Result<(Vec<ToolResultContent>, bool), Failure> {
    let text = match step.error {
        Some(error) if step.output.is_empty() => error.message,
        _ => step.output,
    };
    let Some(sent) = sent else {
        // The CLI refuses a call with invalid arguments itself; the model sees why.
        let refused = state == State::Error;
        if refused || OWN_TOOLS.contains(&called) {
            return Ok((vec![ToolResultContent::text(text)], refused));
        }
        return Err(Failure::new(
            Code::ProviderError,
            format!(
                "The Antigravity CLI ran {called}, which is not one of the review's tools or was not answered by this review."
            ),
        ));
    };
    let whole = sent.content.iter().all(|block| match block {
        Content::Text(sent) => text.contains(sent.as_str()),
        Content::Json(_) | Content::Image { .. } => true,
    });
    if !whole {
        return Err(Failure::new(
            Code::ProviderError,
            format!(
                "The Antigravity CLI cut the result of {called}, so the evaluator did not see all of it."
            ),
        ));
    }
    let content = sent
        .content
        .into_iter()
        .map(|block| match block {
            Content::Text(text) => ToolResultContent::text(text),
            Content::Json(data) => ToolResultContent::text(data.to_string()),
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
        .collect();
    Ok((content, sent.failed))
}

fn broken(error: impl std::fmt::Display) -> Failure {
    Failure::new(Code::ProviderError, error.to_string())
}
