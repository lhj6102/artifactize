pub use artifactize_provider::llm::{Client, EndpointApi};
use artifactize_provider::{
    llm::{Failure, HttpRoute, models::ListedModel},
    names::DirectBackend,
};
use std::path::Path;

pub(crate) fn route(backend: &DirectBackend, state: &Path) -> Result<HttpRoute, Failure> {
    let location = crate::credentials(state);
    HttpRoute::resolve(
        backend,
        location.as_ref().map_err(String::as_str),
        "for this Chat model",
    )?
    .ok_or_else(|| Failure::from(format!("Unknown provider {backend}.")))
}
pub(crate) async fn models(
    backend: &DirectBackend,
    state: &Path,
) -> Result<Vec<ListedModel>, String> {
    let route = route(backend, state).map_err(|error| error.message)?;
    let location = crate::credentials(state);
    artifactize_provider::llm::models::list(&route, location.as_ref().map_err(String::as_str)).await
}
