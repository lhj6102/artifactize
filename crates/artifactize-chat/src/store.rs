//! Chat state, never shared with Verify.
use artifactize_chat_client::platform::Owner;
use rusqlite::{Connection, TransactionBehavior};
use std::sync::Arc;
use tokio::sync::OnceCell;

pub(crate) mod chat;
pub(crate) mod mcp;
pub(crate) mod projects;
mod sqlite;
pub(crate) mod usage;
pub use receipts::Error;
mod receipts {
    #[derive(Debug, thiserror::Error)]
    pub enum Error {
        #[error(transparent)]
        Sql(#[from] rusqlite::Error),
        #[error(transparent)]
        Json(#[from] serde_json::Error),
        #[error("{0}")]
        Invalid(String),
    }
}

const MCP_SCHEMA_VERSION: u32 = 3;
/// The folders opened as projects. Version 4 was held by a change made beside this one, whose
/// table this migration never assumes.
const PROJECTS_SCHEMA_VERSION: u32 = 5;
/// What agents reported they cost (CC-USAGE). Created only if missing, so a store a build of
/// that change left at version 4 with the table already in it migrates as well.
const USAGE_SCHEMA: u32 = 6;
const SCHEMA_VERSION: u32 = USAGE_SCHEMA;

/// The daemon runs all SQLite work on one dedicated thread. Its connection and any queued
/// operation keep the state lease for their complete lifetime, even if the RPC is cancelled.
#[derive(Clone)]
pub(crate) struct Receipts {
    connection: Arc<OnceCell<tokio_rusqlite::Connection>>,
    pub(super) owner: Owner,
}

impl Receipts {
    pub(crate) fn new(owner: Owner) -> Self {
        Self {
            connection: Arc::default(),
            owner,
        }
    }

    /// Drain the SQLite worker and release its lease before the daemon finishes shutting down.
    pub(crate) async fn close(&self) -> Result<(), String> {
        if let Some(connection) = self.connection.get() {
            connection
                .clone()
                .close()
                .await
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    async fn call<R, E>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<R, E> + Send + 'static,
    ) -> Result<R, String>
    where
        R: Send + 'static,
        E: std::fmt::Display + Send + 'static,
    {
        self.connection
            .get_or_try_init(|| async {
                let owner = self.owner.clone();
                // Initialization may be cancelled. The closure owns the lease until it finishes;
                // reconcile_interrupted opens the database once before admitting any RPCs.
                let db = crate::task::blocking(move || open(owner)).await??;
                Ok::<_, String>(tokio_rusqlite::Connection::from(db))
            })
            .await?
            .call(f)
            .await
            .map_err(|err| match err {
                // A refusal the operation made reads as it wrote it.
                tokio_rusqlite::Error::Error(refusal) => refusal.to_string(),
                other => other.to_string(),
            })
    }
}

fn open(owner: Owner) -> Result<Connection, String> {
    let mut db = sqlite::open(owner)?;
    initialize(&mut db).map_err(|err| err.to_string())?;
    Ok(db)
}

fn initialize(db: &mut Connection) -> Result<(), Error> {
    db.pragma_update(None, "foreign_keys", true)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: u32 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version > SCHEMA_VERSION {
        return Err(Error::Invalid(format!(
            "Chat state uses unsupported schema {version}. Update the daemon."
        )));
    }
    if version == 0 {
        tx.execute_batch(include_str!("store/schema.sql"))?;
    }
    if version < 2 {
        tx.execute_batch(
            "CREATE TABLE chat_agent_catalogues(agent TEXT PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE chat_direct_defaults(backend TEXT PRIMARY KEY, data TEXT NOT NULL);",
        )?;
    }
    if version < MCP_SCHEMA_VERSION {
        tx.execute_batch("CREATE TABLE chat_mcp_settings(slot INTEGER PRIMARY KEY CHECK(slot = 1), data TEXT NOT NULL);")?;
    }
    if version < PROJECTS_SCHEMA_VERSION {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS chat_projects(workspace TEXT PRIMARY KEY, opened_at TEXT NOT NULL);",
        )?;
    }
    if version < USAGE_SCHEMA {
        tx.execute_batch(usage::SCHEMA)?;
    }
    if version < SCHEMA_VERSION {
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests;
