//! The one rule for server text that is about to be shown, saved or logged while a request
//! carried a credential (a bearer token, an API key): a store, provider or proxy may echo the
//! credential back, whole or split, inside an error. Control characters go first (so a split
//! cannot be rejoined by dropping them afterwards), then text holding any piece of a
//! credential is withheld whole, and only then is the rest clipped.

/// Consecutive characters of a credential that count as a piece of it. Eight characters of a
/// random token are already too many to guess from, while shorter runs (a `sk-` prefix, a common
/// word) occur in ordinary error text and would withhold harmless messages.
const PIECE: usize = 8;

/// What is shown instead of server text that held part of a credential.
pub const WITHHELD: &str = "[withheld: it contained part of the credential sent]";

/// `text` from a server, safe to show: no control characters, no piece of `secrets`, at most
/// `max_chars` characters.
pub fn server_text(text: &str, secrets: &[&str], max_chars: usize) -> String {
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    if secrets.iter().any(|secret| holds_piece(&text, secret)) {
        return WITHHELD.to_owned();
    }
    text.chars().take(max_chars).collect()
}

/// `text` contains `PIECE` consecutive characters of `secret` (all of a shorter one).
fn holds_piece(text: &str, secret: &str) -> bool {
    let secret: Vec<char> = secret.chars().filter(|c| !c.is_control()).collect();
    if secret.is_empty() {
        return false;
    }
    let size = PIECE.min(secret.len());
    secret
        .windows(size)
        .any(|piece| text.contains(&piece.iter().collect::<String>()))
}

#[cfg(test)]
mod tests;

mod stream;
pub use stream::{REDACTED, StreamRedactor};

/// Managed credentials. A consumer can scrub text and payloads without exposing their values.
#[derive(Clone, Default)]
pub struct Inventory(Vec<String>);

impl Inventory {
    /// Read the credentials of this profile without authenticating, refreshing, or initiating HTTP.
    pub fn read(
        providers: Option<&crate::auth::Location>,
        codex: Option<&crate::auth::Location>,
    ) -> Self {
        Self::new(
            crate::auth::providers::secret_values(providers)
                .chain(crate::auth::codex::secret_values(codex)),
        )
    }

    pub fn new(values: impl IntoIterator<Item = String>) -> Self {
        let mut secrets = Self::default();
        for value in values {
            secrets.include(value);
        }
        secrets
    }

    pub fn include(&mut self, value: String) {
        if !value.is_empty() && !self.0.contains(&value) {
            self.0.push(value);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn merge(&mut self, other: Self) {
        for value in other.0 {
            self.include(value);
        }
    }

    /// Include additional caller-owned secrets without taking ownership of their source.
    pub fn stream_with(&self, additional: impl IntoIterator<Item = String>) -> StreamRedactor {
        StreamRedactor::new(self.0.iter().cloned().chain(additional))
    }

    pub fn stream(&self) -> StreamRedactor {
        self.stream_with(std::iter::empty())
    }

    pub fn contains(&self, text: &str) -> bool {
        self.0.iter().any(|secret| text.contains(secret))
    }

    pub fn scrub(&self, text: &str) -> String {
        if !self.contains(text) {
            return text.to_owned();
        }
        self.stream().redact_all(text)
    }

    pub fn diagnostic(&self, text: &str, max_chars: usize) -> String {
        server_text(
            text,
            &self.0.iter().map(String::as_str).collect::<Vec<_>>(),
            max_chars,
        )
    }

    /// Scrub string values and object keys before an external JSON payload crosses a boundary.
    pub fn scrub_json(&self, value: &mut serde_json::Value) -> bool {
        use serde_json::Value;
        match value {
            Value::String(text) if self.contains(text) => {
                *text = self.scrub(text);
                true
            }
            Value::Array(items) => {
                let mut changed = false;
                for item in items {
                    changed |= self.scrub_json(item);
                }
                changed
            }
            Value::Object(fields) => {
                let mut changed = false;
                let mut suspect = Vec::new();
                for (key, value) in fields.iter_mut() {
                    changed = self.scrub_json(value) || changed;
                    if self.contains(key) {
                        suspect.push(key.clone());
                    }
                }
                for key in suspect {
                    let value = fields
                        .remove(&key)
                        .expect("observed field is still present");
                    fields.entry(self.scrub(&key)).or_insert(value);
                    changed = true;
                }
                changed
            }
            _ => false,
        }
    }

    /// Check typed payloads (including decoded structured strings) without logging them or
    /// asking a caller to enumerate provider-specific fields.
    pub(crate) fn scrub_typed<T: serde::Serialize + serde::de::DeserializeOwned>(
        &self,
        item: &mut T,
    ) -> Result<bool, serde_json::Error> {
        if self.is_empty() {
            return Ok(false);
        }
        let mut value = serde_json::to_value(&*item)?;
        if self.scrub_json(&mut value) {
            *item = serde_json::from_value(value)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}
