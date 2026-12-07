//! Joining SQLite worker shutdown independently of a cancelled observer.
use tokio_rusqlite::Connection;

pub(crate) async fn close(connection: Connection) -> Result<(), String> {
    // tokio-rusqlite 0.8 panics on its worker if close's response receiver is dropped.
    // A blocking task keeps that receiver alive even when its caller is cancelled;
    // runtime shutdown joins it instead of cancelling it with ordinary async tasks.
    let runtime = tokio::runtime::Handle::current();
    crate::task::joined(
        tokio::task::spawn_blocking(move || {
            runtime
                .block_on(connection.close())
                .map_err(|error| error.to_string())
        })
        .await,
    )
    .map_err(|error| error.to_string())?
}

/// A one-shot operation owns its worker until shutdown, even when the operation failed.
/// Preserve its original error; report a close failure only after a successful operation.
pub(super) async fn finish<T>(
    connection: Connection,
    result: Result<T, String>,
) -> Result<T, String> {
    let closed = close(connection).await;
    result.and_then(|value| closed.map(|()| value))
}

/// Snapshot an existing state on one blocking worker. Keep open, query and drop on
/// that worker so a one-shot forecast leaves no detached SQLite thread behind it.
pub(super) async fn read_existing<T: Default + Send + 'static>(
    state: &std::path::Path,
    read: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T, super::receipts::Error> + Send + 'static,
) -> Result<T, String> {
    let state = state.to_owned();
    crate::task::blocking(move || {
        let state =
            crate::workspace::canonical_target(&state).map_err(|error| error.to_string())?;
        super::receipts::check_files(&state)?;
        let database = state.join(super::DATABASE);
        if !crate::platform::paths::target_exists(&database).map_err(|error| error.to_string())? {
            return Ok(T::default());
        }
        let query = || -> Result<T, super::receipts::Error> {
            let mut db = rusqlite::Connection::open_with_flags(
                database,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            super::wait_when_busy(&db)?;
            let snapshot = db.transaction()?;
            if !super::receipts::schema_initialized(&snapshot)? {
                return Ok(T::default());
            }
            let value = read(&snapshot)?;
            snapshot.commit()?;
            Ok(value)
        };
        query().map_err(|error| error.to_string())
    })
    .await?
}

#[cfg(test)]
mod tests;
