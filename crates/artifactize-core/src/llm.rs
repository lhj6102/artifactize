//! Verify's backend selection and compatibility records; HTTP transport lives in provider.

mod api;
pub mod claude_agent;
pub(crate) mod delivery;
pub mod models;
pub(crate) mod stdio_mcp;
#[cfg(test)]
pub(crate) mod tests;

use artifactize_provider::{auth::Location, llm as http};
use rig_core::completion::{CompletionRequest, CompletionResponse};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

use crate::{
    agent::error::{Code, Failure},
    auth::storage::Tokens,
    config::{Backend, DirectBackend, HttpProvider, ModelId, Provider},
};
pub use api::{Api, EndpointApi};
use http::HttpRoute;
pub use http::codex;
pub use http::{TestEndpoint, Turn, active_test_endpoint, variable_endpoint, variable_endpoint_in};

pub fn base_url_variable(provider: Provider) -> Option<&'static str> {
    HttpProvider::try_from(provider)
        .ok()
        .map(http::base_url_variable)
}
pub fn test_endpoint(provider: Provider) -> Result<Option<TestEndpoint>, String> {
    match HttpProvider::try_from(provider) {
        Ok(provider) => http::test_endpoint(provider),
        Err(_) => Ok(None),
    }
}

pub(crate) fn codex_location(
    state: Option<&Path>,
    repo: Option<&Path>,
) -> Result<Location, String> {
    crate::auth::writable_credential_location(state, repo, Tokens::Codex)
}

/// Where a provider's requests go: its API, its root and its key.
/// Evals never admit ACP Chat agents (`C-EVAL-ARTIFACTIZE-DRIVEN`).
pub(crate) enum Route {
    ClaudeAgent,
    Http(HttpRoute),
}

/// Resolve `backend` on this machine: a built-in eval/direct provider, or the custom HTTP
/// provider `state` saved under that name. `purpose` completes a missing-key error; a missing
/// Reject Chat-only ACP backends before an Agent eval execution is claimed or counted
/// (`C-EVAL-ARTIFACTIZE-DRIVEN`).
pub(crate) fn validate_eval_backend(
    backend: &Backend,
    state: Option<&Path>,
    repo: Option<&Path>,
) -> Result<(), String> {
    backend.validate_eval()?;
    if backend.builtin().is_none()
        && !provider_registered(backend, state, repo)?
        && crate::acp::catalog::is_chat_agent(backend.as_str(), state, repo)
    {
        return Err(format!(
            r#""{backend}" is a Chat-only ACP agent, not an eval backend."#
        ));
    }
    Ok(())
}

/// provider or key is an authentication failure. If an unknown name matches a Chat-only ACP
/// agent, returns a targeted Chat-only diagnostic.
pub(crate) fn route(
    backend: &Backend,
    state: Option<&Path>,
    repo: Option<&Path>,
    purpose: &str,
) -> Result<Route, Failure> {
    if let Err(refusal) = backend.validate_eval() {
        return Err(Failure::from(refusal));
    }
    let missing = |message: String| Failure::new(Code::Authentication, message);
    let direct = match backend.builtin() {
        Some(Provider::ClaudeAgent) => return Ok(Route::ClaudeAgent),
        Some(provider) => DirectBackend::Builtin {
            provider: provider.try_into().expect("direct HTTP provider"),
        },
        None => DirectBackend::Custom {
            name: backend.as_str().parse()?,
        },
    };
    let location = crate::auth::credential_location(state, repo, Tokens::Providers);
    if let Some(route) =
        HttpRoute::resolve(&direct, location.as_ref().map_err(String::as_str), purpose)?
    {
        return Ok(Route::Http(route));
    }
    if crate::acp::catalog::is_chat_agent(backend.as_str(), state, repo) {
        return Err(missing(format!(
            r#""{backend}" is a Chat-only ACP agent, not an eval backend."#
        )));
    }
    Err(missing(format!(
        "No provider named {backend} is set up on this machine; add it in Settings → Providers or with `artifactize provider add {backend}`."
    )))
}

