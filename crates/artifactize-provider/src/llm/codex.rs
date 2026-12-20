//! The `codex` backend: the Codex Responses endpoint with ChatGPT/Codex sign-in
//! credentials, the way Pi's `openai-codex` provider calls it
//! (pi-mono `packages/ai/src/api/openai-codex-responses.ts`).
//!
//! rig's ChatGPT dialect speaks the Codex request contract: an always-streamed
//! Responses turn with `store:false`, encrypted reasoning replay, function tools, all
//! system messages as top-level `instructions`, and an event stream that may name no
//! content type. artifactize adds the headers Pi sends (`OpenAI-Beta`, an event-stream
//! `accept`, its own `originator` and user agent, the ChatGPT account), and drops
//! rig's default instructions so the review's own system prompt is the only one.
//!
//! Every request of one review carries the review's session id, as `prompt_cache_key`
//! and as the `session-id` header the backend keys its prompt cache on. rig 0.43 sends a
//! fresh `session_id` per request instead (0xPlaygrounds/rig#2719), which artifactize
//! turns off.

use reqwest::StatusCode;
use rig_core::{
    Model,
    completion::CompletionRequest,
    http_client::Builder,
    providers::{
        chatgpt,
        openai::{
            self,
            wire::{CallerIdentity, DialectHooks},
        },
    },
};
mod output;
pub(crate) use output::Responses;

use super::error_body::Body;
use crate::auth::codex::{self as auth, ORIGINATOR};

/// The Codex API root; requests go to `<root>/responses` and `<root>/models`.
pub const BASE_URL: &str = "https://chatgpt.com/backend-api/codex";

/// The Codex backend filters its model catalog by client version. artifactize asks
/// for the catalog of the Codex release whose Responses protocol it follows.
pub const CLIENT_VERSION: &str = "0.169.0";

/// The window a review's context is kept within: 500,000 tokens, the Codex catalog's
/// `context_window` for its Sol models (2026-12-20). Every model accepts up to its
/// `max_context_window` (872,000), and a review's whole evidence is worth keeping as long
/// as it fits; the 272,000 the catalog states for the other models is Codex's own default.
const CONTEXT_WINDOW: u64 = 500_000;
/// Codex compacts a context at 90% of its window
/// (codex-rs `ModelInfo::auto_compact_token_limit`), leaving room for the turn's next results.
const COMPACT_PERCENT: u64 = 90;
const PERCENT: u64 = 100;
/// Experiment only (#641): a lower threshold, to measure compaction on ordinary reviews.
pub const COMPACT_THRESHOLD_VARIABLE: &str = "ARTIFACTIZE_CODEX_COMPACT_THRESHOLD";

static HOOKS: DialectHooks = DialectHooks {
    default_endpoint: None,
    model_route: None,
    completion_envelope: Some(envelope),
    modality_envelope: None,
};

fn envelope(_: &openai::OpenAIConfig, request: &CompletionRequest, builder: Builder) -> Builder {
    let builder = builder
        .header("OpenAI-Beta", "responses=experimental")
        .header("accept", "text/event-stream");
    // TODO: once rig ships `OpenAIConfig::with_session_id` (0xPlaygrounds/rig#2722), pin
    // the session there and drop this header and the `session_ids` override in `model`.
    match session(request) {
        Some(session) => builder.header("session-id", session),
        None => builder,
    }
}

/// The review's session id: the request's `prompt_cache_key` ([`super::Client::parameters`]).
fn session(request: &CompletionRequest) -> Option<&str> {
    request
        .additional_params
        .as_ref()?
        .get("prompt_cache_key")?
        .as_str()
}

/// `artifactize/<version> (<os> <arch>; artifactize)`, the shape rig gives gateways.
pub fn user_agent() -> String {
    format!(
        "artifactize/{} ({}; {ORIGINATOR})",
        env!("CARGO_PKG_VERSION"),
        crate::platform::label(),
    )
}

