//! Saved review results and the engine's execution result adapter.

use crate::store::AgentIssue;
use serde_json::Value;

pub fn verdict(
    issues: &[AgentIssue],
    red_at: Option<crate::config::Priority>,
) -> crate::runtime::Verdict {
    artifactize_harness::verdict::verdict(issues, red_at).into()
}

impl From<artifactize_harness::verdict::Verdict> for crate::runtime::Verdict {
    fn from(verdict: artifactize_harness::verdict::Verdict) -> Self {
        match verdict {
            artifactize_harness::verdict::Verdict::Green => Self::Green,
            artifactize_harness::verdict::Verdict::Red => Self::Red,
        }
    }
}

impl From<crate::runtime::Verdict> for artifactize_harness::verdict::Verdict {
    fn from(verdict: crate::runtime::Verdict) -> Self {
        match verdict {
            crate::runtime::Verdict::Green => Self::Green,
            crate::runtime::Verdict::Red => Self::Red,
        }
    }
}

impl From<artifactize_harness::verdict::Judgment> for ValidatedResult {
    fn from(result: artifactize_harness::verdict::Judgment) -> Self {
        Self {
            verdict: result.verdict.into(),
            issues: result.issues,
            earlier: Default::default(),
        }
    }
}

/// An Agent eval's checked answer: its issues and the verdict artifactize derived from them
/// and the eval's `red_at`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ValidatedResult {
    pub verdict: crate::runtime::Verdict,
    /// Session files from before 0.27 call them findings.
    #[serde(default, alias = "findings", skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<AgentIssue>,
    /// What session files from before findings answered instead, kept readable as history.
    #[serde(flatten)]
    pub earlier: serde_json::Map<String, Value>,
}

impl ValidatedResult {
    /// The answer as a session file saves it.
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).expect("an answer is JSON")
    }

    /// The answer's fields as the model wrote them, for transcripts.
    pub fn fields(&self) -> serde_json::Map<String, Value> {
        let mut fields = self.earlier.clone();
        if !self.issues.is_empty() || fields.is_empty() {
            fields.insert(
                "issues".to_owned(),
                serde_json::to_value(&self.issues).expect("issues are JSON"),
            );
        }
        fields
    }
}

#[cfg(test)]
mod tests;

impl From<ValidatedResult> for crate::store::ExecutionResult {
    fn from(result: ValidatedResult) -> Self {
        Self::Agent {
            verdict: result.verdict,
            issues: result.issues,
        }
    }
}
