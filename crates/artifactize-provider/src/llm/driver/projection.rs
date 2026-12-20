//! An outgoing view, indexed by canonical message and result position. Only
//! observations from this driver with caller-confirmed provenance are eligible.
use std::{borrow::Cow, collections::HashSet};

use rig_core::{completion::Usage, message::UserContent};
use sha2::{Digest, Sha256};

use super::{
    AssistantContent, Code, CompletionRequest, Failure, Handler, Message, ToolCall, ToolResult,
    ToolResultContent,
};
use crate::llm::context::Overflow;

// Hysteresis: leave headroom for one unexpectedly large batch, and after a
// rewrite leave enough room to make progress without breaking the cache again.
const TRIGGER_PERCENT: u64 = 90;
const TARGET_PERCENT: u64 = 70;
// About 3.4 UTF-8 bytes per input token on numbered source/JSON observations.
// This estimates only the increment; every successful response recalibrates it.
const BYTES_PER_TEN_TOKENS: u64 = 34;
// Allow framing for each call/result pair and the turn boundary. Vision models
// charge by tile/patch, not base64 length; allow a high-detail screen per image.
const FRAMING: u64 = 32;
const IMAGE_TOKENS: u64 = 2_048;

pub(super) struct Projection {
    continuation: &'static str,
    limit: Option<u64>,
    estimate: u64,
    latest: Option<usize>,
    checkpoint: Option<usize>,
    observations: Vec<Observation>,
}

struct Observation {
    message: usize,
    slot: usize,
    invocation: String,
    digest: [u8; 32],
    saved: u64,
    replacement: Option<String>,
}

impl Projection {
    pub fn new(continuation: &'static str, limit: Option<u64>) -> Self {
        Self {
            continuation,
            limit,
            estimate: 0,
            latest: None,
            checkpoint: None,
            observations: Vec::new(),
        }
    }

    pub fn view<'a>(&self, request: &'a CompletionRequest) -> Cow<'a, CompletionRequest> {
        let Some(end) = self.checkpoint else {
            return Cow::Borrowed(request);
        };
        let mut view = request.clone();
        for item in &self.observations {
            if let Some(marker) = &item.replacement {
                let Message::User { content } = &mut view.chat_history[item.message] else {
                    unreachable!()
                };
                let UserContent::ToolResult(result) = &mut content[item.slot] else {
                    unreachable!()
                };
                result.content = vec![ToolResultContent::text(marker)];
            }
        }
        view.chat_history
            .insert(end, Message::user(self.continuation));
        for message in &mut view.chat_history[..end] {
            if let Message::Assistant { content, .. } = message {
                content.retain(|part| !matches!(part, AssistantContent::Reasoning(_)));
            }
        }
        view.chat_history.retain(
            |message| !matches!(message, Message::Assistant {content,..} if content.is_empty()),
        );
        Cow::Owned(view)
    }

    pub fn batch(
        &mut self,
        request: &CompletionRequest,
        usage: Usage,
        calls: &[ToolCall],
        failed: &[bool],
        handler: &impl Handler,
    ) -> Result<(), Failure> {
        let index = request.chat_history.len() - 1;
        let Message::User { content } = &request.chat_history[index] else {
            unreachable!()
        };
        self.latest = Some(index);
        let input = usage.input_tokens.unwrap_or_else(|| {
            if self.estimate == 0 {
                // With no usage at all, include the original instructions, tools and schema.
                let mut initial = request.clone();
                initial.chat_history.truncate(index - 1);
                serialized(&initial)
            } else {
                self.estimate
            }
        });
        let output = usage
            .output_tokens
            .unwrap_or_else(|| serialized(&request.chat_history[index - 1]));
        self.estimate = input.saturating_add(output).saturating_add(FRAMING);
        for (slot, ((part, call), &failed)) in content.iter().zip(calls).zip(failed).enumerate() {
            let UserContent::ToolResult(result) = part else {
                unreachable!()
            };
            let tokens = body_tokens(result);
            self.estimate = self.estimate.saturating_add(FRAMING).saturating_add(tokens);
            if !handler.reproducible(call.function.name.as_str()) {
                continue;
            }
            let invocation = format!("{}({})", call.function.name, call.function.arguments);
            let digest =
                Sha256::digest(serde_json::to_vec(&result.content).expect("serializable result"))
                    .into();
            if self.checkpoint.is_some()
                && self.observations.iter().any(|old| {
                    old.replacement.is_some()
                        && old.invocation == invocation
                        && (failed || old.digest != digest)
                })
            {
                return Err(incomplete("an omitted observation could not be reproduced"));
            }
            if failed {
                continue;
            }
            let marker = locator(&invocation, result);
            let saved = tokens.saturating_sub(text_tokens(marker.len()));
            if saved > 0 {
                self.observations.push(Observation {
                    message: index,
                    slot,
                    invocation,
                    digest,
                    saved,
                    replacement: None,
                });
            }
        }
        if let Some(limit) = self.limit
            && self.estimate >= percent(limit, TRIGGER_PERCENT)
        {
            self.rewrite(request, percent(limit, TARGET_PERCENT))?;
        }
        Ok(())
    }

    pub fn rejected(
        &mut self,
        request: &CompletionRequest,
        overflow: Overflow,
    ) -> Result<(), Failure> {
        let basis = match overflow {
            Overflow::InputLimit(limit) => {
                self.limit = Some(limit);
                limit.min(self.estimate)
            }
            Overflow::Unspecified => self.estimate,
        };
        self.rewrite(request, percent(basis, TARGET_PERCENT))
    }

    fn rewrite(&mut self, request: &CompletionRequest, target: u64) -> Result<(), Failure> {
        let Some(latest) = self.latest else {
            return Err(no_room());
        };
        // Count no savings for dropping opaque reasoning: its wire length isn't
        // a token count. Prefer an earlier duplicate even to an older unique page.
        let mut seen = HashSet::new();
        let mut candidates = self
            .observations
            .iter_mut()
            .rev()
            .filter(|item| item.replacement.is_none())
            .filter_map(|item| {
                let unique = seen.insert(item.digest);
                (item.message != latest).then_some((unique, item))
            })
            .collect::<Vec<_>>();
        candidates.reverse();
        candidates.sort_by_key(|(unique, _)| *unique);
        let mut remaining = self
            .estimate
            .saturating_add(FRAMING + text_tokens(self.continuation.len()));
        for (_, item) in candidates {
            if remaining <= target {
                break;
            }
            let Message::User { content } = &request.chat_history[item.message] else {
                unreachable!()
            };
            let UserContent::ToolResult(result) = &content[item.slot] else {
                unreachable!()
            };
            item.replacement = Some(locator(&item.invocation, result));
            remaining = remaining.saturating_sub(item.saved);
        }
        if remaining > target {
            return Err(no_room());
        }
        self.estimate = remaining;
        self.checkpoint = Some(request.chat_history.len());
        Ok(())
    }
}

fn locator(invocation: &str, result: &ToolResult) -> String {
    let range = result
        .content
        .first()
        .and_then(ToolResultContent::as_json)
        .and_then(|value| {
            Some((
                value.get("startLine")?.as_u64()?,
                value.get("endLine")?.as_u64()?,
            ))
        });
    let marker = format!("Omitted; not evidence. Re-read {invocation}");
    match range {
        Some((start, end)) => format!("{marker}; lines {start}–{end}"),
        None => marker,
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
