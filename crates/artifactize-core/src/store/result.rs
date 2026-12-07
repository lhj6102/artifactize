//! Typed review results, saved as `{ verdict, kind, issues }`. Every evaluator reports what
//! must change as issues: an Agent with priorities, a person as reasons, a command as its exit
//! code and the end of what it printed. Records saved before 0.27 had no `kind`; they decode
//! once here, for history only.

use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value, json};

use crate::{config::Priority, runtime::Verdict};

pub use artifactize_harness::verdict::AgentIssue;

/// A person's issue: what must change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HumanIssue {
    pub reason: String,
}

/// A command's issue: its nonzero exit code and the end of what it printed. Full output stays
/// in the attempt's logs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeIssue {
    pub exit_code: i32,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq)]
enum RuntimeOutcome {
    Green,
    Red { issues: Vec<RuntimeIssue> },
}

#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeResult {
    outcome: RuntimeOutcome,
    pub duration: Option<Duration>,
}

impl RuntimeResult {
    /// GREEN on exit 0; otherwise RED with one issue whose reason is `reason`.
    pub fn exited(exit_code: i32, reason: impl FnOnce() -> String, duration: Duration) -> Self {
        let outcome = if exit_code == 0 {
            RuntimeOutcome::Green
        } else {
            RuntimeOutcome::Red {
                issues: vec![RuntimeIssue {
                    exit_code,
                    reason: reason(),
                }],
            }
        };
        Self {
            outcome,
            duration: Some(duration),
        }
    }

    fn from_parts(
        verdict: Verdict,
        issues: Vec<RuntimeIssue>,
        duration: Option<Duration>,
    ) -> Result<Self, &'static str> {
        let outcome = match verdict {
            Verdict::Green => {
                if !issues.is_empty() {
                    return Err("a GREEN runtime result cannot carry issues");
                }
                RuntimeOutcome::Green
            }
            Verdict::Red => {
                if issues.is_empty() {
                    return Err("a RED runtime result requires at least one issue");
                }
                if issues.iter().any(|issue| issue.exit_code == 0) {
                    return Err("a RED runtime issue cannot report exit code 0");
                }
                RuntimeOutcome::Red { issues }
            }
        };
        Ok(Self { outcome, duration })
    }

    pub fn verdict(&self) -> Verdict {
        match &self.outcome {
            RuntimeOutcome::Green => Verdict::Green,
            RuntimeOutcome::Red { .. } => Verdict::Red,
        }
    }

    pub fn issues(&self) -> &[RuntimeIssue] {
        match &self.outcome {
            RuntimeOutcome::Green => &[],
            RuntimeOutcome::Red { issues } => issues,
        }
    }

    pub fn exit_code(&self) -> i32 {
        match &self.outcome {
            RuntimeOutcome::Green => 0,
            RuntimeOutcome::Red { issues } => issues[0].exit_code,
        }
    }

    /// What a remote summary may carry: no captured output, only the engine's own words.
    pub fn summary(&self) -> Self {
        let outcome = match &self.outcome {
            RuntimeOutcome::Green => RuntimeOutcome::Green,
            RuntimeOutcome::Red { issues } => RuntimeOutcome::Red {
                issues: issues
                    .iter()
                    .map(|issue| RuntimeIssue {
                        exit_code: issue.exit_code,
                        reason: exited_with(issue.exit_code),
                    })
                    .collect(),
            },
        };
        Self {
            outcome,
            duration: self.duration,
        }
    }
}

/// The reason a command gives when it printed nothing.
pub fn exited_with(exit_code: i32) -> String {
    format!("Process exited with code {exit_code}.")
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExecutionResult {
    Agent {
        verdict: Verdict,
        issues: Vec<AgentIssue>,
    },
    Human {
        verdict: Verdict,
        issues: Vec<HumanIssue>,
    },
    Runtime(RuntimeResult),
}

/// One issue whichever evaluator reported it, for listings and summaries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Issue {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<Priority>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub reason: String,
}

