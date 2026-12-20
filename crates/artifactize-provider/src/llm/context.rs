//! Verified input capacities and provider rejections. A display/default window is
//! not necessarily the server's input limit; never infer a limit from a model family.
use super::{ANTHROPIC_OUTPUT_TOKENS, Api};

// Codex /models max_context_window for these exact slugs, checked 2026-12-20.
const CODEX_INPUT: u64 = 872_000;

pub(super) fn input_limit(api: Api, model: &str) -> Option<u64> {
    match (api, model) {
        (
            Api::Codex,
            "gpt-6-luna" | "gpt-6.3-astra" | "gpt-6.2-astra" | "gpt-6-sol" | "gpt-6-astra"
            | "gpt-6.2-sol" | "gpt-6.1-sol" | "gpt-6.1-terra" | "gpt-5.6-luna" | "gpt-5.6-sol"
            | "gpt-5.6-terra",
        ) => Some(CODEX_INPUT),
        _ => None,
    }
}

#[derive(Clone, Copy)]
pub(super) enum Overflow {
    InputLimit(u64),
    Unspecified,
}

/// Only an input-size diagnostic qualifies, not a generic 400/413, output
/// truncation, request body size, or tokens-per-minute limit. Never take the
/// rejected request's token count for its limit.
pub(super) fn rejection(
    api: Api,
    status: Option<u16>,
    code: Option<&str>,
    text: &str,
) -> Option<Overflow> {
    if !matches!(status, None | Some(200 | 400 | 413 | 422)) {
        return None;
    }
    let limit = [
        "maximum context length is ",
        "maximum context length of ",
        "maximum number of tokens allowed (",
        "input token limit is ",
        "input token limit of ",
        "maximum input length is ",
        "maximum input tokens is ",
    ]
    .into_iter()
    .find_map(|prefix| text.split_once(prefix).and_then(|(_, rest)| number(rest)))
    .or_else(|| {
        text.contains("prompt is too long")
            .then(|| number(text.split_once('>')?.1.trim_start()))
            .flatten()
    });
    let confirmed = matches!(
        code,
        Some("context_length_exceeded" | "input_too_long" | "prompt_too_long")
    ) || text.contains("prompt is too long")
        || text.contains("exceeds the context window")
        || text.contains("exceeds the maximum context length")
        || text.contains("exceeds the model's context window")
        || text.contains("maximum context length is ") && text.contains("requested")
        || text.contains("input token count")
            && text.contains("exceeds the maximum number of tokens allowed");
    confirmed.then(|| match limit {
        // Messages shares its context with the requested output (including thinking).
        Some(tokens) if api == Api::Anthropic => {
            Overflow::InputLimit(tokens.saturating_sub(ANTHROPIC_OUTPUT_TOKENS))
        }
        Some(tokens) => Overflow::InputLimit(tokens),
        None => Overflow::Unspecified,
    })
}

fn number(text: &str) -> Option<u64> {
    text.split(|c: char| !c.is_ascii_digit() && c != ',')
        .next()?
        .replace(',', "")
        .parse()
        .ok()
}
