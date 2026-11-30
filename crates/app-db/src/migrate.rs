//! Embedded SQL migrations, applied transactionally in version order.
//!
//! Migrations are embedded from `migrations/` at compile time (include_str!)
//! so the binary is self-contained; files stay reviewable in-tree.
//! Forward-only policy (see docs/04-database/migration-plan.md).

use app_errors::{AppError, AppResult, ErrorCode};
use rusqlite::Connection;

/// A migration: version, name, SQL.
struct Migration {
    version: i64,
    name: &'static str,
    sql: &'static str,
}

const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "baseline",
        sql: include_str!("../../../migrations/0001_baseline.sql"),
    },
    Migration {
        version: 2,
        name: "settings_categories",
        sql: include_str!("../../../migrations/0002_settings_categories.sql"),
    },
    Migration {
        version: 3,
        name: "profiles_username",
        sql: include_str!("../../../migrations/0003_profiles_username.sql"),
    },
    Migration {
        version: 4,
        name: "tunnel_rules",
        sql: include_str!("../../../migrations/0004_tunnel_rules.sql"),
    },
    Migration {
        version: 5,
        name: "automation",
        sql: include_str!("../../../migrations/0005_automation.sql"),
    },
    Migration {
        version: 6,
        name: "settings_ui",
        sql: include_str!("../../../migrations/0006_settings_ui.sql"),
    },
    Migration {
        version: 7,
        name: "diagnostics",
        sql: include_str!("../../../migrations/0007_diagnostics.sql"),
    },
];

/// Ensures the bookkeeping table exists (idempotent, outside version flow).
fn ensure_bookkeeping(conn: &Connection) -> AppResult<()> {
    conn.execute(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
             version INTEGER PRIMARY KEY,
             name TEXT NOT NULL,
             applied_at INTEGER NOT NULL
         )",
        [],
    )
    .map_err(|e| super::db_err("create schema_migrations", e))?;
    Ok(())
}

fn current_version(conn: &Connection) -> AppResult<i64> {
    ensure_bookkeeping(conn)?;
    let v: Option<i64> = conn
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
            r.get::<_, Option<i64>>(0)
        })
        .map_err(|e| super::db_err("read current_version", e))?;
    Ok(v.unwrap_or(0))
}

/// Applies all pending migrations; each runs in its own transaction, so a
/// failure leaves the DB at the last good version (no half-applied schema).
pub(crate) fn apply_pending(conn: &Connection) -> AppResult<Vec<i64>> {
    let mut applied = Vec::new();
    for m in MIGRATIONS {
        let version = current_version(conn)?;
        if m.version <= version {
            continue;
        }
        conn.execute_batch("BEGIN IMMEDIATE;")
            .map_err(|e| super::db_err("begin migration", e))?;
        let result = conn.execute_batch(m.sql).and_then(|_| {
            conn.execute(
                "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                rusqlite::params![
                    m.version,
                    m.name,
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as i64)
                        .unwrap_or(0),
                ],
            )
            .map(|_| ())
        });
        match result {
            Ok(()) => {
                conn.execute_batch("COMMIT;")
                    .map_err(|e| super::db_err("commit migration", e))?;
                tracing::info!(version = m.version, name = m.name, "migration applied");
                applied.push(m.version);
            }
            Err(e) => {
                // Roll back this migration; DB stays at previous version.
                let _ = conn.execute_batch("ROLLBACK;");
                return Err(AppError::new(
                    ErrorCode::Database,
                    format!("migration {} ({}) failed", m.version, m.name),
                )
                .with_remediation("restore from backup; see docs/04-database/migration-plan.md")
                .with_fields(vec![app_errors::FieldError {
                    field: "migration".into(),
                    problem: e.to_string(),
                }]));
            }
        }
    }
    Ok(applied)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_failure_rolls_back_completely() {
        let conn = Connection::open_in_memory().unwrap();
        // Full forward path applies all embedded migrations.
        apply_pending(&conn).unwrap();
        let v = current_version(&conn).unwrap();
        assert_eq!(v, 7);

        // Failure path: start from v1 state, then break v2 by pre-creating
        // backup_jobs (v2 creates it) — CREATE fails and the whole v2
        // transaction must roll back.
        let fresh = Connection::open_in_memory().unwrap();
        ensure_bookkeeping(&fresh).unwrap();
        fresh.execute_batch(MIGRATIONS[0].sql).unwrap();
        fresh
            .execute(
                "INSERT INTO schema_migrations (version, name, applied_at) VALUES (1, 'baseline', 0)",
                [],
            )
            .unwrap();
        fresh
            .execute_batch("CREATE TABLE backup_jobs (id INTEGER PRIMARY KEY);")
            .unwrap();
        let err = apply_pending(&fresh).unwrap_err();
        assert!(err.message.contains("migration 2"));

        // Rollback proof: v2's backup_jobs table must NOT exist as v2 defines
        // it (the pre-created stub remains, but no columns from v2 leaked) and
        // version must still be 1.
        let has_status_col: bool = fresh
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('backup_jobs') WHERE name='status'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n > 0)
            .unwrap();
        assert!(!has_status_col, "v2 CREATE must have rolled back");
        assert_eq!(
            current_version(&fresh).unwrap(),
            1,
            "version unchanged after failed migration"
        );
    }
}
