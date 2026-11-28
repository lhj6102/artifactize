//! Chat state, never shared with Verify.
use crate::platform;
use artifactize_chat_client::platform::Owner;
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use std::{fs::File, path::Path};

pub(crate) mod chat;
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

const DATABASE: &str = "sessions.sqlite3";
const SCHEMA_VERSION: u32 = 1;
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

pub(crate) struct Receipts {
    connection: OwnedConnection,
}

struct OwnedConnection {
    db: tokio_rusqlite::Connection,
    owner: Owner,
}
impl Receipts {
    pub(crate) async fn open(owner: &Owner, worktree: &Path) -> Result<Self, String> {
        let state = owner.state();
        crate::workspace::prepare_directory(state, worktree).map_err(|err| err.to_string())?;
        let db = state.join(DATABASE);
        match platform::open_no_follow(
            platform::private_options().write(true).create_new(true),
            &db,
        ) {
            Ok(file) => platform::restrict_file(&file).map_err(|err| err.to_string())?,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
        check_file(&db)?;
        let db = tokio_rusqlite::Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .await
            .map_err(|err| err.to_string())?;
        let connection = OwnedConnection {
            db,
            owner: owner.clone(),
        };
        connection
            .call(|db| {
                wait_when_busy(db)?;
                db.pragma_update(None, "foreign_keys", true)?;
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let version: u32 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
                match version {
                    0 => {
                        tx.execute_batch(include_str!("store/schema.sql"))?;
                        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
                    }
                    SCHEMA_VERSION => {}
                    _ => {
                        return Err(Error::Invalid(format!(
                            "Chat state uses unsupported schema {version}. Update the daemon."
                        )));
                    }
                }
                tx.commit()?;
                Ok::<_, Error>(())
            })
            .await
            .map_err(|err| err.to_string())?;
        Ok(Self { connection })
    }
    pub(crate) async fn close(self) -> Result<(), String> {
        self.connection
            .db
            .close()
            .await
            .map_err(|err| err.to_string())
    }
}

impl OwnedConnection {
    async fn call<R, E>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<R, E> + Send + 'static,
    ) -> Result<R, tokio_rusqlite::Error<E>>
    where
        R: Send + 'static,
        E: Send + 'static,
    {
        let owner = self.owner.clone();
        self.db
            .call(move |db| {
                // SQLite runs on its own thread. Dropping the awaiting task must not release
                // the state lease while this transaction can still commit.
                let _owner = owner;
                f(db)
            })
            .await
    }
}

pub(crate) fn wait_when_busy(db: &Connection) -> Result<(), rusqlite::Error> {
    db.busy_timeout(BUSY_TIMEOUT)
}

fn check_file(path: &Path) -> Result<(), String> {
    let file = platform::open_no_follow(File::options().read(true), path)
        .map_err(|err| err.to_string())?;
    if platform::is_private_file(&file).map_err(|err| err.to_string())? {
        Ok(())
    } else {
        Err("Chat state database must be an owner-only regular file.".into())
    }
}

async fn open_read(state: &Path) -> Result<Option<tokio_rusqlite::Connection>, String> {
    let path = state.join(DATABASE);
    if !platform::entry_exists(&path).map_err(|err| err.to_string())? {
        return Ok(None);
    }
    check_file(&path)?;
    tokio_rusqlite::Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .await
        .map(Some)
        .map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests;
