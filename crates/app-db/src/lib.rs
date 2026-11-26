//! SQLite storage layer: connection management, migrations, repositories.
//!
//! One connection guarded by a mutex (D-003); WAL mode; foreign keys ON;
//! integrity check on open. All SQL lives here — no SQL outside app-db.

pub mod migrate;
pub mod repo;

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use app_errors::{AppError, AppResult, ErrorCode};
use rusqlite::Connection;

/// Database handle. Cheap to clone.
#[derive(Clone)]
pub struct Db {
    inner: Arc<Mutex<Connection>>,
}

impl Db {
    /// Opens (or creates) the database at `path`, applies pragmas and pending
    /// migrations, and runs `PRAGMA integrity_check`.
    pub fn open(path: impl AsRef<Path>) -> AppResult<Self> {
        let conn = Connection::open(path).map_err(|e| db_err("open", e))?;
        Self::init_conn(conn)
    }

    /// Opens an in-memory database (tests, throwaway use).
    pub fn open_in_memory() -> AppResult<Self> {
        let conn = Connection::open_in_memory().map_err(|e| db_err("open", e))?;
        Self::init_conn(conn)
    }

    fn init_conn(conn: Connection) -> AppResult<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(|e| db_err("pragma wal", e))?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(|e| db_err("pragma foreign_keys", e))?;
        // integrity check (fast for our sizes); result recorded, failure is fatal
        let ok: String = conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .map_err(|e| db_err("integrity_check", e))?;
        if ok != "ok" {
            return Err(AppError::new(
                ErrorCode::Database,
                format!("integrity check failed: {ok}"),
            ));
        }
        migrate::apply_pending(&conn)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(conn)),
        })
    }

    /// Locks the connection for a unit of work.
    pub fn lock(&self) -> MutexGuard<'_, Connection> {
        // A poisoned mutex means a previous op panicked mid-transaction; the
        // transactional design makes partial writes impossible, so recovering
        // the lock is safe.
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Runs `PRAGMA integrity_check` on demand (settings → storage page).
    pub fn integrity_check(&self) -> AppResult<String> {
        let conn = self.lock();
        conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .map_err(|e| db_err("integrity_check", e))
    }
}

impl std::fmt::Debug for Db {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Db").finish_non_exhaustive()
    }
}

pub(crate) fn db_err(ctx: &str, e: rusqlite::Error) -> AppError {
    let msg = e.to_string();
    // Defensive: rusqlite errors may embed SQL text; values are parameters, so
    // secrets bound as parameters never appear in error strings.
    tracing::debug!(ctx, error = %msg, "database error");
    AppError::new(ErrorCode::Database, format!("database error ({ctx})"))
        .with_remediation("check storage availability; restore from backup if corrupt")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_in_memory_applies_migrations() {
        let db = Db::open_in_memory().unwrap();
        let conn = db.lock();
        let v: i64 = conn
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(v, 2, "both embedded migrations applied");
    }

    #[test]
    fn foreign_keys_enforced() {
        let db = Db::open_in_memory().unwrap();
        let conn = db.lock();
        let r = conn.execute(
            "INSERT INTO vault_secrets (secret_id, nonce, ciphertext) VALUES ('x', x'00', x'00')",
            [],
        );
        assert!(r.is_err(), "FK to credential_metadata must be enforced");
    }

    #[test]
    fn integrity_check_reports_ok() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(db.integrity_check().unwrap(), "ok");
    }
}
