//! Built-in eval/direct providers, strict HTTP backend types, and machine-configured backend names.

use super::identifier;
use serde::{Deserialize, Serialize};

impl From<HttpProvider> for Provider {
    fn from(provider: HttpProvider) -> Self {
        match provider {
            HttpProvider::Codex => Self::Codex,
            HttpProvider::Openai => Self::Openai,
            HttpProvider::Anthropic => Self::Anthropic,
            HttpProvider::Gemini => Self::Gemini,
        }
    }
}

impl TryFrom<Provider> for HttpProvider {
    type Error = String;

    fn try_from(provider: Provider) -> Result<Self, Self::Error> {
        match provider {
            Provider::Codex => Ok(Self::Codex),
            Provider::Openai => Ok(Self::Openai),
            Provider::Anthropic => Ok(Self::Anthropic),
            Provider::Gemini => Ok(Self::Gemini),
            Provider::ClaudeAgent => {
                Err("claude-agent runs through its native CLI, not a direct HTTP provider.".into())
            }
        }
    }
}

pub use artifactize_provider::names::{CustomBackendName, DirectBackend, HttpProvider};

/// A built-in eval/direct provider: one artifactize reaches with a sign-in, an API key, or
/// isolated Claude Code (`claude-agent`). Chat-only ACP agents (including Antigravity) live
/// under `crate::acp` and are never part of `Provider`.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    /// The ChatGPT/Codex account (artifactize login codex).
    Codex,
    /// The user's own Claude Code and its login (claude auth login).
    #[serde(rename = "claude-agent")]
    #[value(name = "claude-agent")]
    ClaudeAgent,
    /// The OpenAI API (OPENAI_API_KEY or a saved key).
    Openai,
    /// The Anthropic API (ANTHROPIC_API_KEY or a saved key).
    Anthropic,
    /// The Gemini API (GEMINI_API_KEY or a saved key).
    Gemini,
}

impl Provider {
    /// In the order Settings → Providers lists them.
    pub const ALL: [Self; 5] = [
        Self::Codex,
        Self::ClaudeAgent,
        Self::Openai,
        Self::Anthropic,
        Self::Gemini,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::ClaudeAgent => "claude-agent",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
            Self::Openai => "openai",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|provider| provider.as_str() == name)
    }
}

impl std::fmt::Display for Provider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Backends that 0.5.0 removed; a declaration naming one fails with its replacements.
const REMOVED_BACKENDS: [&str; 2] = ["chatgpt", "claude"];
/// Chat-only Antigravity backend name, statically rejected in `.artf` eval declarations.
pub(crate) const ANTIGRAVITY_BACKEND: &str = "antigravity";
/// Static refusal message when an eval declaration or override names `antigravity`.
pub(crate) const ANTIGRAVITY_EVAL_REFUSAL: &str = "Antigravity is available for Chat only: Google's consumer plans don't cover automated evaluation and the CLI can't be confined to an eval's tools; use the `gemini` API-key backend";

/// What an Agent profile's `backend` names: a built-in [`Provider`], or a custom provider
/// set up on the machine that runs the eval. The project only declares the name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct Backend(String);

impl Backend {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The built-in provider this names, or `None` for a custom provider.
    pub fn builtin(&self) -> Option<Provider> {
        Provider::named(&self.0)
    }

    /// Statically reject Chat-only `antigravity` in `.artf` declarations and profile overrides.
    /// Other ACP preset names are NOT statically rejected here because v11 users may already
    /// have custom HTTP backends with those names in `providers.json`.
    pub(crate) fn validate_eval(&self) -> Result<(), String> {
        if self.0 == ANTIGRAVITY_BACKEND {
            Err(ANTIGRAVITY_EVAL_REFUSAL.to_owned())
        } else {
            Ok(())
        }
    }

    /// Whether this name is reserved and cannot be used for a custom HTTP provider.
    pub(crate) fn is_reserved_custom(&self) -> bool {
        artifactize_provider::names::is_reserved_custom(&self.0)
    }
}

impl From<Provider> for Backend {
    fn from(provider: Provider) -> Self {
        Self(provider.as_str().to_owned())
    }
}

impl From<HttpProvider> for Backend {
    fn from(provider: HttpProvider) -> Self {
        Self(provider.as_str().to_owned())
    }
}

impl std::str::FromStr for Backend {
    type Err = String;
    fn from_str(name: &str) -> Result<Self, Self::Err> {
        if REMOVED_BACKENDS.contains(&name) {
            return Err(format!(
                r#"backend "{name}" was removed in 0.5.0; use "openai", "anthropic" or "gemini" with an API key, "codex" with a ChatGPT/Codex sign-in, or "claude-agent" with your Claude Code login"#
            ));
        }
        identifier(name, "backend")?;
        Ok(Self(name.to_owned()))
    }
}

impl<'de> Deserialize<'de> for Backend {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

impl std::fmt::Display for Backend {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl From<&DirectBackend> for Backend {
    fn from(direct: &DirectBackend) -> Self {
        Self(direct.as_str().to_owned())
    }
}
