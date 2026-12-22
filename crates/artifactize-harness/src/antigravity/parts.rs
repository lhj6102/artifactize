//! Long texts in parts. The Antigravity CLI cuts the middle out of a tool result over 10,240
//! bytes and out of a long message, and the model judges what is left. So a longer result
//! reaches it in parts, with a tool that reads the next one.

use std::collections::HashMap;

use rig_core::completion::ToolDefinition;
use serde_json::{Value, json};

use crate::{Content, ToolOutput};

/// The CLI cuts a tool result whose texts together are longer than this.
pub const RESULT_BYTES: usize = 10_240;
/// Kept free in every part for its marker, which is shorter.
const MARKER_BYTES: usize = 240;
/// An image counts as a note with the path of the file the CLI keeps it in.
const IMAGE_BYTES: usize = 512;
/// The CLI joins the texts of one result with a line break.
const JOINT_BYTES: usize = 1;

/// The tool's name, unless a project declares a tool of that name.
const CONTINUE: &str = "continue_result";
const CURSOR: &str = "cursor";

/// The review's tools and the one that reads the next part of a long result.
pub fn with_continue(tools: &[ToolDefinition]) -> Vec<ToolDefinition> {
    let mut name = CONTINUE.to_owned();
    while tools.iter().any(|tool| tool.name == name) {
        name.push('_');
    }
    let mut tools = tools.to_vec();
    tools.push(ToolDefinition {
        name,
        description: "Read the next part of a long tool result. A long result comes in parts, in order, each marked at its end. A part you did not read is content you did not review.".into(),
        parameters: json!({
            "type": "object",
            "properties": {CURSOR: {
                "type": "string",
                "description": "The cursor the end of the previous part names.",
            }},
            "required": [CURSOR],
            "additionalProperties": false,
        }),
    });
    tools
}

/// The parts of this session's long texts, by the cursor that reads each.
pub struct Parts {
    /// The name of the tool that reads them.
    tool: String,
    texts: usize,
    waiting: HashMap<String, Vec<Content>>,
}

impl Parts {
    /// `tools` are those [`with_continue`] returned.
    pub fn new(tools: &[ToolDefinition]) -> Self {
        Self {
            tool: tools
                .last()
                .map(|tool| tool.name.clone())
                .unwrap_or_default(),
            texts: 0,
            waiting: HashMap::new(),
        }
    }

    /// Whether `name` is the tool that reads parts, which runs nothing.
    pub fn reads(&self, name: &str) -> bool {
        self.tool == name
    }

    /// The part a call of the tool asks for.
    pub fn read(&self, arguments: &Value) -> ToolOutput {
        let cursor = arguments[CURSOR].as_str().unwrap_or_default();
        match self.waiting.get(cursor) {
            Some(content) => ToolOutput {
                failed: false,
                content: content.clone(),
            },
            None => ToolOutput::error(
                "No part has this cursor; use the one the end of the previous part names.",
            ),
        }
    }

    /// The result as the CLI passes it on whole: as it is, or its first part.
    pub fn first(&mut self, output: ToolOutput) -> ToolOutput {
        let content: Vec<Content> = output
            .content
            .into_iter()
            .map(|block| match block {
                Content::Json(data) => Content::Text(data.to_string()),
                other => other,
            })
            .collect();
        let content = if content.iter().map(size).sum::<usize>() <= RESULT_BYTES {
            content
        } else {
            let mut parts = split(content, RESULT_BYTES - MARKER_BYTES).into_iter();
            let first = parts.next().unwrap_or_default();
            self.keep(first, parts.collect())
        };
        ToolOutput {
            failed: output.failed,
            content,
        }
    }

    /// Keep a long text to be read in parts only; how many there are, and the first's cursor.
    pub fn hold(&mut self, text: String) -> (usize, String) {
        let parts = split(vec![Content::Text(text)], RESULT_BYTES - MARKER_BYTES);
        let count = parts.len();
        let text = self.texts + 1;
        let first = cursor(text, 1);
        let mut parts = parts.into_iter();
        let start = parts.next().unwrap_or_default();
        let start = self.keep(start, parts.collect());
        self.waiting.insert(first.clone(), start);
        (count, first)
    }

    /// The tool's name, for a message that points to a held text.
    pub fn tool(&self) -> &str {
        &self.tool
    }

    /// Mark each part and keep all but the first, which is returned.
    fn keep(&mut self, first: Vec<Content>, rest: Vec<Vec<Content>>) -> Vec<Content> {
        self.texts += 1;
        let (text, count) = (self.texts, rest.len() + 1);
        let mut marked = std::iter::once(first)
            .chain(rest)
            .zip(1..)
            .map(|(mut part, number)| {
                part.push(Content::Text(if number < count {
                    format!(
                        "[Part {number} of {count}. You have not seen the rest of this result: {} more to read. Call {} with {CURSOR} \"{}\" for the next one before you judge.]",
                        count - number,
                        self.tool,
                        cursor(text, number + 1)
                    )
                } else {
                    format!("[Part {number} of {count}: the end of the result.]")
                }));
                part
            })
            .collect::<Vec<_>>()
            .into_iter();
        let first = marked.next().unwrap_or_default();
        self.waiting.extend(
            marked
                .zip(2..)
                .map(|(part, number)| (cursor(text, number), part)),
        );
        first
    }
}

/// The cursor of a text's part.
fn cursor(text: usize, part: usize) -> String {
    format!("{text}-{part}")
}

/// What a block counts towards the limit.
fn size(block: &Content) -> usize {
    JOINT_BYTES
        + match block {
            Content::Text(text) => text.len(),
            Content::Json(data) => data.to_string().len(),
            Content::Image { .. } => IMAGE_BYTES,
        }
}

/// Fill parts of at most `limit` bytes in order. A text that does not fit is divided after a
/// line, or inside a line longer than a part.
fn split(content: Vec<Content>, limit: usize) -> Vec<Vec<Content>> {
    let mut parts = Vec::new();
    let mut part = Vec::new();
    let mut free = limit;
    for block in content {
        let Content::Text(text) = block else {
            if size(&block) > free {
                parts.push(std::mem::take(&mut part));
                free = limit;
            }
            free -= size(&block);
            part.push(block);
            continue;
        };
        let mut rest = text.as_str();
        loop {
            let room = free.saturating_sub(JOINT_BYTES);
            if rest.len() <= room {
                free = room - rest.len();
                part.push(Content::Text(rest.to_owned()));
                break;
            }
            let fits = rest.floor_char_boundary(room);
            // A long line goes on in this part only when it would not fit a part of its own.
            let end = match rest[..fits].rfind('\n') {
                Some(line) => line + 1,
                None if part.is_empty() => fits,
                None => 0,
            };
            let (now, later) = rest.split_at(end);
            if !now.is_empty() {
                part.push(Content::Text(now.to_owned()));
            }
            rest = later;
            parts.push(std::mem::take(&mut part));
            free = limit;
        }
    }
    parts.push(part);
    parts
}

#[cfg(test)]
mod tests;
