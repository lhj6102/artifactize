use std::sync::LazyLock;

use serde_json::Value;

mod issues;
pub(crate) use issues::Issues;
pub use issues::verdict;

/// Bound the raw model response before parsing; prose/whitespace can exceed the semantic result.
pub const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
/// Keep the normalized result bounded in saved receipts, in UTF-16 units for JSON clients.
const MAX_RESULT_CHARS: usize = 256_000;
static RESULT_TOO_LARGE: LazyLock<String> =
    LazyLock::new(|| format!("over_size: normalized result exceeds {MAX_RESULT_CHARS} characters"));
/// Bound each diagnostic so a model's text cannot dominate the repair prompt.
const MAX_DIAGNOSTIC_CHARS: usize = 200;

/// Audit and usage live in separate rows; this bounds the persisted semantic result.
fn bounded_result(value: &Value) -> Result<(), &'static str> {
    if serde_json::to_string(value)
        .expect("result is JSON")
        .encode_utf16()
        .count()
        > MAX_RESULT_CHARS
    {
        return Err(&RESULT_TOO_LARGE);
    }
    Ok(())
}

fn bounded(text: String) -> String {
    if text.chars().count() > MAX_DIAGNOSTIC_CHARS {
        text.chars().take(MAX_DIAGNOSTIC_CHARS).collect::<String>() + "… (truncated)"
    } else {
        text
    }
}

/// An issue's priority: P0 is the most important and P3 the least. artifactize defines only
/// their order; the evaluator assigns them by its own judgement.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum Priority {
    P0,
    P1,
    P2,
    P3,
}

impl Priority {
    pub const ALL: [Self; 4] = [Self::P0, Self::P1, Self::P2, Self::P3];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::P0 => "P0",
            Self::P1 => "P1",
            Self::P2 => "P2",
            Self::P3 => "P3",
        }
    }
}

impl std::fmt::Display for Priority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An Agent's issue: how important it is and why.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentIssue {
    pub priority: Priority,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Verdict {
    Green,
    Red,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Green => "GREEN",
            Self::Red => "RED",
        }
    }
}

/// The review's accepted issues, and the verdict derived from their priorities.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Judgment {
    pub verdict: Verdict,
    pub issues: Vec<AgentIssue>,
}
