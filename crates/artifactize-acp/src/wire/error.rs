//! Classified JSON-RPC failures. Only recognized fields leave the wire, redacted and bounded.

use std::collections::BTreeMap;

use artifactize_provider::llm::{Code, Failure};
use serde::{Deserialize, Serialize};

use super::{Problem, StreamRedactor, safe_label};

/// ACP authentication-required error and the standard JSON-RPC error codes we send.
pub(crate) const AUTH_REQUIRED: i64 = -32000;
pub(crate) const METHOD_NOT_FOUND: i64 = -32601;
pub(crate) const INVALID_PARAMS: i64 = -32602;
pub(crate) const INTERNAL_ERROR: i64 = -32603;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcError {
    pub code: i64,
    pub data: ErrorData,
    pub failure: Failure,
}

/// Recognized startup and runtime diagnostics, not arbitrary agent JSON.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ErrorData {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup_failure_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit: Option<RateLimit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_error_info: Option<CodexErrorInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub additional_details: Option<String>,
    // Native app-server code, if the same number has a different meaning in ACP.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_code: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RateLimit {
    pub status: String,
    pub resets_at: Option<i64>,
    pub rate_limit_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum CodexErrorInfo {
    Name(String),
    // The app-server denotes variants with extra fields as {variant: fields}.
    Details(BTreeMap<String, CodexErrorDetail>),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexErrorDetail {
    pub http_status_code: Option<u16>,
}

impl CodexErrorInfo {
    fn code(&self) -> Option<Code> {
        let name = match self {
            Self::Name(name) => name,
            Self::Details(details) => {
                let (name, detail) = details.first_key_value()?;
                match detail.http_status_code {
                    Some(401) => return Some(Code::Authentication),
                    Some(429) => return Some(Code::RateLimit),
                    _ => name,
                }
            }
        };
        Some(match name.as_str() {
            "unauthorized" => Code::Authentication,
            "usageLimitExceeded"
            | "apiKeySpendLimitExceeded"
            | "projectSpendLimitExceeded"
            | "organizationSpendLimitExceeded" => Code::Quota,
            "rateLimitExceeded" => Code::RateLimit,
            "sessionBudgetExceeded" | "contextWindowExceeded" => Code::BudgetExceeded,
            "cyberPolicy" | "bioPolicy" | "misalignmentPolicyViolation" => Code::Refusal,
            "badRequest" | "modelNotFound" => Code::Configuration,
            "serverOverloaded"
            | "httpConnectionFailed"
            | "responseStreamConnectionFailed"
            | "responseStreamDisconnected"
            | "responseTooManyFailedAttempts" => Code::Transient,
            _ => return None,
        })
    }
}

impl ErrorData {
    pub(crate) fn failure_code(&self) -> Option<Code> {
        if let Some(reason) = self.startup_failure_reason.as_deref() {
            return Some(match reason {
                "gateway_signin_required" | "org_pin_mismatch" | "org_config_refused" => {
                    Code::Authentication
                }
                _ => Code::Configuration,
            });
        }
        if let Some(code) = self
            .codex_error_info
            .as_ref()
            .and_then(CodexErrorInfo::code)
        {
            return Some(code);
        }
        Some(match self.error_kind.as_deref()? {
            "auth_required" | "authentication_failed" => Code::Authentication,
            "billing_error" | "quota_exhausted" => Code::Quota,
            "rate_limit" | "rate_limited" => Code::RateLimit,
            "budget_exhausted" | "context_exhausted" => Code::BudgetExceeded,
            "max_turn_requests" => Code::MaxTurnRequests,
            "max_tokens" => Code::MaxTokens,
            "refusal" | "policy_denied" => Code::Refusal,
            "invalid_request" | "bad_request" => Code::Configuration,
            "transport_lost" | "overloaded" | "server_error" => Code::Transient,
            "internal_error" | "provider_error" | "structured_output_retries" => {
                Code::ProviderError
            }
            _ => return None,
        })
    }

    fn redact(&mut self, safe: impl Fn(&str) -> String) {
        for text in [
            &mut self.startup_failure_reason,
            &mut self.error_kind,
            &mut self.message,
            &mut self.additional_details,
        ]
        .into_iter()
        .flatten()
        {
            *text = safe(text);
        }
        if let Some(rate) = &mut self.rate_limit {
            rate.status = safe(&rate.status);
            rate.rate_limit_type = rate.rate_limit_type.as_deref().map(&safe);
        }
        if let Some(info) = &mut self.codex_error_info {
            match info {
                CodexErrorInfo::Name(name) => *name = safe(name),
                CodexErrorInfo::Details(details) => {
                    // The protocol has one variant name; keep only that entry.
                    *details = std::mem::take(details)
                        .into_iter()
                        .take(1)
                        .map(|(name, detail)| (safe(&name), detail))
                        .collect();
                }
            }
        }
    }
}

#[derive(Deserialize)]
pub(super) struct RawRpcError<'a> {
    code: i64,
    #[serde(default)]
    message: String,
    #[serde(borrow)]
    data: Option<&'a serde_json::value::RawValue>,
}

