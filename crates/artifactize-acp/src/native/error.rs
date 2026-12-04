//! Native driver failures keep their cause until the ACP reply is written.

use artifactize_provider::llm::Code;
use serde_json::{Value, json};

use crate::wire::error::{AUTH_REQUIRED, ErrorData, INTERNAL_ERROR, INVALID_PARAMS};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub(crate) struct Error {
    code: i64,
    message: String,
    data: Option<Box<ErrorData>>,
}

impl Error {
    pub(super) fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: INVALID_PARAMS,
            message: message.into(),
            data: None,
        }
    }

    pub(super) fn reported(code: i64, message: impl Into<String>, data: ErrorData) -> Self {
        Self {
            code,
            message: message.into(),
            data: Some(Box::new(data)),
        }
    }

    pub(super) fn agent(message: impl Into<String>, data: ErrorData) -> Self {
        let code = match data.failure_code() {
            Some(Code::Authentication) => AUTH_REQUIRED,
            Some(Code::Configuration)
                if data
                    .startup_failure_reason
                    .as_deref()
                    .is_none_or(|r| r == "cwd_unavailable") =>
            {
                INVALID_PARAMS
            }
            _ => INTERNAL_ERROR,
        };
        Self::reported(code, message, data)
    }

    pub(super) fn known(message: impl Into<String>, kind: &str) -> Self {
        Self::agent(
            message,
            ErrorData {
                error_kind: Some(kind.to_owned()),
                ..ErrorData::default()
            },
        )
    }

    pub(super) fn frame(&self, id: &Value) -> Value {
        let mut error = json!({"code":self.code, "message":self.message});
        if let Some(data) = &self.data {
            error["data"] = json!(data);
        }
        json!({"jsonrpc":"2.0", "id":id, "error":error})
    }
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Self {
            code: INTERNAL_ERROR,
            message,
            data: None,
        }
    }
}

impl From<&str> for Error {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl From<crate::Problem> for Error {
    fn from(problem: crate::Problem) -> Self {
        use crate::Problem;
        match problem {
            Problem::Rpc(error) => Self::reported(error.code, error.failure.message, error.data),
            Problem::SignedOut { .. } => Self::known(problem.to_string(), "auth_required"),
            Problem::Quota { .. } => Self::known(problem.to_string(), "quota_exhausted"),
            Problem::RateLimit { .. } => Self::known(problem.to_string(), "rate_limited"),
            Problem::LaunchRefused(_) | Problem::TrustRequired(_) => {
                Self::invalid(problem.to_string())
            }
            _ => problem.to_string().into(),
        }
    }
}