impl ExecutionResult {
    pub fn verdict(&self) -> Verdict {
        match self {
            Self::Agent { verdict, .. } | Self::Human { verdict, .. } => *verdict,
            Self::Runtime(result) => result.verdict(),
        }
    }

    pub fn kind(&self) -> crate::config::ProfileKind {
        match self {
            Self::Agent { .. } => crate::config::ProfileKind::Agent,
            Self::Human { .. } => crate::config::ProfileKind::Human,
            Self::Runtime(_) => crate::config::ProfileKind::Runtime,
        }
    }

    /// Every issue, most important first for an Agent, as reported otherwise.
    pub fn issues(&self) -> Vec<Issue> {
        match self {
            Self::Agent { issues, .. } => {
                let mut listed: Vec<_> = issues
                    .iter()
                    .map(|issue| Issue {
                        priority: Some(issue.priority),
                        exit_code: None,
                        reason: issue.reason.clone(),
                    })
                    .collect();
                listed.sort_by_key(|issue| issue.priority);
                listed
            }
            Self::Human { issues, .. } => issues
                .iter()
                .map(|issue| Issue {
                    priority: None,
                    exit_code: None,
                    reason: issue.reason.clone(),
                })
                .collect(),
            Self::Runtime(result) => result
                .issues()
                .iter()
                .map(|issue| Issue {
                    priority: None,
                    exit_code: Some(issue.exit_code),
                    reason: issue.reason.clone(),
                })
                .collect(),
        }
    }

    /// A runtime result's exit code: its issue's, or 0 for GREEN.
    pub fn exit_code(&self) -> Option<i32> {
        match self {
            Self::Runtime(result) => Some(result.exit_code()),
            Self::Agent { .. } | Self::Human { .. } => None,
        }
    }

    /// How many issues there are and the most important one's reason, in one line: `2 issues:
    /// the title is wrong`. None without issues.
    pub fn summary(&self) -> Option<String> {
        let issues = self.issues();
        let first = issues.first()?;
        let count = match issues.len() {
            1 => "1 issue".to_owned(),
            count => format!("{count} issues"),
        };
        let lead = match (first.priority, first.exit_code) {
            (Some(priority), _) => format!("{priority} "),
            (None, Some(code)) => format!("exit {code}, "),
            (None, None) => String::new(),
        };
        let reason = first
            .reason
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("");
        Some(format!("{count}: {lead}{}", reason.trim()))
    }

