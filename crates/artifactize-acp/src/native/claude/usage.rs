//! Context occupancy follows the latest outer assistant response, not the turn's
//! accumulated billing counters or the responses of subagents.

use artifactize_provider::{
    claude_stream::{Assistant, TurnResult},
    names::ModelId,
};
use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct ContextUsage {
    model: Option<ModelId>,
    size: Option<u64>,
    used: u64,
}

impl ContextUsage {
    pub(super) fn observe_model(&mut self, model: Option<&ModelId>) {
        if let Some(model) = model.filter(|model| model.as_str() != "<synthetic>") {
            self.model = Some(model.clone());
        }
    }

    pub(super) fn assistant(&mut self, assistant: &Assistant) {
        let message = &assistant.message;
        if assistant.parent_tool_use_id.is_some()
            || assistant.error.is_some()
            || message.model.as_ref().is_some_and(|m| m == "<synthetic>")
        {
            return;
        }
        self.observe_model(message.model.as_ref());
        if let Some(usage) = message.usage {
            self.used = [
                usage.input_tokens,
                usage.output_tokens,
                usage.cache_read_input_tokens,
                usage.cache_creation_input_tokens,
            ]
            .into_iter()
            .flatten()
            .fold(0, u64::saturating_add);
        }
    }

    pub(super) fn compacted(&mut self, post_tokens: u64) -> Option<Value> {
        self.used = post_tokens;
        self.update(None)
    }

    pub(super) fn result(&mut self, result: &TurnResult) -> Option<Value> {
        if let Some(size) = self.window(result) {
            self.size = Some(size);
        }
        self.update(result.total_cost_usd)
    }

    fn window(&self, result: &TurnResult) -> Option<u64> {
        let models = result.model_usage.as_ref()?;
        let usage = if let Some(model) = &self.model {
            let model = model.as_str();
            // The assistant can give a bare model ID when the result uses the
            // resolved spelling (e.g. with a `[1m]` suffix). Prefer an exact match.
            models.get(model).or_else(|| {
                models.iter().find_map(|(key, usage)| {
                    (window_variant(model, key) || window_variant(key, model)).then_some(usage)
                })
            })?
        } else if models.len() == 1 {
            models.values().next()?
        } else {
            return None;
        };
        u64::try_from(usage.context_window?)
            .ok()
            .filter(|&size| size > 0)
    }

    fn update(&self, cost: Option<f64>) -> Option<Value> {
        let mut update =
            json!({"sessionUpdate": "usage_update", "used": self.used, "size": self.size?});
        if let Some(amount) = cost {
            update["cost"] = json!({"amount": amount, "currency": "USD"});
        }
        Some(update)
    }
}

fn window_variant(base: &str, candidate: &str) -> bool {
    candidate
        .strip_prefix(base)
        .is_some_and(|suffix| suffix.starts_with('[') && suffix.ends_with(']'))
}
