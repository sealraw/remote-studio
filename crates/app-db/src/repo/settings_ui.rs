//! Settings Center UI state (P8-01, migration 0006): favorites + recently
//! changed. Values themselves are owned by `settings` (app_settings /
//! server_settings); this repo only tracks UI presentation state.

use app_errors::AppResult;
use rusqlite::{params, Connection, OptionalExtension};

use crate::{db_err, Db};

/// Favorites + recent-change tracking for the Settings Center UI.
#[derive(Clone)]
pub struct SettingsUiRepo {
    db: Db,
}

impl super::WithDb for SettingsUiRepo {
    fn new(db: Db) -> Self {
        Self { db }
    }
}

impl SettingsUiRepo {
    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock()
    }

    /// Toggles a favorite; returns the new state (true = favorited).
    pub fn favorite_toggle(&self, id: &str) -> AppResult<bool> {
        let conn = self.conn();
        let exists = conn
            .query_row(
                "SELECT 1 FROM settings_favorites WHERE id = ?1",
                params![id],
                |_| Ok(()),
            )
            .optional()
            .map_err(|e| db_err("settings_ui.favorite_toggle probe", e))?
            .is_some();
        if exists {
            conn.execute("DELETE FROM settings_favorites WHERE id = ?1", params![id])
                .map_err(|e| db_err("settings_ui.favorite_toggle delete", e))?;
            Ok(false)
        } else {
            conn.execute(
                "INSERT INTO settings_favorites (id) VALUES (?1)",
                params![id],
            )
            .map_err(|e| db_err("settings_ui.favorite_toggle insert", e))?;
            Ok(true)
        }
    }

    /// All favorited setting ids, sorted for stable UI ordering.
    pub fn favorites(&self) -> AppResult<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT id FROM settings_favorites ORDER BY id")
            .map_err(|e| db_err("settings_ui.favorites prepare", e))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| db_err("settings_ui.favorites query", e))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| db_err("settings_ui.favorites collect", e))
    }

    /// Records that `id` was just changed by the user (upsert, newest ts).
    pub fn recent_record(&self, id: &str, ts_ms: i64) -> AppResult<()> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO settings_recent_changes (id, ts_ms) VALUES (?1, ?2)
             ON CONFLICT(id) DO UPDATE SET ts_ms = excluded.ts_ms",
            params![id, ts_ms],
        )
        .map_err(|e| db_err("settings_ui.recent_record", e))?;
        Ok(())
    }

    /// Recently changed ids, newest first, bounded by `limit`.
    pub fn recent(&self, limit: u32) -> AppResult<Vec<String>> {
        Ok(self
            .recent_with_ts(limit)?
            .into_iter()
            .map(|(id, _)| id)
            .collect())
    }

    /// Recently changed `(id, ts_ms)` pairs, newest first, bounded by `limit`.
    /// The JNI row contract carries the timestamp (`changedAtMs`).
    pub fn recent_with_ts(&self, limit: u32) -> AppResult<Vec<(String, i64)>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT id, ts_ms FROM settings_recent_changes ORDER BY ts_ms DESC LIMIT ?1")
            .map_err(|e| db_err("settings_ui.recent prepare", e))?;
        let rows = stmt
            .query_map(params![limit], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .map_err(|e| db_err("settings_ui.recent query", e))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| db_err("settings_ui.recent collect", e))
    }

    /// Drops a setting from the recent list (used on reset-to-default so the
    /// UI stops surfacing an id the user no longer overrides).
    pub fn recent_remove(&self, id: &str) -> AppResult<()> {
        let conn = self.conn();
        conn.execute(
            "DELETE FROM settings_recent_changes WHERE id = ?1",
            params![id],
        )
        .map_err(|e| db_err("settings_ui.recent_remove", e))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo::WithDb;

    #[test]
    fn favorite_toggle_round_trip() {
        let db = Db::open_in_memory().unwrap();
        let repo = SettingsUiRepo::new(db);
        assert!(repo.favorite_toggle("terminal.font.size").unwrap());
        assert_eq!(repo.favorites().unwrap(), vec!["terminal.font.size"]);
        assert!(!repo.favorite_toggle("terminal.font.size").unwrap());
        assert!(repo.favorites().unwrap().is_empty());
    }

    #[test]
    fn favorites_sorted_stably() {
        let db = Db::open_in_memory().unwrap();
        let repo = SettingsUiRepo::new(db);
        repo.favorite_toggle("terminal.scrollback.lines").unwrap();
        repo.favorite_toggle("general.theme").unwrap();
        assert_eq!(
            repo.favorites().unwrap(),
            vec!["general.theme", "terminal.scrollback.lines"]
        );
    }

    #[test]
    fn recent_orders_newest_first_and_upserts() {
        let db = Db::open_in_memory().unwrap();
        let repo = SettingsUiRepo::new(db);
        repo.recent_record("a.b", 100).unwrap();
        repo.recent_record("c.d", 300).unwrap();
        repo.recent_record("a.b", 200).unwrap(); // upsert moves a.b forward
        assert_eq!(repo.recent(10).unwrap(), vec!["c.d", "a.b"]);
        assert_eq!(repo.recent(1).unwrap(), vec!["c.d"]);
        repo.recent_remove("c.d").unwrap();
        assert_eq!(repo.recent(10).unwrap(), vec!["a.b"]);
    }
}
