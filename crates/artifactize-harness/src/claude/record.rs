//! Claude Code's messages as the saved conversation records them, its usage as attempt
//! counters, and its failures as review failures: pure conversions of parsed lines.

use rig_core::message::{
    AssistantContent, CallId, ImageMediaType, Issuer, Message, Reasoning, ToolName,
    ToolResultContent, UserContent,
};

use crate::{
    claude::{
        command,
        wire::{
            AssistantError, Block, ClaudeMessageId, ClaudeToolUseId, LimitStatus, RateLimit,
            ResultBlock, ResultContent, TurnResult, Usage,
        },
    },
    cli::shown,
    error::{Code, Failure},
    usage::Counters,
};

/// Who issued the thinking a saved conversation keeps.
const ISSUER: Issuer = Issuer::from_static("claude-agent");

/// A tool's own name: Claude Code's name without its MCP prefix. Claude Code's own tools,
/// such as the final answer's `StructuredOutput`, keep their names.
pub fn tool_name(name: &str) -> &str {
    name.strip_prefix(&command::tool_name("")).unwrap_or(name)
}

/// One response's blocks as the assistant message the conversation saves.
pub fn assistant(id: &ClaudeMessageId, blocks: &[Block]) -> Option<Message> {
    let content: Vec<AssistantContent> = blocks
        .iter()
        .filter_map(|block| match block {
            Block::Text { text } => Some(AssistantContent::text(text.clone())),
            Block::Thinking {
                thinking,
                signature,
            } => Some(AssistantContent::Reasoning(
                Reasoning::new_with_signature(
                    thinking,
                    Some(signature.clone()).filter(|signature| !signature.is_empty()),
                )
                .sealed(ISSUER),
            )),
            Block::ToolUse { id, name, input } => Some(AssistantContent::tool_call(
                id.as_str(),
                ToolName::new(tool_name(name)).ok()?,
                input.clone(),
            )),
            Block::ToolResult { .. } | Block::Other => None,
        })
        .collect();
    (!content.is_empty()).then(|| Message::Assistant {
        id: Some(id.to_string()),
        content,
    })
}

/// One tool result: the call it answers, by id and name, its content, and whether it failed.
pub fn tool_result(
    id: &ClaudeToolUseId,
    name: &str,
    content: ResultContent,
) -> Option<UserContent> {
    let content = match content {
        ResultContent::Text(text) => vec![ToolResultContent::text(text)],
        ResultContent::Other(_) => Vec::new(),
        ResultContent::Blocks(blocks) => blocks
            .into_iter()
            .filter_map(|block| match block {
                ResultBlock::Text { text } => Some(ToolResultContent::text(text)),
                ResultBlock::Image { source } => Some(ToolResultContent::image_base64(
                    source.data,
                    Some(match source.media_type.as_str() {
                        "image/png" => ImageMediaType::PNG,
                        "image/jpeg" => ImageMediaType::JPEG,
                        "image/webp" => ImageMediaType::WEBP,
                        "image/gif" => ImageMediaType::GIF,
                        _ => return None,
                    }),
                    None,
                )),
                ResultBlock::Other => None,
            })
            .collect(),
    };
    Some(UserContent::tool_result(
        CallId::from_wire(id.as_str()),
        ToolName::new(tool_name(name)).ok()?,
        content,
    ))
}

/// Add a usage report. Claude Code reports a response's usage several times while it
/// streams; each counter keeps its highest report.
pub fn merge(counters: &mut Counters, usage: &Usage) {
    let highest = |kept: &mut Option<u64>, reported: Option<u64>| {
        *kept = (*kept).max(reported);
    };
    highest(&mut counters.input, usage.input_tokens);
    highest(&mut counters.output, usage.output_tokens);
    highest(&mut counters.cache_read, usage.cache_read_input_tokens);
    highest(&mut counters.cache_write, usage.cache_creation_input_tokens);
    highest(
        &mut counters.cache_write_1h,
        usage
            .cache_creation
            .and_then(|cache| cache.ephemeral_1h_input_tokens),
    );
    highest(
        &mut counters.reasoning,
        usage
            .output_tokens_details
            .and_then(|details| details.thinking_tokens),
    );
}

/// Why Claude Code could not answer, with the text it wrote and the subscription limit it
/// last reported, if any.
pub fn assistant_failure(error: AssistantError, text: &str, limit: Option<&RateLimit>) -> Failure {
    match error {
        AssistantError::AuthenticationFailed => Failure::new(
            Code::Authentication,
            "Claude Code is not signed in, or its login expired; run `claude auth login`.",
        ),
        AssistantError::BillingError => Failure::new(
            Code::Quota,
            "Claude Code reports a billing problem; check the Claude plan of the account `claude auth status` shows.",
        ),
        AssistantError::RateLimit => limit.map_or_else(
            || Failure::new(Code::Quota, "Claude Code subscription limit reached."),
            limit_failure,
        ),
        AssistantError::ServerError => Failure::new(
            Code::Transient,
            format!("Claude Code's service failed: {}", shown(text)),
        ),
        AssistantError::InvalidRequest | AssistantError::Unknown => Failure::new(
            Code::ProviderError,
            format!("Claude Code could not answer: {}", shown(text)),
        ),
    }
}

/// A subscription limit Claude Code reported as reached, with its window and reset time.
pub fn limit_failure(limit: &RateLimit) -> Failure {
    let window = match limit.rate_limit_type.as_deref() {
        Some("five_hour") => "the 5-hour window".to_owned(),
        Some("seven_day") => "the weekly window".to_owned(),
        Some(other) => format!("the {} window", other.replace('_', " ")),
        None => "its window".to_owned(),
    };
    let reset = limit
        .resets_at
        .and_then(|at| {
            at.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
        .map_or_else(String::new, |at| format!("; it resets at {at}"));
    Failure::new(
        Code::Quota,
        format!("Claude Code subscription limit reached in {window}{reset}."),
    )
}

/// Whether a limit report stops the review.
pub fn reached(limit: &RateLimit) -> bool {
    limit.status == LimitStatus::Rejected
}

/// Take the Review answer, or why the CLI did not produce one matching the request.
pub fn turn_answer(result: TurnResult) -> Result<String, Failure> {
    if result.subtype == "success" && !result.is_error {
        return Ok(result.structured_output.map_or_else(
            || result.result.unwrap_or_default(),
            |output| output.to_string(),
        ));
    }
    let detail = shown(&result.errors.join(" "));
    let subtype = result.subtype;
    if subtype == "error_max_structured_output_retries" {
        return Err(Failure::new(
            Code::InvalidResult,
            format!("Claude Code gave no answer matching the verdict schema. {detail}"),
        ));
    }
    Err(Failure::new(
        Code::ProviderError,
        format!("Claude Code ended the turn with {subtype}. {detail}")
            .trim_end()
            .to_owned(),
    ))
}

#[cfg(test)]
mod tests;
