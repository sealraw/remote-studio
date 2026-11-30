//! Diagnostics persistence (P8-02, migration 0007): bounded persisted log of
//! raised application errors captured from the event bus. All SQL for the
//! diagnostics domain lives here; the service (remote-studio-core) holds the
//! bus subscription + cap/level policy.

use app_errors::{AppError, AppResult, ErrorCode};
use rusqlite::{params, Connection, OptionalExtension};

use crate::{db_err, Db};

/// One persisted diagnostic row (an `ErrorEvent::Raised` capture).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct DiagnosticRow {
    pub id: i64,
    pub ts_ms: i64,
    /// Logical category (currently `"error"`; reserved for future kinds).
    pub category: String,
    /// Stable machine-readable error code TAG (e.g. `ConnectFailed`) — `bridge::error_code_tag` output.
    pub code: String,
    /// Human-readable message (safe to display).
    pub message: String,
    pub profile_id: Option<String>,
    pub session_id: Option<i64>,
}

/// Filters for `logs()`. `None` = no constraint on that axis.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LogFilter {
    /// Only rows with `ts_ms >= since_ms`.
    pub since_ms: Option<i64>,
    /// Only rows with this exact code tag.
    pub code: Option<String>,
    /// Only rows correlated to this profile.
    pub profile_id: Option<String>,
}

pub struct DiagnosticsRepo {
    db: Db,
}

impl super::WithDb for DiagnosticsRepo {
    fn new(db: Db) -> Self {
        Self { db }
    }
}