#[derive(Debug)]
pub(super) struct ReceivedError {
    code: i64,
    message: String,
    data: ErrorData,
    legacy_detail: String,
}

impl RawRpcError<'_> {
    pub(super) fn normalize(self, redactor: &StreamRedactor) -> ReceivedError {
        let safe = |text: &str| safe_label(redactor, text);
        let mut data: ErrorData = self
            .data
            .and_then(|raw| serde_json::from_str(raw.get()).ok())
            .unwrap_or_default();
        data.redact(safe);
        ReceivedError {
            code: self.code,
            message: display_text(&safe(self.message.trim())),
            data,
            legacy_detail: self.data.map_or_else(String::new, |raw| safe(raw.get())),
        }
    }
}

impl ReceivedError {
    pub(super) fn classify(
        self,
        agent: &str,
        auth_hint: &str,
        method: &str,
        redactor: &StreamRedactor,
    ) -> Problem {
        let safe = |text: &str| safe_label(redactor, text);
        let Self {
            code: rpc_code,
            message,
            data,
            legacy_detail,
        } = self;
        let fallback = || format!("{agent} rejected ACP {method} (error {rpc_code}).");
        let detail = data
            .additional_details
            .as_deref()
            .or(data.message.as_deref());
        let concise = || match detail {
            Some(detail)
                if !detail.is_empty() && detail != message && !message.contains(detail) =>
            {
                if message.is_empty() || message.eq_ignore_ascii_case("internal error") {
                    display_text(detail)
                } else {
                    display_text(&safe(&format!("{message}: {detail}")))
                }
            }
            _ if !message.is_empty() => message.clone(),
            _ => fallback(),
        };
        let classified = if rpc_code == AUTH_REQUIRED {
            Some(Code::Authentication)
        } else {
            data.failure_code()
        };
        let failure = if let Some(code) = classified {
            let mut text = concise();
            if code == Code::Authentication && !auth_hint.is_empty() && !text.contains(auth_hint) {
                text = safe(&format!("{text} {auth_hint}"));
            }
            Failure::new(code, text)
        } else if let Some(problem) = Problem::classify_text(
            agent,
            auth_hint,
            &format!("{rpc_code} {message} {legacy_detail}"),
        ) {
            Failure::from(problem)
        } else {
            let code = if rpc_code == INVALID_PARAMS || rpc_code == METHOD_NOT_FOUND {
                Code::Configuration
            } else {
                Code::ProviderError
            };
            Failure::new(code, concise())
        };
        Problem::Rpc(Box::new(RpcError {
            code: rpc_code,
            data,
            failure,
        }))
    }
}

fn display_text(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}
