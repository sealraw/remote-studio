//! Settings persistence: global values, per-protocol maps, per-server overrides.

use app_errors::{AppError, AppResult, ErrorCode};
use rusqlite::{params, Connection, OptionalExtension};

use crate::{db_err, Db};

/// A stored setting value with its declared type tag.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StoredSetting {
    /// Setting id (e.g. `terminal.font.size`).
    pub id: String,
    /// Type tag from the definitions registry (`int`, `bool`, …).
    pub value_type: String,
    /// Tagged JSON value (validated by settings-engine on read).
    pub value: String,
    /// Last update time (ms epoch).
    pub updated_at: i64,
    /// Optional category (v2 schema column).
    pub category: Option<String>,
}

/// Global + protocol + server settings storage.
#[derive(Clone)]
pub struct SettingsRepo {
    db: Db,
}

impl super::WithDb for SettingsRepo {
    fn new(db: Db) -> Self {
        Self { db }
    }
}

impl SettingsRepo {
    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock()
    }

    /// Reads one global setting.
    pub fn get_global(&self, id: &str) -> AppResult<Option<StoredSetting>> {
        let conn = self.conn();
        conn.query_row(
            "SELECT setting_id, value_type, value, updated_at, category
             FROM app_settings WHERE setting_id = ?1",
            params![id],
            row_to_setting,
        )
        .optional()
        .map_err(|e| db_err("settings.get_global", e))
    }

    /// Lists all global settings.
    pub fn list_global(&self) -> AppResult<Vec<StoredSetting>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT setting_id, value_type, value, updated_at, category
                 FROM app_settings ORDER BY setting_id",
            )
            .map_err(|e| db_err("settings.list_global prepare", e))?;
        let rows = stmt
            .query_map([], row_to_setting)
            .map_err(|e| db_err("settings.list_global query", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| db_err("settings.list_global collect", e))?;
        Ok(rows)
    }

    /// Writes one global setting (upsert). Transactional.
    pub fn set_global(&self, s: &StoredSetting) -> AppResult<()> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO app_settings (setting_id, value_type, value, updated_at, category)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(setting_id) DO UPDATE SET
               value_type=excluded.value_type,
               value=excluded.value,
               updated_at=excluded.updated_at,
               category=excluded.category",
            params![s.id, s.value_type, s.value, s.updated_at, s.category],
        )
        .map_err(|e| db_err("settings.set_global", e))?;
        Ok(())
    }

    /// Deletes a global setting (reset to default).
    pub fn delete_global(&self, id: &str) -> AppResult<bool> {
        let conn = self.conn();
        let n = conn
            .execute(
                "DELETE FROM app_settings WHERE setting_id = ?1",
                params![id],
            )
            .map_err(|e| db_err("settings.delete_global", e))?;
        Ok(n > 0)
    }

    /// Deletes all global settings in one transaction (reset-all).
    pub fn delete_all_global(&self) -> AppResult<usize> {
        let conn = self.conn();
        let n = conn
            .execute("DELETE FROM app_settings", [])
            .map_err(|e| db_err("settings.delete_all_global", e))?;
        Ok(n)
    }

    /// Per-server override: read one.
    pub fn get_server(&self, profile_id: &str, id: &str) -> AppResult<Option<StoredSetting>> {
        let conn = self.conn();
        conn.query_row(
            "SELECT setting_id, value_type, value, updated_at, NULL
             FROM server_settings WHERE profile_id = ?1 AND setting_id = ?2",
            params![profile_id, id],
            row_to_setting,
        )
        .optional()
        .map_err(|e| db_err("settings.get_server", e))
    }

    /// Per-server override: upsert. Transactional; only touches that server row
    /// (global settings changes never modify server rows — spec §14.1).
    pub fn set_server(&self, profile_id: &str, s: &StoredSetting) -> AppResult<()> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO server_settings (profile_id, setting_id, value_type, value, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(profile_id, setting_id) DO UPDATE SET
               value_type=excluded.value_type,
               value=excluded.value,
               updated_at=excluded.updated_at",
            params![profile_id, s.id, s.value_type, s.value, s.updated_at],
        )
        .map_err(|e| db_err("settings.set_server", e))?;
        Ok(())
    }

    /// Per-server override: delete one (falls back to protocol/global).
    pub fn delete_server(&self, profile_id: &str, id: &str) -> AppResult<bool> {
        let conn = self.conn();
        let n = conn
            .execute(
                "DELETE FROM server_settings WHERE profile_id = ?1 AND setting_id = ?2",
                params![profile_id, id],
            )
            .map_err(|e| db_err("settings.delete_server", e))?;
        Ok(n > 0)
    }

    /// Protocol profile override map: replace whole map (transactional).
    pub fn set_protocol_map(&self, protocol: &str, map: &str) -> AppResult<()> {
        let mut conn = self.conn();
        let tx = tx_begin(&mut conn)?;
        tx.execute(
            "INSERT INTO protocol_profiles (protocol, settings_json) VALUES (?1, ?2)
             ON CONFLICT(protocol) DO UPDATE SET settings_json=excluded.settings_json",
            params![protocol, map],
        )
        .map_err(|e| db_err("settings.set_protocol_map", e))?;
        tx.commit()
            .map_err(|e| db_err("settings.set_protocol_map commit", e))?;
        Ok(())
    }

    /// Protocol profile override map: read.
    pub fn get_protocol_map(&self, protocol: &str) -> AppResult<Option<String>> {
        let conn = self.conn();
        conn.query_row(
            "SELECT settings_json FROM protocol_profiles WHERE protocol = ?1",
            params![protocol],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| db_err("settings.get_protocol_map", e))
    }

    /// Per-server overrides: all rows as (profile_id, setting).
    pub fn list_server(&self) -> AppResult<Vec<(String, StoredSetting)>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT profile_id, setting_id, value_type, value, updated_at
                 FROM server_settings ORDER BY profile_id, setting_id",
            )
            .map_err(|e| db_err("settings.list_server prepare", e))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    StoredSetting {
                        id: r.get(1)?,
                        value_type: r.get(2)?,
                        value: r.get(3)?,
                        updated_at: r.get(4)?,
                        category: None,
                    },
                ))
            })
            .map_err(|e| db_err("settings.list_server query", e))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| db_err("settings.list_server collect", e))
    }

    /// Protocol override maps: all rows as (protocol_tag, json_map).
    pub fn list_protocol_maps(&self) -> AppResult<Vec<(String, String)>> {
        let conn = self.conn();
        let rows: AppResult<Vec<(String, String)>> = conn
            .prepare("SELECT protocol, settings_json FROM protocol_profiles ORDER BY protocol")
            .map_err(|e| db_err("settings.list_protocol_maps prepare", e))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| db_err("settings.list_protocol_maps query", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| db_err("settings.list_protocol_maps collect", e));
        rows
    }
    /// Whether a profile row exists (import validation for server rows).
    pub fn profile_exists(&self, profile_id: &str) -> AppResult<bool> {
        let conn = self.conn();
        conn.query_row(
            "SELECT 1 FROM connection_profiles WHERE id = ?1",
            params![profile_id],
            |_| Ok(()),
        )
        .optional()
        .map(|o| o.is_some())
        .map_err(|e| db_err("settings.profile_exists", e))
    }
}

