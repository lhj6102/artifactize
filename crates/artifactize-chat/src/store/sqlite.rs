//! SQLite's private rollback-journal store. A mount has exactly one connection and holds the
//! OS state lease from its first open through the last SQLite file close. SQLite only sees
//! a virtual name; the main database and its rollback journal open relative to that lease.
use artifactize_chat_client::platform::Owner;
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

mod vfs;

pub(super) const FILE: &str = "sessions.sqlite3";
const JOURNAL: &str = "sessions.sqlite3-journal";
const VFS_NAME: &str = "artifactize-chat-lease";

static MOUNTS: Mutex<BTreeMap<u64, Weak<Mount>>> = Mutex::new(BTreeMap::new());
struct Mount {
    id: u64,
    owner: Owner,
}
impl Drop for Mount {
    fn drop(&mut self) {
        MOUNTS.lock().expect("SQLite mount table").remove(&self.id);
    }
}

pub(super) fn open(owner: Owner) -> Result<Connection, String> {
    vfs::register()?;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mount = Arc::new(Mount {
        id: NEXT.fetch_add(1, Ordering::Relaxed),
        owner,
    });
    MOUNTS
        .lock()
        .expect("SQLite mount table")
        .insert(mount.id, Arc::downgrade(&mount));
    let connection = Connection::open_with_flags_and_vfs(
        format!("{}/{FILE}", mount.id),
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        VFS_NAME,
    )
    .map_err(|error| error.to_string())?;
    // Only this single connection uses the mounted directory. No shared-memory journal,
    // attached database, or disk temporary storage can open a pathname outside the lease.
    connection
        .pragma_update(None, "journal_mode", "DELETE")
        .map_err(|err| err.to_string())?;
    connection
        .pragma_update(None, "temp_store", "MEMORY")
        .map_err(|err| err.to_string())?;
    // Settings can contain managed credentials; SQLite should not retain deleted values on its free pages.
    connection
        .pragma_update(None, "secure_delete", true)
        .map_err(|err| err.to_string())?;
    connection
        .pragma_update(None, "synchronous", "EXTRA")
        .map_err(|err| err.to_string())?;
    Ok(connection)
}
