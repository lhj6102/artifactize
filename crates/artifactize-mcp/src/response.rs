//! Structured MCP response encoding and limits.
use artifactize_core::types::RunId;
use artifactize_core::{auth::ManagedSecrets, verify_tools::Error};
use rmcp::{
    ErrorData,
    model::{
        CallToolResult, ContentBlock, JsonObject, ReadResourceResult, Resource, ResourceContents,
    },
};
use serde_json::json;

/// Both mirrors count; reserve 1 KiB for JSON-RPC framing under the 64 KiB public cap.
const RESPONSE_BYTES: usize = 63 * 1024;
/// Operational errors are readable diagnostics, not unbounded owner output.
pub(super) const ERROR_CHARS: usize = 2048;

pub(super) fn credential_inventory_error(_: String) -> ErrorData {
    // The underlying error could name a path we cannot check for credentials.
    ErrorData::internal_error(Error::CredentialInventory.to_string(), None)
}

pub(super) fn encode<T: serde::Serialize>(
    operation: Result<T, Error>,
    secrets: &ManagedSecrets,
) -> Result<CallToolResult, ErrorData> {
    let result = match operation.and_then(|output| Ok(serde_json::to_value(output)?)) {
        Ok(mut value) => {
            secrets.scrub_json(&mut value);
            CallToolResult::structured(value)
        }
        Err(error) => CallToolResult::structured_error(json!({
            "code":"operation_failed",
            "message":secrets.scrub(&error.to_string()).chars().take(ERROR_CHARS).collect::<String>(),
        })),
    };
    let bytes = serde_json::to_vec(&result)
        .map_err(|error| ErrorData::internal_error(secrets.scrub(&error.to_string()), None))?;
    let bounded = if bytes.len() > RESPONSE_BYTES {
        CallToolResult::structured_error(json!({
            "code":"response_too_large", "message":"Response exceeds the detail bound; narrow the inspection."
        }))
    } else {
        result
    };
    Ok(bounded)
}

/// A Run link's scheme and path before the Run ID.
const RUN_PREFIX: &str = "artifactize:run/";
/// The Run document is the CLI's JSON.
const RUN_MIME: &str = "application/json";

/// The Run reference as an opaque link a host relays without knowing Artifactize: the same
/// Run in every surface of the state directory that recorded it.
pub(super) fn run_uri(run: &RunId) -> String {
    format!("{RUN_PREFIX}{run}")
}

/// The Run a link names, when it is a Run link.
pub(super) fn run_reference(uri: &str) -> Option<RunId> {
    uri.strip_prefix(RUN_PREFIX)?.parse().ok()
}

/// The Run document as a resource, within the same bound as a tool result.
pub(super) fn resource(uri: &str, text: String) -> Result<ReadResourceResult, ErrorData> {
    if text.len() > RESPONSE_BYTES {
        return Err(ErrorData::internal_error(
            "The Run exceeds the detail bound; read it in pages with run_show.",
            None,
        ));
    }
    Ok(ReadResourceResult::new(vec![
        ResourceContents::text(text, uri).with_mime_type(RUN_MIME),
    ]))
}

/// A host-readable link to `run`, as `_meta.links` and `resource_link` carry it.
pub(super) fn run_link(run: &RunId) -> serde_json::Value {
    json!({"uri": run_uri(run), "label": format!("Run {run}")})
}

/// `result` with the Run reference added as a `resource_link`.
pub(super) fn with_run_link(mut result: CallToolResult, run: &RunId) -> CallToolResult {
    result.content.push(ContentBlock::resource_link(
        Resource::new(run_uri(run), run.to_string()).with_title(format!("Run {run}")),
    ));
    result
}

/// SEP-2663 embeds the original tool result (or JSON-RPC error) as an object.
pub(super) fn object(value: impl serde::Serialize) -> Result<JsonObject, ErrorData> {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::Object(object)) => Ok(object),
        _ => Err(ErrorData::internal_error(
            "Cannot encode the Task payload.",
            None,
        )),
    }
}