fn tx_begin(conn: &mut Connection) -> AppResult<rusqlite::Transaction<'_>> {
    conn.transaction().map_err(|e| db_err("begin tx", e))
}

fn row_to_setting(r: &rusqlite::Row<'_>) -> rusqlite::Result<StoredSetting> {
    Ok(StoredSetting {
        id: r.get(0)?,
        value_type: r.get(1)?,
        value: r.get(2)?,
        updated_at: r.get(3)?,
        category: r.get(4)?,
    })
}

/// Constructing not-found error for settings.
pub fn setting_not_found(id: &str) -> AppError {
    AppError::new(ErrorCode::NotFound, format!("setting not stored: {id}"))
}

#[cfg(test)]
mod tests {
    use super::super::WithDb;
    use super::*;

    fn now() -> i64 {
        1732600000000
    }

    fn sample_profile(id: &str) -> crate::repo::profiles::ProfileRow {
        crate::repo::profiles::ProfileRow {
            id: id.into(),
            name: "t".into(),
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
        }
    }

    #[test]
    fn global_upsert_roundtrip_and_reset() {
        let repo = SettingsRepo::new(Db::open_in_memory().unwrap());
        let s = StoredSetting {
            id: "terminal.font.size".into(),
            value_type: "int".into(),
            value: "{\"t\":\"int\",\"v\":14}".into(),
            updated_at: now(),
            category: Some("terminal".into()),
        };
        repo.set_global(&s).unwrap();
        let mut changed = s.clone();
        changed.value = "{\"t\":\"int\",\"v\":16}".into();
        repo.set_global(&changed).unwrap();
        let got = repo.get_global("terminal.font.size").unwrap().unwrap();
        assert_eq!(got.value, "{\"t\":\"int\",\"v\":16}");
        assert_eq!(got.category.as_deref(), Some("terminal"));
        assert!(repo.delete_global("terminal.font.size").unwrap());
        assert!(repo.get_global("terminal.font.size").unwrap().is_none());
    }

