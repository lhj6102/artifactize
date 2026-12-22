//! Token counters as every backend records them.

use std::collections::BTreeMap;

/// JavaScript JSON clients can represent integers through 2^53 − 1 exactly.
const MAX_SAFE_JSON_INTEGER: u64 = (1 << 53) - 1;

/// One response's token counters. `input` is what the provider did not read from its cache.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub cache_write_1h: Option<u64>,
    pub reasoning: Option<u64>,
}

impl Counters {
    /// The input as other backends count it: uncached input with cache reads and writes.
    fn input_total(&self) -> Option<u64> {
        self.input.map(|uncached| {
            uncached
                .saturating_add(self.cache_read.unwrap_or(0))
                .saturating_add(self.cache_write.unwrap_or(0))
        })
    }

    /// Every token of the response, as `maxTokens` counts them.
    pub fn total(&self) -> u64 {
        self.input_total()
            .unwrap_or(0)
            .saturating_add(self.output.unwrap_or(0))
    }

    /// The counters an attempt records, named as for every backend.
    pub fn usage(&self) -> BTreeMap<String, u64> {
        [
            ("inputTokens", self.input_total()),
            ("outputTokens", self.output),
            ("totalTokens", self.input.map(|_| self.total())),
            ("cacheReadTokens", self.cache_read),
            ("cacheWriteTokens", self.cache_write),
            ("cacheWrite1hTokens", self.cache_write_1h),
            ("reasoningTokens", self.reasoning),
        ]
        .into_iter()
        .filter_map(|(name, value)| {
            value
                .filter(|value| *value <= MAX_SAFE_JSON_INTEGER)
                .map(|value| (name.to_owned(), value))
        })
        .collect()
    }
}
