/// A fieldless enum stored as a fixed string: generates `as_str` and `parse`.
macro_rules! str_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident = $s:literal ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        $vis enum $name {
            $( $(#[$vmeta])* $variant ),+
        }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self {
                    $( $name::$variant => $s ),+
                }
            }

            pub fn parse(s: &str) -> Option<Self> {
                match s {
                    $( $s => Some($name::$variant), )+
                    _ => None,
                }
            }
        }
    };
}

mod agent_events;
mod approvals;
mod crew;
mod events;
mod locks;
mod memory;
mod messages;
mod sessions;

pub use agent_events::AgentEventRow;
pub use approvals::Approval;
pub use crew::{AgentStatus, CrewFilter, CrewMember};
pub use events::{Agent, Event, EventDetail, EventKind};
pub use locks::Lock;
pub use memory::{
    Access, ListFilter, Memory, MemoryKind, MemorySummary, Scope, SearchHit, WriteMemory,
};
pub use messages::Message;
pub use sessions::{Session, SessionEvent, SessionKind, SessionState, SessionUpdate};

use rusqlite::{Connection, TransactionBehavior};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{0}")]
    Invalid(String),
    #[error("memory {0} not found")]
    NotFound(i64),
    #[error("no agent {0}")]
    UnknownAgent(String),
    #[error("{path} locked by @{holder}; message them or work elsewhere")]
    Locked { path: String, holder: String },
    #[error("database error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// SQL expression producing an RFC 3339 UTC timestamp with milliseconds.
pub(crate) const NOW: &str = "strftime('%Y-%m-%dT%H:%M:%fZ','now')";

pub(crate) const MIGRATIONS: &[&str] = &[
    include_str!("v1.sql"),
    include_str!("v2.sql"),
    include_str!("v3.sql"),
    include_str!("v4.sql"),
    include_str!("v5.sql"),
    include_str!("v6.sql"),
    include_str!("v7.sql"),
];

fn is_busy(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
    )
}

pub fn db_path(root: &Path) -> PathBuf {
    root.join(".xmcp").join("xmcp.db")
}

pub struct Store {
    pub(crate) conn: Connection,
}

impl Store {
    /// Open (creating if needed) the DB for project `root` and migrate it.
    pub fn open(root: &Path) -> Result<Self> {
        Self::open_path(&db_path(root))
    }

    /// Opening a brand-new DB from several processes at once can fail with
    /// SQLITE_BUSY before the busy timeout applies (WAL setup), so retry.
    pub fn open_path(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match Self::try_open(path) {
                Err(StoreError::Sql(e)) if is_busy(&e) && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                r => return r,
            }
        }
    }

    /// Open an existing DB for reading only: no migrations, no write lock, so
    /// it never waits for writers (WAL readers don't block).
    pub fn open_readonly(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(Duration::from_millis(200))?;
        Ok(Store { conn })
    }

    fn try_open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_millis(5000))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let mut store = Store { conn };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&mut self) -> Result<()> {
        // IMMEDIATE so two processes opening a fresh DB don't both migrate.
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn write_tx(&mut self) -> Result<rusqlite::Transaction<'_>> {
        Ok(self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn temp_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    #[test]
    fn open_creates_db_under_dot_xmcp() {
        let (dir, _s) = temp_store();
        assert!(dir.path().join(".xmcp/xmcp.db").is_file());
    }

    #[test]
    fn migrations_are_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        drop(Store::open(dir.path()).unwrap());
        let s = Store::open(dir.path()).unwrap();
        let v: i64 = s
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v as usize, MIGRATIONS.len());
    }

    #[test]
    fn concurrent_first_open_never_fails() {
        use std::sync::{Arc, Barrier};
        for _ in 0..40 {
            let dir = tempfile::tempdir().unwrap();
            let start = Arc::new(Barrier::new(12));
            let opens: Vec<_> = (0..12)
                .map(|_| {
                    let (root, start) = (dir.path().to_path_buf(), start.clone());
                    std::thread::spawn(move || {
                        start.wait();
                        Store::open(&root).err().map(|e| e.to_string())
                    })
                })
                .collect();
            for o in opens {
                assert_eq!(o.join().unwrap(), None);
            }
        }
    }

    #[test]
    fn uses_wal() {
        let (_d, s) = temp_store();
        let mode: String = s
            .conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
    }
}