impl DiagnosticsRepo {
    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock()
    }

    /// Appends one row. Returns the assigned row id.
    pub fn insert(
        &self,
        ts_ms: i64,
        category: &str,
        code: &str,
        message: &str,
        profile_id: Option<&str>,
        session_id: Option<i64>,
    ) -> AppResult<i64> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO diagnostic_events (ts_ms, category, code, message, profile_id, session_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![ts_ms, category, code, message, profile_id, session_id],
        )
        .map_err(|e| db_err("diagnostics.insert", e))?;
        Ok(conn.last_insert_rowid())
    }

    /// Queries rows newest-first (id DESC), bounded by `limit`, filtered.
    pub fn logs(&self, filter: &LogFilter, limit: u32) -> AppResult<Vec<DiagnosticRow>> {
        let conn = self.conn();
        let mut sql = String::from(
            "SELECT id, ts_ms, category, code, message, profile_id, session_id \
             FROM diagnostic_events",
        );
        let mut clauses: Vec<String> = Vec::new();
        let mut idx = 1;
        if filter.since_ms.is_some() {
            clauses.push(format!("ts_ms >= ?{idx}"));
            idx += 1;
        }
        if filter.code.is_some() {
            clauses.push(format!("code = ?{idx}"));
            idx += 1;
        }
        if filter.profile_id.is_some() {
            clauses.push(format!("profile_id = ?{idx}"));
            idx += 1;
        }
        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }
        sql.push_str(&format!(" ORDER BY id DESC LIMIT ?{idx}"));

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| db_err("diagnostics.logs prepare", e))?;
        let limit = limit.max(1);
        let mut idx = 1;
        if let Some(s) = filter.since_ms {
            stmt.raw_bind_parameter(idx, s)
                .map_err(|e| db_err("diagnostics.logs bind", e))?;
            idx += 1;
        }
        if let Some(c) = &filter.code {
            stmt.raw_bind_parameter(idx, c)
                .map_err(|e| db_err("diagnostics.logs bind", e))?;
            idx += 1;
        }
        if let Some(p) = &filter.profile_id {
            stmt.raw_bind_parameter(idx, p)
                .map_err(|e| db_err("diagnostics.logs bind", e))?;
            idx += 1;
        }
        stmt.raw_bind_parameter(idx, limit)
            .map_err(|e| db_err("diagnostics.logs bind", e))?;

        let rows = stmt
            .raw_query()
            .mapped(|r| {
                Ok(DiagnosticRow {
                    id: r.get(0)?,
                    ts_ms: r.get(1)?,
                    category: r.get(2)?,
                    code: r.get(3)?,
                    message: r.get(4)?,
                    profile_id: r.get(5)?,
                    session_id: r.get(6)?,
                })
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| db_err("diagnostics.logs collect", e))?;
        Ok(rows)
    }

    /// Removes rows older than the newest `keep` rows (cap enforcement).
    /// Returns the number of rows deleted.
    pub fn trim_to(&self, keep: u32) -> AppResult<usize> {
        let conn = self.conn();
        let keep = keep.max(1);
        let n = conn
            .execute(
                "DELETE FROM diagnostic_events WHERE id NOT IN (
                     SELECT id FROM diagnostic_events ORDER BY id DESC LIMIT ?1
                 )",
                params![keep],
            )
            .map_err(|e| db_err("diagnostics.trim", e))?;
        Ok(n)
    }

    /// Deletes everything. Returns the number of rows removed.
    pub fn clear(&self) -> AppResult<usize> {
        let conn = self.conn();
        conn.execute("DELETE FROM diagnostic_events", [])
            .map_err(|e| db_err("diagnostics.clear", e))
    }

    /// Current row count (cap + UI badge).
    pub fn count(&self) -> AppResult<u64> {
        let conn = self.conn();
        conn.query_row("SELECT COUNT(*) FROM diagnostic_events", [], |r| {
            r.get::<_, i64>(0)
        })
        .optional()
        .map_err(|e| db_err("diagnostics.count", e))?
        .map(|n| n as u64)
        .ok_or_else(|| AppError::new(ErrorCode::Internal, "diagnostics.count: no row"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo::WithDb;

    fn repo() -> DiagnosticsRepo {
        let db = crate::Db::open_in_memory().unwrap();
        DiagnosticsRepo::new(db)
    }

    #[test]
    fn insert_query_round_trip_orders_newest_first() {
        let r = repo();
        let a = r
            .insert(
                100,
                "error",
                "connect_failed",
                "dial refused",
                Some("p1"),
                None,
            )
            .unwrap();
        let b = r
            .insert(200, "error", "auth_failed", "bad password", None, Some(7))
            .unwrap();
        assert!(b > a);
        let rows = r.logs(&LogFilter::default(), 10).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].code, "auth_failed");
        assert_eq!(rows[0].session_id, Some(7));
        assert_eq!(rows[1].profile_id.as_deref(), Some("p1"));
    }

    #[test]
    fn filters_narrow_by_since_code_profile() {
        let r = repo();
        r.insert(100, "error", "connect_failed", "a", Some("p1"), None)
            .unwrap();
        r.insert(200, "error", "auth_failed", "b", Some("p2"), None)
            .unwrap();
        r.insert(300, "error", "connect_failed", "c", Some("p2"), None)
            .unwrap();

        let rows = r
            .logs(
                &LogFilter {
                    since_ms: Some(150),
                    ..Default::default()
                },
                10,
            )
            .unwrap();
        assert_eq!(rows.len(), 2);
        let rows = r
            .logs(
                &LogFilter {
                    code: Some("connect_failed".into()),
                    ..Default::default()
                },
                10,
            )
            .unwrap();
        assert_eq!(rows.len(), 2);
        let rows = r
            .logs(
                &LogFilter {
                    profile_id: Some("p1".into()),
                    ..Default::default()
                },
                10,
            )
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].message, "a");
        // Combined.
        let rows = r
            .logs(
                &LogFilter {
                    since_ms: Some(100),
                    code: Some("connect_failed".into()),
                    profile_id: Some("p2".into()),
                },
                10,
            )
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].message, "c");
    }

    #[test]
    fn trim_and_clear_enforce_bounds() {
        let r = repo();
        for i in 0..10 {
            r.insert(i * 10, "error", "internal", &format!("m{i}"), None, None)
                .unwrap();
        }
        assert_eq!(r.count().unwrap(), 10);
        assert_eq!(r.trim_to(4).unwrap(), 6);
        assert_eq!(r.count().unwrap(), 4);
        let rows = r.logs(&LogFilter::default(), 10).unwrap();
        // Newest 4 kept.
        assert_eq!(
            rows.iter().map(|x| x.message.as_str()).collect::<Vec<_>>(),
            ["m9", "m8", "m7", "m6"]
        );
        assert_eq!(r.clear().unwrap(), 4);
        assert_eq!(r.count().unwrap(), 0);
        assert!(r.logs(&LogFilter::default(), 10).unwrap().is_empty());
    }

    #[test]
    fn limit_bounds_result() {
        let r = repo();
        for i in 0..8 {
            r.insert(i * 10, "error", "internal", &format!("m{i}"), None, None)
                .unwrap();
        }
        assert_eq!(r.logs(&LogFilter::default(), 3).unwrap().len(), 3);
    }
}