pub struct Codex {
    model: crate::names::ModelId,
    /// The validated API root; text only where the HTTP adapter wants it.
    base: reqwest::Url,
    location: Result<crate::auth::Location, String>,
    env: crate::platform::Env,
    http: reqwest::Client,
    /// Keep used and rotated credentials protected even after a later rotation removes them.
    known: std::sync::Mutex<crate::secret::Inventory>,
}

impl Codex {
    pub(super) fn new(
        model: &crate::names::ModelId,
        base: reqwest::Url,
        location: Result<crate::auth::Location, String>,
        env: crate::platform::Env,
    ) -> Result<Self, String> {
        Ok(Self {
            model: model.clone(),
            base,
            location,
            env,
            http: super::http_client()?,
            known: std::sync::Mutex::default(),
        })
    }

    pub(super) fn known(&self) -> crate::secret::Inventory {
        self.known.lock().expect("known credentials lock").clone()
    }

    /// The rendered tokens past which the backend compacts a request's context.
    fn compact_threshold(&self) -> u64 {
        self.env
            .var_text(COMPACT_THRESHOLD_VARIABLE)
            .and_then(|value| value.parse().ok())
            .filter(|threshold| *threshold > 0)
            .unwrap_or(CONTEXT_WINDOW * COMPACT_PERCENT / PERCENT)
    }

    /// The Responses model for one turn, with credentials read (and refreshed) now, sending
    /// `compaction` in place of the messages it stands for.
    /// Callers must never print or log the token it carries.
    pub(super) async fn model(
        &self,
        compaction: Option<&super::compaction::Compaction>,
    ) -> Result<Model<Responses>, auth::TokenError> {
        let location = self.location.as_ref().map_err(String::as_str);
        let before = crate::secret::Inventory::read_in(None, &self.env);
        self.known
            .lock()
            .expect("known credentials lock")
            .merge(before);
        let token = auth::access_token_in(location, &self.env).await?;
        {
            let mut known = self.known.lock().expect("known credentials lock");
            known.include(token.access_token.clone());
            if let Some(refresh) = token.refresh_token {
                known.include(refresh);
            }
        }
        let mut dialect = chatgpt::DIALECT;
        dialect.quirks.hooks = Some(&HOOKS);
        // No fresh `session_id` per request, which the backend's cache ignores; the
        // envelope sends the review's `session-id` instead.
        if let Some(identity) = &mut dialect.quirks.identity {
            identity.session_ids = false;
        }
        let mut config = openai::OpenAIConfig::with_key(&dialect, token.access_token)
            .with_base_url(self.base.as_str().trim_end_matches('/'))
            .with_account_id(token.account_id.to_string());
        config.instructions = None;
        config.identity = Some(CallerIdentity {
            originator: ORIGINATOR.into(),
            user_agent: user_agent(),
        });
        let model = config
            .connect(super::delivery::Tap::new(self.http.clone()))
            .responses(self.model.as_str());
        Ok(Model::new(
            Responses {
                wire: model.wire,
                compact_threshold: self.compact_threshold(),
                compaction: compaction.cloned(),
            },
            model.transport,
        ))
    }
}