    #[test]
    fn server_override_isolated_from_global() {
        let db = Db::open_in_memory().unwrap();
        // FK: server_settings requires an existing profile row.
        crate::repo::ProfilesRepo::new(db.clone())
            .upsert(&sample_profile("prof1"))
            .unwrap();
        let repo = SettingsRepo::new(db);
        let g = StoredSetting {
            id: "terminal.font.size".into(),
            value_type: "int".into(),
            value: "{\"t\":\"int\",\"v\":14}".into(),
            updated_at: now(),
            category: Some("terminal".into()),
        };
        repo.set_global(&g).unwrap();
        let mut o = g.clone();
        o.value = "{\"t\":\"int\",\"v\":20}".into();
        repo.set_server("prof1", &o).unwrap();
        // global write does not touch server rows
        let mut g2 = g.clone();
        g2.value = "{\"t\":\"int\",\"v\":15}".into();
        repo.set_global(&g2).unwrap();
        assert_eq!(
            repo.get_server("prof1", "terminal.font.size")
                .unwrap()
                .unwrap()
                .value,
            "{\"t\":\"int\",\"v\":20}"
        );
        assert_eq!(
            repo.get_global("terminal.font.size")
                .unwrap()
                .unwrap()
                .value,
            "{\"t\":\"int\",\"v\":15}"
        );
    }

    #[test]
    fn server_override_requires_profile_fk() {
        let repo = SettingsRepo::new(Db::open_in_memory().unwrap());
        let s = StoredSetting {
            id: "terminal.font.size".into(),
            value_type: "int".into(),
            value: "{}".into(),
            updated_at: now(),
            category: Some("terminal".into()),
        };
        assert!(
            repo.set_server("missing", &s).is_err(),
            "FK to connection_profiles enforced"
        );
    }

    #[test]
    fn protocol_map_roundtrip() {
        let repo = SettingsRepo::new(Db::open_in_memory().unwrap());
        repo.set_protocol_map("ssh", r#"{"ssh.compression":{"t":"bool","v":true}}"#)
            .unwrap();
        assert_eq!(
            repo.get_protocol_map("ssh").unwrap().unwrap(),
            r#"{"ssh.compression":{"t":"bool","v":true}}"#
        );
    }

    #[test]
    fn v2_category_column_present() {
        let repo = SettingsRepo::new(Db::open_in_memory().unwrap());
        let s = StoredSetting {
            id: "general.theme".into(),
            value_type: "enum".into(),
            value: "{\"t\":\"enum\",\"v\":\"dark\"}".into(),
            updated_at: now(),
            category: Some("general".into()),
        };
        repo.set_global(&s).unwrap();
        assert_eq!(
            repo.get_global("general.theme")
                .unwrap()
                .unwrap()
                .category
                .as_deref(),
            Some("general")
        );
    }
}
