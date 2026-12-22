//! Review deadlines and limits shared by the two backends.

use crate::error::{Code, Failure};
use std::time::Duration;
use tokio::time::Instant;

/// Millisecond timeouts retain the signed 32-bit external protocol bound.
pub const MAX_TIMEOUT_MS: u64 = 2_147_483_647;

/// The variable that sets an Agent review's deadline, in milliseconds, when its profile sets
/// no `timeout_ms`.
pub const TIMEOUT_VARIABLE: &str = "ARTIFACTIZE_AGENT_TIMEOUT_MS";

/// An Agent review's deadline without `timeout_ms` or [`TIMEOUT_VARIABLE`]: long enough for a
/// careful review of a large Artifact, bounded so an unattended review still ends.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// An Agent review's deadline: the profile's `timeout_ms`, else [`TIMEOUT_VARIABLE`], else
/// [`DEFAULT_TIMEOUT`]. A variable that is not a valid timeout fails the review, naming it.
pub fn timeout(declared: Option<Duration>) -> Result<Duration, Failure> {
    resolve_timeout(declared, crate::platform::variable(TIMEOUT_VARIABLE))
}

/// [`timeout`] using a caller-supplied environment lookup instead of the process environment.
pub fn timeout_with(
    declared: Option<Duration>,
    var: impl FnOnce(&str) -> Option<std::ffi::OsString>,
) -> Result<Duration, Failure> {
    resolve_timeout(declared, var(TIMEOUT_VARIABLE))
}

/// [`timeout`] given the variable's value.
fn resolve_timeout(
    declared: Option<Duration>,
    variable: Option<std::ffi::OsString>,
) -> Result<Duration, Failure> {
    if let Some(declared) = declared {
        return if declared.is_zero() || declared > Duration::from_millis(MAX_TIMEOUT_MS) {
            Err(Failure::new(
                Code::AgentError,
                format!(
                    "Agent timeout must be positive and at most {MAX_TIMEOUT_MS} milliseconds."
                ),
            ))
        } else {
            Ok(declared)
        };
    }
    let Some(value) = variable else {
        return Ok(DEFAULT_TIMEOUT);
    };
    value
        .to_str()
        .and_then(|text| text.trim().parse::<u64>().ok())
        .filter(|ms| (1..=MAX_TIMEOUT_MS).contains(ms))
        .map(Duration::from_millis)
        .ok_or_else(|| {
            Failure::new(
                Code::AgentError,
                format!(
                    "{TIMEOUT_VARIABLE} must be a whole number of milliseconds from 1 to {}, not {value:?}.",
                    MAX_TIMEOUT_MS
                ),
            )
        })
}

/// The budgets as declared (or read back for a follow-up).
#[derive(Debug, Clone, Copy, Default)]
pub struct Budgets {
    pub timeout: Option<Duration>,
    pub max_tokens: Option<u64>,
    pub max_tool_calls: Option<u64>,
}

impl Budgets {
    /// Begin timing before assembling the offered tools.
    pub fn resolve(self) -> Result<Limits, Failure> {
        self.resolve_with(crate::platform::variable)
    }

    /// [`Self::resolve`] using a caller-supplied environment lookup.
    pub fn resolve_with(
        self,
        var: impl FnOnce(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Limits, Failure> {
        let timeout = timeout_with(self.timeout, var)?;
        Ok(Limits {
            timeout,
            deadline: Instant::now() + timeout,
            max_tokens: self.max_tokens,
            max_tool_calls: self.max_tool_calls,
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub timeout: Duration,
    pub deadline: Instant,
    pub max_tokens: Option<u64>,
    pub max_tool_calls: Option<u64>,
}

impl Limits {
    /// Whether a review that used `tokens` so far may go on.
    pub(crate) fn check_tokens(&self, tokens: u64) -> Result<(), Failure> {
        if self.max_tokens.is_some_and(|limit| tokens > limit) {
            return Err(Failure::new(
                Code::ProviderBudgetExceeded,
                "PROVIDER_BUDGET_EXCEEDED: review exceeded its maxTokens budget.",
            ));
        }
        Ok(())
    }
}

pub(crate) fn check_deadline(
    cancelled: bool,
    deadline: Instant,
    now: Instant,
) -> Result<(), Failure> {
    if cancelled {
        Err(Failure::cancelled())
    } else if now >= deadline {
        Err(Failure::timeout())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