/// The known model catalog fields. Maps retain last duplicate values, while absent/null
/// or wrong-typed optional fields preserve the picker's existing skip/default behavior.
#[derive(Default)]
struct ModelCatalog {
    models: crate::json::Optional<Vec<crate::json::Optional<crate::json::Object<PickerModel>>>>,
}
#[derive(Default)]
struct PickerModel {
    visibility: crate::json::Optional<String>,
    slug: crate::json::Optional<String>,
    display_name: crate::json::Optional<String>,
    supported_reasoning_levels: crate::json::Optional<Vec<crate::json::Optional<PickerEffort>>>,
    default_reasoning_level: crate::json::Optional<String>,
}
#[derive(serde::Deserialize)]
struct PickerEffort {
    effort: String,
}
impl<'de> serde::Deserialize<'de> for ModelCatalog {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct CatalogVisitor;
        impl<'de> serde::de::Visitor<'de> for CatalogVisitor {
            type Value = ModelCatalog;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a model catalog object")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                mut map: M,
            ) -> Result<Self::Value, M::Error> {
                let mut catalog = ModelCatalog::default();
                while let Some(field) = map.next_key::<String>()? {
                    if field == "models" {
                        catalog.models = map.next_value()?;
                    } else {
                        map.next_value::<crate::json::Ignored>()?;
                    }
                }
                Ok(catalog)
            }
        }
        deserializer.deserialize_map(CatalogVisitor)
    }
}
impl<'de> serde::Deserialize<'de> for PickerModel {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ModelVisitor;
        impl<'de> serde::de::Visitor<'de> for ModelVisitor {
            type Value = PickerModel;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a picker model object")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                mut map: M,
            ) -> Result<Self::Value, M::Error> {
                let mut model = PickerModel::default();
                while let Some(field) = map.next_key::<String>()? {
                    match field.as_str() {
                        "visibility" => model.visibility = map.next_value()?,
                        "slug" => model.slug = map.next_value()?,
                        "display_name" => model.display_name = map.next_value()?,
                        "supported_reasoning_levels" => {
                            model.supported_reasoning_levels = map.next_value()?
                        }
                        "default_reasoning_level" => {
                            model.default_reasoning_level = map.next_value()?
                        }
                        _ => {
                            map.next_value::<crate::json::Ignored>()?;
                        }
                    }
                }
                Ok(model)
            }
        }
        deserializer.deserialize_map(ModelVisitor)
    }
}
fn picker_models(data: &[u8]) -> Result<Vec<super::models::ListedModel>, String> {
    let invalid = || "Invalid Codex models response.".to_owned();
    let crate::json::Object(catalog): crate::json::Object<ModelCatalog> =
        serde_json::from_slice(data).map_err(|_| invalid())?;
    catalog
        .models
        .0
        .ok_or_else(invalid)?
        .into_iter()
        .filter_map(|model| model.0.map(|crate::json::Object(model)| model))
        .filter(|model| model.visibility.0.as_deref() == Some("list"))
        .map(|model| {
            let slug: crate::names::ModelId = model
                .slug
                .0
                .and_then(|slug| slug.parse().ok())
                .ok_or_else(invalid)?;
            let name = model.display_name.0.unwrap_or_else(|| slug.to_string());
            let efforts = model
                .supported_reasoning_levels
                .0
                .into_iter()
                .flatten()
                .filter_map(|value| value.0.map(|level| level.effort));
            Ok(super::models::ListedModel::new(slug, name)
                .with_efforts(efforts, model.default_reasoning_level.0))
        })
        .collect()
}

/// The account's Codex models that the Codex picker lists (`visibility: "list"`), in
/// server order, from `GET <root>/models?client_version=…` as the Codex CLI asks.
pub(super) async fn models(
    base: &reqwest::Url,
    location: Result<&crate::auth::Location, &str>,
    current: impl Fn() -> crate::secret::Inventory,
) -> Result<Vec<super::models::ListedModel>, String> {
    let token = auth::access_token(location)
        .await
        .map_err(|error| current().scrub(&error.message))?;
    let inventory = || {
        let mut managed = current();
        managed.include(token.access_token.clone());
        if let Some(refresh) = &token.refresh_token {
            managed.include(refresh.clone());
        }
        managed
    };
    let base = base.as_str().trim_end_matches('/');
    let response = super::http_client()
        .map_err(|error| inventory().scrub(&error))?
        .get(format!("{base}/models?client_version={CLIENT_VERSION}"))
        .bearer_auth(&token.access_token)
        .header("ChatGPT-Account-Id", token.account_id.as_str())
        .header("originator", ORIGINATOR)
        .header(reqwest::header::USER_AGENT, user_agent())
        .timeout(super::models::LIST_TIMEOUT)
        .send()
        .await
        .map_err(|_| inventory().scrub("Codex model listing failed; check your connection."))?;
    let status = response.status();
    let data = response.bytes().await.unwrap_or_default();
    let managed = inventory();
    if !status.is_success() {
        // Provider error payloads vary by endpoint; the success catalog has a known shape.
        let body = Body::parse(&data);
        let now = auth::now().ok();
        // The provider's text answers a request that carried the access token: the whole,
        // unclipped text is checked before anything is cut.
        let text = managed.diagnostic(
            &describe_text(
                Some(status),
                body.as_ref(),
                || "Codex model listing failed.".to_owned(),
                now,
                &managed,
            ),
            super::MAX_DIAGNOSTIC_CHARS,
        );
        return Err(if text == crate::secret::WITHHELD {
            managed.scrub(&format!(
                "Codex model listing failed (HTTP {}): {text}",
                status.as_u16()
            ))
        } else {
            text
        });
    }
    picker_models(&data)
        .map(|models| super::models::scrub_models(models, &managed))
        .map_err(|error| managed.scrub(&error))
}

