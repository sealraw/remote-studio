//! Session history persistence.

use app_errors::AppResult;
use rusqlite::{params, Connection};

use crate::{db_err, Db};

/// A session history row.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HistoryRow {
    /// DB id (None before insert).
    pub id: Option<i64>,
    /// Profile id, if still referenced (SET NULL on profile delete).
    pub profile_id: Option<String>,
    /// Protocol tag.
    pub protocol: String,
    /// Start (ms epoch).
    pub started_at: i64,
    /// End (ms epoch), None while active.
    pub ended_at: Option<i64>,
    /// End reason (user-safe tag).
    pub end_reason: Option<String>,
    /// Bytes received.
    pub bytes_in: i64,
    /// Bytes sent.
    pub bytes_out: i64,
}

/// Session history repository.
#[derive(Clone)]
pub struct HistoryRepo {
    db: Db,
}

impl super::WithDb for HistoryRepo {
    fn new(db: Db) -> Self {
        Self { db }
    }
}

impl HistoryRepo {
    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock()
    }

    /// Inserts a started-session row; returns the new id.
    pub fn start(&self, row: &HistoryRow) -> AppResult<i64> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO session_history (profile_id, protocol, started_at, ended_at, end_reason, bytes_in, bytes_out)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![row.profile_id, row.protocol, row.started_at, row.ended_at, row.end_reason, row.bytes_in, row.bytes_out],
        )
        .map(|_| conn.last_insert_rowid())
        .map_err(|e| db_err("history.start", e))
    }

    /// Ends a session with reason and byte counters.
    pub fn finish(
        &self,
        id: i64,
        ended_at: i64,
        reason: &str,
        bytes_in: i64,
        bytes_out: i64,
    ) -> AppResult<bool> {
        let conn = self.conn();
        let n = conn
            .execute(
                "UPDATE session_history SET ended_at = ?2, end_reason = ?3, bytes_in = ?4, bytes_out = ?5
                 WHERE id = ?1",
                params![id, ended_at, reason, bytes_in, bytes_out],
            )
            .map_err(|e| db_err("history.finish", e))?;
        Ok(n > 0)
    }

    /// Recent history, newest first.
    pub fn recent(&self, limit: u32) -> AppResult<Vec<HistoryRow>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT id, profile_id, protocol, started_at, ended_at, end_reason, bytes_in, bytes_out
                 FROM session_history ORDER BY started_at DESC LIMIT ?1",
            )
            .map_err(|e| db_err("history.recent prepare", e))?;
        let rows = stmt
            .query_map(params![limit], row_to_hist)
            .map_err(|e| db_err("history.recent query", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| db_err("history.recent collect", e))?;
        Ok(rows)
    }

    /// Removes history older than `older_than_ms` (retention policy).
    pub fn prune_older_than(&self, older_than_ms: i64) -> AppResult<usize> {
        let conn = self.conn();
        conn.execute(
            "DELETE FROM session_history WHERE started_at < ?1",
            params![older_than_ms],
        )
        .map_err(|e| db_err("history.prune", e))
    }
}

fn row_to_hist(r: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryRow> {
    Ok(HistoryRow {
        id: Some(r.get(0)?),
        profile_id: r.get(1)?,
        protocol: r.get(2)?,
        started_at: r.get(3)?,
        ended_at: r.get(4)?,
        end_reason: r.get(5)?,
        bytes_in: r.get(6)?,
        bytes_out: r.get(7)?,
    })
}

#[cfg(test)]
mod tests {
    use super::super::WithDb;
    use super::*;

    #[test]
    fn start_finish_recent() {
        let db = Db::open_in_memory().unwrap();
        // FK: session_history.profile_id references connection_profiles;
        // create the referenced profile first (cascade test covers the delete path).
        crate::repo::ProfilesRepo::new(db.clone())
            .upsert(&crate::repo::profiles::ProfileRow {
                id: "p1".into(),
                name: "h".into(),
                host: "127.0.0.1".into(),
                port: 22,
                protocol: "ssh".into(),
                username: "tester".into(),
                auth_json: "{}".into(),
                transport_json: "{}".into(),
                security_json: "{}".into(),
                timeouts_json: "{}".into(),
                created_at: 1,
                updated_at: 1,
                last_connected_at: None,
            })
            .unwrap();
        let repo = HistoryRepo::new(db);
        let id = repo
            .start(&HistoryRow {
                id: None,
                profile_id: Some("p1".into()),
                protocol: "ssh".into(),
                started_at: 100,
                ended_at: None,
                end_reason: None,
                bytes_in: 0,
                bytes_out: 0,
            })
            .unwrap();
        assert!(repo.finish(id, 200, "user_close", 500, 250).unwrap());
        let rows = repo.recent(10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].end_reason.as_deref(), Some("user_close"));
        assert_eq!(rows[0].bytes_in, 500);
    }

    #[test]
    fn prune_removes_only_old_rows() {
        let repo = HistoryRepo::new(Db::open_in_memory().unwrap());
        for t in [50i64, 100, 150] {
            repo.start(&HistoryRow {
                id: None,
                profile_id: None,
                protocol: "ssh".into(),
                started_at: t,
                ended_at: None,
                end_reason: None,
                bytes_in: 0,
                bytes_out: 0,
            })
            .unwrap();
        }
        let removed = repo.prune_older_than(100).unwrap();
        assert_eq!(removed, 1);
        assert_eq!(repo.recent(10).unwrap().len(), 2);
    }
}
