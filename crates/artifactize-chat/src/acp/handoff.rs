//! Pure deterministic 128 KiB Handoff builder for cold ACP starts and cross-engine transitions.
//!
//! Includes user prompts, assistant prose, one-line completed tool summaries, and checkout move
//! notes; excludes raw tool arguments/outputs, diffs, thinking summaries, permissions, and the
//! current user prompt. Never makes an extra LLM call (`F-PURE-CORE`).

use std::path::Path;

use crate::{
    acp::ToolStatus,
    chat::{Block, Turn},
    platform,
};

/// Maximum serialized handoff size injected before a cold ACP turn's new user prompt.
pub const HANDOFF_MAX_BYTES: usize = 128 * 1024;
/// Guardrail text injected via system-prompt append extension when supported, or first-prompt
/// preamble otherwise.
pub const ACP_CHAT_GUARDRAILS: &str = "You are a coding assistant in the user's selected workspace. Use your native workspace tools and the configured plugins. Explain tool failures and ask before making a decision that requires the user's approval.";

/// What an attachment is called in a handoff: its link or file, or its type for media.
fn attachment_name(attachment: &artifactize_chat_client::ContentBlock) -> String {
    use artifactize_chat_client::ContentBlock;
    match attachment {
        ContentBlock::Text { .. } => "text".into(),
        ContentBlock::Image { mime_type, .. } => format!("an image ({mime_type})"),
        ContentBlock::Audio { mime_type, .. } => format!("audio ({mime_type})"),
        ContentBlock::ResourceLink(link) => link.uri.clone(),
        ContentBlock::Resource { uri, .. } => uri.clone(),
    }
}

