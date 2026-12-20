//! A rolling outgoing view. A batch is the indivisible assistant message and
//! its tool replies; offsets always refer to the caller's canonical transcript.
use std::borrow::Cow;

use rig_core::{
    completion::Usage,
    message::{ReasoningContent, UserContent},
};

use super::{
    AssistantContent, Code, CompletionRequest, CompletionResponse, Failure, FinishReason, Handler,
    Message, ToolResult, ToolResultContent, text,
};
use crate::llm::context::Overflow;

// Leave room for an unexpectedly large batch, then enough room to make progress.
const TRIGGER_PERCENT: u64 = 90;
const TARGET_PERCENT: u64 = 70;
// pi's recent-history budget, rounded to a complete batch.
const RECENT: u64 = 20_000;
// About 3.4 UTF-8 bytes per input token on numbered source/JSON observations.
// This estimates only the increment; every successful response recalibrates it.
const BYTES_PER_TEN_TOKENS: u64 = 34;
// Allow framing for each call/result pair and the turn boundary. Vision models
// charge by tile/patch, not base64 length; allow a high-detail screen per image.
const FRAMING: u64 = 32;
const IMAGE_TOKENS: u64 = 2_048;

/// The caller owns both the structured notes format and the continuation policy.
pub struct Summary {
    pub instruction: &'static str,
    pub parameters: serde_json::Value,
    pub continuation: &'static str,
}

pub(super) struct Projection {
    summary: Summary,
    limit: Option<u64>,
    estimate: u64,
    initial: u64,
    batches: Vec<Batch>,
    checkpoint: Option<Checkpoint>,
}

struct Batch {
    start: usize,
    tokens: u64,
}

struct Checkpoint {
    prefix: usize,
    tail: usize,
    end: usize,
    notes: Message,
}

pub(super) struct Cut {
    pub request: CompletionRequest,
    prefix: usize,
    tail: usize,
    end: usize,
    retained: u64,
    target: u64,
}

impl Projection {
    pub fn new(summary: Summary, limit: Option<u64>) -> Self {
        Self {
            summary,
            limit,
            estimate: 0,
            initial: 0,
            batches: Vec::new(),
            checkpoint: None,
        }
    }

