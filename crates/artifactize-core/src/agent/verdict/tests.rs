use super::*;

impl ValidatedResult {
    /// The answer as saved before it becomes a typed result: its verdict and issues.
    pub(crate) fn into_json(self) -> Value {
        serde_json::json!({"verdict": self.verdict, "issues": self.issues})
    }
}