fn provider_registered(
    backend: &Backend,
    state: Option<&Path>,
    repo: Option<&Path>,
) -> Result<bool, String> {
    let listed = crate::auth::providers::list(state, repo)?;
    Ok(listed.custom.contains_key(backend.as_str()))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attempt {
    #[serde(default)]
    pub turn: usize,
    #[serde(default)]
    pub attempt: usize,
    #[serde(default)]
    pub usage: http::Usage,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<Code>,
}

impl From<http::Code> for Code {
    fn from(code: http::Code) -> Self {
        match code {
            http::Code::Authentication => Self::Authentication,
            http::Code::Quota => Self::Quota,
            http::Code::RateLimit => Self::RateLimit,
            http::Code::Transient => Self::Transient,
            http::Code::Timeout => Self::Timeout,
            http::Code::Cancelled => Self::Cancelled,
            http::Code::BudgetExceeded => Self::ProviderBudgetExceeded,
            http::Code::DegenerateOutput => Self::DegenerateOutput,
            http::Code::ProviderError => Self::ProviderError,
            http::Code::Configuration => Self::AgentError,
        }
    }
}

impl From<http::Failure> for Failure {
    fn from(failure: http::Failure) -> Self {
        let code = failure.code.into();
        let message = failure_message(code, failure.message);
        Self {
            code,
            message,
            output_failed: failure.output_failed,
        }
    }
}

fn failure_message(code: Code, message: String) -> String {
    match code {
        Code::Cancelled => Failure::cancelled().message,
        Code::Timeout => Failure::timeout().message,
        Code::ProviderBudgetExceeded if message == http::driver::TOKEN_BUDGET => {
            "PROVIDER_BUDGET_EXCEEDED: review exceeded its maxTokens budget.".into()
        }
        Code::ProviderBudgetExceeded if message == http::driver::TOOL_BUDGET => {
            "PROVIDER_BUDGET_EXCEEDED: review exceeded its maxToolCalls budget.".into()
        }
        _ => message.replace("past the request deadline.", "past the review deadline."),
    }
}

impl From<http::Attempt> for Attempt {
    fn from(raw: http::Attempt) -> Self {
        let code = raw.error_code.map(Code::from);
        Self {
            turn: raw.turn,
            attempt: raw.attempt,
            usage: raw.usage,
            error: raw
                .error
                .map(|message| code.map_or(message.clone(), |code| failure_message(code, message))),
            error_code: code,
        }
    }
}

pub struct Client(pub(crate) http::Client);

impl Client {
    #[doc(hidden)]
    pub fn from_openai(
        model: Box<rig_core::Model<rig_core::providers::openai::responses_api::wire::Responses>>,
        key: String,
    ) -> Self {
        Self(http::Client::from_openai(model, key))
    }

    pub fn new(
        backend: &Backend,
        model: &ModelId,
        state: &Path,
        repo: &Path,
    ) -> Result<Self, Failure> {
        match route(backend, Some(state), Some(repo), "for this Agent backend")? {
            Route::Http(route) => Self::at(route, model, state, repo),
            Route::ClaudeAgent => Err(Failure::new(
                Code::AgentError,
                "Unsupported client backend: claude-agent runs reviews through Claude Code.",
            )),
        }
    }

    pub(crate) fn at(
        route: HttpRoute,
        model: &ModelId,
        state: &Path,
        repo: &Path,
    ) -> Result<Self, Failure> {
        let location =
            if route.api() == http::Api::Codex && crate::auth::codex::auth_file().is_none() {
                codex_location(Some(state), Some(repo))
            } else {
                crate::auth::credential_location(Some(state), Some(repo), Tokens::Codex)
            };
        Ok(Self(http::Client::at(route, model, location)?))
    }

    pub fn api(&self) -> Api {
        self.0.api().into()
    }

    pub fn parameters(
        api: Api,
        reasoning: Option<&str>,
        session: &crate::types::SessionId,
    ) -> Result<Value, String> {
        if let Some(reasoning) = reasoning {
            api.validate_reasoning(reasoning)?;
        }
        Ok(Self::chat_parameters(api, reasoning, session))
    }

    pub(crate) fn chat_parameters(
        api: Api,
        reasoning: Option<&str>,
        session: &crate::types::SessionId,
    ) -> Value {
        if let Some(api) = api.http() {
            return http::Client::parameters_unchecked(api, reasoning, session.as_str());
        }
        let mut value = json!({"thinking":"adaptive", "thinkingDisplay":"summarized"});
        if let Some(effort) = reasoning {
            value["effort"] = json!(effort);
        }
        value
    }

    pub fn output_format(api: Api, parameters: &mut Value, schema: Value) {
        if let Some(api) = api.http() {
            http::Client::output_format(api, parameters, "artifactize_verdict", schema);
        } else {
            parameters["jsonSchema"] = schema;
        }
    }

    pub async fn turn(
        &self,
        request: &CompletionRequest,
        turn: Turn<'_>,
        attempts: &mut Vec<Attempt>,
    ) -> Result<CompletionResponse, Failure> {
        self.turn_observed(request, turn, attempts, &mut |_| {})
            .await
    }

    pub async fn turn_observed(
        &self,
        request: &CompletionRequest,
        turn: Turn<'_>,
        attempts: &mut Vec<Attempt>,
        observe: &mut impl FnMut(crate::agent::session::Delivery),
    ) -> Result<CompletionResponse, Failure> {
        let mut transported = Vec::new();
        let result = self
            .0
            .turn_observed(request, turn, &mut transported, &mut |event| {
                observe(event.into())
            })
            .await;
        attempts.extend(transported.into_iter().map(Attempt::from));
        Ok(result?)
    }
}
