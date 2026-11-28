pub(crate) async fn blocking<T: Send + 'static>(
    task: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    joined(tokio::task::spawn_blocking(task).await).map_err(|error| error.to_string())
}
pub(crate) fn joined<T>(
    result: Result<T, tokio::task::JoinError>,
) -> Result<T, tokio::task::JoinError> {
    match result {
        Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
        result => result,
    }
}