/// Build a deterministic handoff summary from prior completed/stopped turns.
/// `prior_turns` must exclude the current turn being sent.
pub fn build_handoff(
    prior_turns: &[Turn],
    moved_from: Option<&Path>,
    worktree: &Path,
) -> Option<String> {
    let mut sections: Vec<String> = Vec::new();
    if let Some(from) = moved_from {
        sections.push(format!(
            "Workspace note: this Chat session moved from {:?} to {:?}. Work in the current worktree.",
            platform::path_text(from),
            platform::path_text(worktree),
        ));
    }

    let mut turn_entries: Vec<String> = Vec::new();
    for (index, turn) in prior_turns.iter().enumerate() {
        let mut lines = Vec::new();
        let user = turn.user.trim();
        if !user.is_empty() {
            lines.push(format!("User: {user}"));
        }
        if !turn.attachments.is_empty() {
            let named: Vec<String> = turn.attachments.iter().map(attachment_name).collect();
            lines.push(format!("User attached: {}", named.join(", ")));
        }
        let mut assistant_parts = Vec::new();
        let mut tool_summaries = Vec::new();
        for block in &turn.blocks {
            match block {
                Block::Text { text } => {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        assistant_parts.push(trimmed.to_owned());
                    }
                }
                Block::Tool {
                    summary,
                    status: ToolStatus::Completed,
                    ..
                } => {
                    let line = summary.lines().next().unwrap_or("").trim();
                    if !line.is_empty() {
                        tool_summaries.push(format!("- {line}"));
                    }
                }
                Block::Task { task } => {
                    if let Some(result) = &task.result {
                        tool_summaries
                            .push(format!("- MCP Task {} completed: {result}", task.tool));
                    }
                }
                Block::Links { .. } => {}
                // Deliberately exclude thoughts, diffs/outputs, permissions, plans, notices,
                // failed/pending tools, and nested handoffs.
                Block::Thought { .. }
                | Block::Content { .. }
                | Block::Tool { .. }
                | Block::Plan { .. }
                | Block::Question { .. }
                | Block::Permission { .. }
                | Block::Notice { .. }
                | Block::Handoff { .. } => {}
            }
        }
        if !tool_summaries.is_empty() {
            lines.push("Completed actions:".into());
            lines.extend(tool_summaries);
        }
        if !assistant_parts.is_empty() {
            lines.push(format!("Assistant: {}", assistant_parts.join("\n\n")));
        }
        if !lines.is_empty() {
            turn_entries.push(format!("### Turn {}\n{}", index + 1, lines.join("\n")));
        }
    }

    if sections.is_empty() && turn_entries.is_empty() {
        return None;
    }

    let header = "Prior conversation handoff (chronological summary; newest turns preserved if truncated):\n";
    let mut prefix = String::new();
    let mut prefix_budget = HANDOFF_MAX_BYTES.saturating_sub(header.len());
    for section in sections {
        let piece = format!("{section}\n\n");
        if piece.len() <= prefix_budget {
            prefix_budget -= piece.len();
            prefix.push_str(&piece);
        }
    }

    const ENTRY_SEPARATOR: &str = "\n\n";
    let base_len = header.len() + prefix.len();
    let total_turns_len: usize = turn_entries
        .iter()
        .map(|entry| entry.len() + ENTRY_SEPARATOR.len())
        .sum();
    let mut out = String::with_capacity(HANDOFF_MAX_BYTES.min(4096));
    out.push_str(header);
    out.push_str(&prefix);

    if base_len + total_turns_len <= HANDOFF_MAX_BYTES {
        for entry in turn_entries {
            out.push_str(&entry);
            out.push_str("\n\n");
        }
    } else {
        // Reserve space for the omission note upfront before packing or truncating the newest
        // turn so the note can never push the only retained turn past the 128 KiB cap.
        let max_note = format!(
            "[{} earlier turn(s) omitted to stay within 128 KiB handoff cap]\n\n",
            turn_entries.len()
        );
        // Preserve at least one complete four-byte Unicode scalar before the ellipsis.
        const MIN_TRUNCATED_TEXT: usize = 4;
        const TRUNCATION_OVERHEAD: usize = "…".len() + ENTRY_SEPARATOR.len();
        let mut budget = HANDOFF_MAX_BYTES.saturating_sub(base_len + max_note.len());
        let mut kept_rev = Vec::new();
        let mut omitted = 0usize;
        for entry in turn_entries.into_iter().rev() {
            let needed = entry.len() + ENTRY_SEPARATOR.len();
            if needed <= budget {
                budget -= needed;
                kept_rev.push(entry);
            } else if kept_rev.is_empty() && budget >= MIN_TRUNCATED_TEXT + TRUNCATION_OVERHEAD {
                let max_body = budget - TRUNCATION_OVERHEAD;
                kept_rev.push(truncate_utf8(&entry, max_body));
                budget = 0;
            } else {
                omitted += 1;
            }
        }
        kept_rev.reverse();
        if omitted > 0 {
            let note = format!(
                "[{omitted} earlier turn(s) omitted to stay within 128 KiB handoff cap]\n\n"
            );
            if out.len() + note.len() <= HANDOFF_MAX_BYTES {
                out.push_str(&note);
            }
        }
        for entry in kept_rev {
            if out.len() + entry.len() + ENTRY_SEPARATOR.len() <= HANDOFF_MAX_BYTES {
                out.push_str(&entry);
                out.push_str("\n\n");
            }
        }
    }
    let trimmed = out.trim_end().to_owned();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// Assemble the first prompt sent to a cold ACP session, prepending guardrails when the agent
/// lacks a system-prompt append extension and prepending the deterministic handoff when present.
pub fn compose_prompt(
    user_text: &str,
    handoff: Option<&str>,
    include_guardrails_preamble: bool,
) -> String {
    let mut parts = Vec::new();
    if include_guardrails_preamble {
        parts.push(ACP_CHAT_GUARDRAILS.to_owned());
    }
    if let Some(handoff) = handoff.filter(|text| !text.trim().is_empty()) {
        parts.push(handoff.to_owned());
    }
    if parts.is_empty() {
        user_text.to_owned()
    } else {
        parts.push(format!("Current user message:\n{user_text}"));
        parts.join("\n\n")
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

#[cfg(test)]
mod tests;