    /// JSON is materialized only at presentation and serialization boundaries.
    pub fn to_json(&self) -> Value {
        let verdict = serde_json::to_value(self.verdict()).expect("verdict is JSON");
        match self {
            Self::Agent { issues, .. } => {
                json!({"verdict": verdict, "kind": "agent", "issues": issues})
            }
            Self::Human { issues, .. } => {
                json!({"verdict": verdict, "kind": "human", "issues": issues})
            }
            Self::Runtime(result) => {
                let mut value =
                    json!({"verdict": verdict, "kind": "runtime", "issues": result.issues()});
                if let Some(duration) = result.duration {
                    value["durationMs"] = json!(
                        u64::try_from(duration.as_millis())
                            .expect("a saved runtime duration fits u64 milliseconds")
                    );
                }
                value
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Tagged {
    Agent {
        verdict: Verdict,
        issues: Vec<AgentIssue>,
    },
    Human {
        verdict: Verdict,
        issues: Vec<HumanIssue>,
    },
    Runtime {
        verdict: Verdict,
        issues: Vec<RuntimeIssue>,
        #[serde(rename = "durationMs", default)]
        duration_ms: Option<u64>,
    },
}

impl TryFrom<Value> for ExecutionResult {
    type Error = serde_json::Error;
    fn try_from(value: Value) -> Result<Self, Self::Error> {
        if value.get("kind").is_some() {
            return Ok(match serde_json::from_value(value)? {
                Tagged::Agent { verdict, issues } => Self::Agent { verdict, issues },
                Tagged::Human { verdict, issues } => Self::Human { verdict, issues },
                Tagged::Runtime {
                    verdict,
                    issues,
                    duration_ms,
                } => Self::Runtime(
                    RuntimeResult::from_parts(
                        verdict,
                        issues,
                        duration_ms.map(Duration::from_millis),
                    )
                    .map_err(serde::de::Error::custom)?,
                ),
            });
        }
        legacy(value)
    }
}

/// Bound a reason drawn from an old record's output, as a new capture bounds its tail.
const LEGACY_REASON_CHARS: usize = 2000;

/// A record saved before results named their kind: Agent findings, runtime output fields, or
/// a person's owner fields, read as issues for history.
fn legacy(value: Value) -> Result<ExecutionResult, serde_json::Error> {
    use serde::de::Error;
    let mut fields: Map<String, Value> = serde_json::from_value(value)?;
    let verdict: Verdict = serde_json::from_value(fields.remove("verdict").unwrap_or(Value::Null))?;
    if let Some(findings) = fields.remove("findings") {
        let issues: Vec<AgentIssue> = serde_json::from_value(findings)?;
        return Ok(ExecutionResult::Agent { verdict, issues });
    }
    if ["exitCode", "durationMs", "stdout", "stderr"]
        .iter()
        .any(|key| fields.contains_key(*key))
    {
        let exit_code: Option<i32> =
            serde_json::from_value(fields.remove("exitCode").unwrap_or(Value::Null))?;
        let duration: Option<u64> =
            serde_json::from_value(fields.remove("durationMs").unwrap_or(Value::Null))?;
        let text = |key: &str| {
            fields
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
                .map(str::to_owned)
        };
        let issues = match (verdict, exit_code) {
            (Verdict::Red, Some(0)) => {
                return Err(Error::custom(
                    "a RED runtime result cannot report exit code 0",
                ));
            }
            (Verdict::Red, Some(code)) => vec![RuntimeIssue {
                exit_code: code,
                reason: text("stderr").or_else(|| text("stdout")).map_or_else(
                    || exited_with(code),
                    |output| tail(&output, LEGACY_REASON_CHARS),
                ),
            }],
            (Verdict::Red, None) => {
                return Err(Error::custom("a RED runtime result without an exit code"));
            }
            (Verdict::Green, Some(code)) if code != 0 => {
                return Err(Error::custom(
                    "a GREEN runtime result cannot report a nonzero exit code",
                ));
            }
            (Verdict::Green, _) => Vec::new(),
        };
        return Ok(ExecutionResult::Runtime(
            RuntimeResult::from_parts(verdict, issues, duration.map(Duration::from_millis))
                .map_err(Error::custom)?,
        ));
    }
    let issues = if verdict == Verdict::Red {
        let mut reasons: Vec<String> = fields
            .values()
            .flat_map(|value| match value {
                Value::String(text) => vec![text.clone()],
                Value::Array(items) => items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect(),
                _ => Vec::new(),
            })
            .filter(|reason| !reason.trim().is_empty())
            .collect();
        if reasons.is_empty() {
            reasons.push("RED, with no reason saved.".into());
        }
        reasons
            .into_iter()
            .map(|reason| HumanIssue { reason })
            .collect()
    } else {
        Vec::new()
    };
    Ok(ExecutionResult::Human { verdict, issues })
}

/// The end of `text`, at most `chars` characters, starting at a line where it can.
pub fn tail(text: &str, chars: usize) -> String {
    let text = text.trim_end();
    let count = text.chars().count();
    if count <= chars {
        return text.to_owned();
    }
    let start = text
        .char_indices()
        .nth(count - chars)
        .map_or(0, |(index, _)| index);
    let cut = &text[start..];
    cut.find('\n')
        .map_or(cut, |line| &cut[line + 1..])
        .to_owned()
}

impl Serialize for ExecutionResult {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_json().serialize(serializer)
    }
}
impl<'de> Deserialize<'de> for ExecutionResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::try_from(Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests;