    pub fn view<'a>(&self, request: &'a CompletionRequest) -> Cow<'a, CompletionRequest> {
        let Some(checkpoint) = &self.checkpoint else {
            return Cow::Borrowed(request);
        };
        let mut history = request.chat_history[..checkpoint.prefix].to_vec();
        history.push(checkpoint.notes.clone());
        let start = history.len();
        history.extend_from_slice(&request.chat_history[checkpoint.tail..checkpoint.end]);
        // Reset pre-checkpoint standalone reasoning. Signed text and calls,
        // including signed thinking tied to a tool exchange, replay verbatim.
        for message in &mut history[start..] {
            if let Message::Assistant { content, .. } = message {
                content.retain(|part| match part {
                    AssistantContent::Reasoning(sealed) => {
                        sealed.open(sealed.issuer()).is_some_and(|reasoning| {
                            reasoning.content.iter().any(|part| {
                                matches!(
                                    part,
                                    ReasoningContent::Text {
                                        signature: Some(_),
                                        ..
                                    }
                                )
                            })
                        })
                    }
                    _ => true,
                });
            }
        }
        history.extend_from_slice(&request.chat_history[checkpoint.end..]);
        Cow::Owned(with_history(request, history))
    }

    pub fn batch(&mut self, request: &CompletionRequest, usage: Usage) {
        let start = request.chat_history.len() - 2;
        if self.batches.is_empty() && self.checkpoint.is_none() {
            let initial = with_history(request, request.chat_history[..start].to_vec());
            self.initial = serialized(&initial);
            self.estimate = self.initial;
        }
        let Message::User { content } = &request.chat_history[start + 1] else {
            unreachable!()
        };
        let output = usage
            .output_tokens
            .unwrap_or_else(|| serialized(&request.chat_history[start]));
        let tokens = content
            .iter()
            .fold(output.saturating_add(FRAMING), |sum, part| {
                let UserContent::ToolResult(result) = part else {
                    unreachable!()
                };
                sum.saturating_add(FRAMING)
                    .saturating_add(body_tokens(result))
            });
        self.estimate = usage
            .input_tokens
            .unwrap_or(self.estimate)
            .saturating_add(tokens);
        self.batches.push(Batch { start, tokens });
    }

    pub fn crossing(&self) -> Option<u64> {
        let limit = self.limit?;
        (self.estimate >= percent(limit, TRIGGER_PERCENT)).then(|| percent(limit, TARGET_PERCENT))
    }

    pub fn rejected(&mut self, overflow: Overflow) -> u64 {
        let basis = match overflow {
            Overflow::InputLimit(limit) => {
                self.limit = Some(limit);
                limit.min(self.estimate)
            }
            Overflow::Unspecified => self.estimate,
        };
        percent(basis, TARGET_PERCENT)
    }

    pub fn cut(&self, request: &CompletionRequest, target: u64) -> Result<Cut, Failure> {
        let first = self.batches.first().ok_or_else(no_room)?.start;
        let prefix = self.checkpoint.as_ref().map_or(first, |old| old.prefix);
        let end = request.chat_history.len();
        let mut tail = end;
        let mut recent = 0_u64;
        // Round to the nearest whole batch. Keep at least the latest if it fits;
        // a single enormous batch may itself have to go into the summary.
        // Even on small windows, leave a nonempty older prefix to summarize.
        for batch in self.batches.iter().skip(1).rev() {
            let next = recent.saturating_add(batch.tokens);
            if self.initial.saturating_add(next) >= target
                || (recent > 0 && next.abs_diff(RECENT) > recent.abs_diff(RECENT))
            {
                break;
            }
            recent = next;
            tail = batch.start;
            if recent >= RECENT {
                break;
            }
        }
        if self.initial >= target {
            return Err(no_room());
        }
        let mut summary = self.view(request).into_owned();
        // The active prefix already contains the preceding notes exactly once.
        summary
            .chat_history
            .truncate(summary.chat_history.len() - (end - tail));
        summary
            .chat_history
            .push(Message::user(self.summary.instruction));
        summary.tools.clear();
        summary.tool_choice = None;
        summary.output_schema = None;
        summary.additional_params = Some(self.summary.parameters.clone());
        Ok(Cut {
            request: summary,
            prefix,
            tail,
            end,
            retained: self.initial + recent,
            target,
        })
    }

    pub fn commit(
        &mut self,
        cut: Cut,
        response: CompletionResponse,
        handler: &mut impl Handler,
    ) -> Result<(), Failure> {
        let notes = text(&response);
        if response.finish_reason() != Some(FinishReason::Stop)
            || response
                .choice
                .iter()
                .any(|part| matches!(part, AssistantContent::ToolCall(_)))
            || !handler.accept_summary(&notes)
        {
            return Err(summary_failed());
        }
        let notes = Message::user(format!("{}\n{}", self.summary.continuation, notes));
        let estimate = cut.retained.saturating_add(serialized(&notes));
        if estimate > cut.target {
            return Err(no_room());
        }
        self.estimate = estimate;
        self.batches.retain(|batch| batch.start >= cut.tail);
        self.checkpoint = Some(Checkpoint {
            prefix: cut.prefix,
            tail: cut.tail,
            end: cut.end,
            notes,
        });
        Ok(())
    }
}

pub(super) fn summary_failed() -> Failure {
    incomplete("could not produce structured reviewer notes")
}

// Do not copy the entire archived prefix (including images) on every new turn.
fn with_history(request: &CompletionRequest, chat_history: Vec<Message>) -> CompletionRequest {
    CompletionRequest {
        chat_history,
        model: request.model.clone(),
        documents: request.documents.clone(),
        tools: request.tools.clone(),
        temperature: request.temperature,
        max_tokens: request.max_tokens,
        tool_choice: request.tool_choice.clone(),
        additional_params: request.additional_params.clone(),
        output_schema: request.output_schema.clone(),
        record_telemetry_content: request.record_telemetry_content,
    }
}

fn body_tokens(result: &ToolResult) -> u64 {
    result
        .content
        .iter()
        .map(|part| match part {
            ToolResultContent::Image(_) => IMAGE_TOKENS,
            ToolResultContent::Text(text) => text_tokens(text.text.len()),
            ToolResultContent::Json { value } => serialized(value),
        })
        .sum()
}

fn serialized(value: &impl serde::Serialize) -> u64 {
    text_tokens(
        serde_json::to_vec(value)
            .expect("serializable request content")
            .len(),
    )
}

fn text_tokens(bytes: usize) -> u64 {
    (bytes as u64 * 10).div_ceil(BYTES_PER_TEN_TOKENS)
}

fn percent(tokens: u64, percent: u64) -> u64 {
    (u128::from(tokens) * u128::from(percent) / 100) as u64
}

fn incomplete(reason: &str) -> Failure {
    Failure::new(Code::ProviderError, format!("Incomplete review: {reason}."))
}

pub(super) fn no_room() -> Failure {
    incomplete("the required context does not fit the model's input window")
}