/// A Codex provider error as text, cleaned for a terminal but not clipped: callers decide
/// what of it may be shown ([`crate::secret::server_text`]) before cutting it.
pub(super) fn diagnostic_text(
    status: Option<StatusCode>,
    body: Option<&Body>,
    fallback: impl FnOnce() -> String,
    now: Option<auth::Timestamp>,
    managed: &crate::secret::Inventory,
) -> String {
    if body.is_none() {
        return fallback();
    }
    describe_text(status, body, fallback, now, managed)
}

/// The wait before a usage limit resets is shown in whole minutes, rounded up.
const SECONDS_PER_MINUTE: u64 = 60;

/// A bounded message with the provider's code, an HTTP status, and what to do next:
/// usage limits name the plan and when they reset, as Pi words them, and rejected
/// credentials say how to sign in again.
#[cfg(test)]
fn describe(
    status: Option<StatusCode>,
    body: Option<&Body>,
    fallback: &str,
    now: Option<auth::Timestamp>,
) -> String {
    describe_text(
        status,
        body,
        || fallback.to_owned(),
        now,
        &Default::default(),
    )
    .chars()
    .take(super::MAX_DIAGNOSTIC_CHARS)
    .collect()
}

/// [`describe`] before clipping.
fn describe_text(
    status: Option<StatusCode>,
    body: Option<&Body>,
    fallback: impl FnOnce() -> String,
    now: Option<auth::Timestamp>,
    managed: &crate::secret::Inventory,
) -> String {
    let fields = body.map(Body::codex_fields);
    let code = fields.and_then(super::error_body::Fields::code);
    let mut message = if body.is_some_and(|body| body.usage_limit(status)) {
        let plan = fields.and_then(|fields| fields.plan_type.0.as_deref());
        // Check server text before normalizing its spelling; lowercasing can mask a token.
        if plan.is_some_and(|plan| managed.contains_piece(plan)) {
            return crate::secret::WITHHELD.to_owned();
        }
        let plan = plan
            .map(|plan| format!(" ({} plan)", plan.to_lowercase()))
            .unwrap_or_default();
        let reset = fields
            .and_then(|fields| fields.resets_at.0)
            .zip(now)
            .map(|(at, now)| {
                format!(
                    " Try again in ~{} min.",
                    at.saturating_since(now)
                        .as_secs()
                        .div_ceil(SECONDS_PER_MINUTE)
                )
            })
            .unwrap_or_default();
        format!("You have hit your ChatGPT usage limit{plan}.{reset}")
    } else {
        body.and_then(Body::codex_message)
            .map_or_else(fallback, str::to_owned)
    };
    if let Some(code) = code {
        message = format!("{code}: {message}");
    }
    if let Some(status) = status {
        message.push_str(&format!(" (HTTP {})", status.as_u16()));
    }
    if matches!(
        status,
        Some(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
    ) {
        message.push_str(" Sign in again with `codex login`.");
    }
    super::clean_text(&message)
}

#[cfg(test)]
mod live_tests;
#[cfg(test)]
mod tests;
