//! Running the offered tools a CLI's session calls, within the review's budgets.

use rig_core::completion::ToolDefinition;
use serde_json::Value;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::{
    Io, ToolOutput,
    budgets::{Limits, check_deadline},
    error::{Code, Failure},
    verdict::Issues,
};

/// A session's tool runs so far, and whether it may still make any.
pub(crate) struct Calls<'a> {
    tools: &'a [ToolDefinition],
    limits: Limits,
    cancellation: &'a CancellationToken,
    /// Whether tool calls run; the format repair refuses them.
    open: bool,
    count: u64,
}

impl<'a> Calls<'a> {
    pub fn new(
        tools: &'a [ToolDefinition],
        limits: Limits,
        cancellation: &'a CancellationToken,
    ) -> Self {
        Self {
            tools,
            limits,
            cancellation,
            open: true,
            count: 0,
        }
    }

    /// Refuse tools from here on.
    pub fn close(&mut self) {
        self.open = false;
    }

    /// Whether the session may still call a tool.
    pub fn check_open(&self) -> Result<(), Failure> {
        if self.open {
            Ok(())
        } else {
            Err(Issues::repair_tools_disabled())
        }
    }

    /// Run one tool call, counted against `maxToolCalls`.
    pub async fn run(
        &mut self,
        io: &mut impl Io,
        name: &str,
        arguments: Value,
    ) -> Result<ToolOutput, Failure> {
        self.check_open()?;
        self.count = self.count.saturating_add(1);
        if self
            .limits
            .max_tool_calls
            .is_some_and(|limit| self.count > limit)
        {
            return Err(Failure::new(
                Code::ProviderBudgetExceeded,
                "PROVIDER_BUDGET_EXCEEDED: review exceeded its maxToolCalls budget.",
            ));
        }
        let (deadline, cancellation) = (self.limits.deadline, self.cancellation);
        check_deadline(cancellation.is_cancelled(), deadline, Instant::now())?;
        if !self.tools.iter().any(|tool| tool.name == name) {
            return Ok(ToolOutput::error("Unknown registered Agent tool."));
        }
        let invoke = io.invoke(name, arguments, cancellation.clone());
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => Err(Failure::cancelled()),
            _ = tokio::time::sleep_until(deadline) => Err(Failure::timeout()),
            result = invoke => Ok(result),
        }
    }
}
