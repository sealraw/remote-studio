//! Connection profile persistence.

use app_errors::AppResult;
use rusqlite::{params, Connection, OptionalExtension};

use crate::{db_err, Db};

/// A persisted connection profile row (JSON payloads validated by
/// connection-manager on load; app-db stores verbatim).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProfileRow {
    /// UUID.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Host string (validated upstream).
    pub host: String,
    /// Port.
    pub port: u16,
    /// Protocol tag.
    pub protocol: String,
    /// Remote login username (validated upstream; '' allowed only for
    /// rows written before P2-02 — model validation rejects it on load).
    pub username: String,
    /// Auth config JSON (vault SecretRefs only — no secrets inline).
    pub auth_json: String,
    /// Transport config JSON.
    pub transport_json: String,
    /// Security config JSON.
    pub security_json: String,
    /// Timeouts JSON.
    pub timeouts_json: String,
    /// Created (ms epoch).
    pub created_at: i64,
    /// Updated (ms epoch).
    pub updated_at: i64,
    /// Last connected (ms epoch), if ever.
    pub last_connected_at: Option<i64>,
}

/// Profiles repository.
#[derive(Clone)]
pub struct ProfilesRepo {
    db: Db,
}

impl super::WithDb for ProfilesRepo {
    fn new(db: Db) -> Self {
        Self { db }
    }
}

impl ProfilesRepo {
    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock()
    }

    /// Inserts or updates a profile.
    pub fn upsert(&self, p: &ProfileRow) -> AppResult<()> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO connection_profiles
             (id, name, host, port, protocol, username, auth_json, transport_json,
              security_json, timeouts_json, created_at, updated_at, last_connected_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
             ON CONFLICT(id) DO UPDATE SET
               name=excluded.name, host=excluded.host, port=excluded.port,
               protocol=excluded.protocol, username=excluded.username,
               auth_json=excluded.auth_json,
               transport_json=excluded.transport_json, security_json=excluded.security_json,
               timeouts_json=excluded.timeouts_json, updated_at=excluded.updated_at,
               last_connected_at=excluded.last_connected_at",
            params![
                p.id,
                p.name,
                p.host,
                p.port as i64,
                p.protocol,
                p.username,
                p.auth_json,
                p.transport_json,
                p.security_json,
                p.timeouts_json,
                p.created_at,
                p.updated_at,
                p.last_connected_at
            ],
        )
        .map_err(|e| db_err("profiles.upsert", e))?;
        Ok(())
    }

    /// Fetches one profile.
    pub fn get(&self, id: &str) -> AppResult<Option<ProfileRow>> {
        let conn = self.conn();
        conn.query_row(
            "SELECT id, name, host, port, protocol, username, auth_json, transport_json,
                    security_json, timeouts_json, created_at, updated_at, last_connected_at
             FROM connection_profiles WHERE id = ?1",
            params![id],
            row_to_profile,
        )
        .optional()
        .map_err(|e| db_err("profiles.get", e))
    }

    /// Lists all profiles (insertion order by updated_at desc).
    pub fn list(&self) -> AppResult<Vec<ProfileRow>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT id, name, host, port, protocol, username, auth_json, transport_json,
                        security_json, timeouts_json, created_at, updated_at, last_connected_at
                 FROM connection_profiles ORDER BY updated_at DESC",
            )
            .map_err(|e| db_err("profiles.list prepare", e))?;
        let rows = stmt
            .query_map([], row_to_profile)
            .map_err(|e| db_err("profiles.list query", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| db_err("profiles.list collect", e))?;
        Ok(rows)
    }

    /// Deletes a profile. Cascades server_settings (FK ON DELETE CASCADE);
    /// session_history.profile_id becomes NULL.
    pub fn delete(&self, id: &str) -> AppResult<bool> {
        let conn = self.conn();
        let n = conn
            .execute("DELETE FROM connection_profiles WHERE id = ?1", params![id])
            .map_err(|e| db_err("profiles.delete", e))?;
        Ok(n > 0)
    }

    /// Marks a profile as connected now.
    pub fn touch_connected(&self, id: &str, ts_ms: i64) -> AppResult<()> {
        let conn = self.conn();
        conn.execute(
            "UPDATE connection_profiles SET last_connected_at = ?2 WHERE id = ?1",
            params![id, ts_ms],
        )
        .map_err(|e| db_err("profiles.touch_connected", e))?;
        Ok(())
    }
}

fn row_to_profile(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProfileRow> {
    Ok(ProfileRow {
        id: r.get(0)?,
        name: r.get(1)?,
        host: r.get(2)?,
        port: u16::try_from(r.get::<_, i64>(3)?).map_err(|_| {
            rusqlite::Error::InvalidColumnType(3, "port".into(), rusqlite::types::Type::Integer)
        })?,
        protocol: r.get(4)?,
        username: r.get(5)?,
        auth_json: r.get(6)?,
        transport_json: r.get(7)?,
        security_json: r.get(8)?,
        timeouts_json: r.get(9)?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
        last_connected_at: r.get(12)?,
    })
}

#[cfg(test)]
mod tests {
    use super::super::WithDb;
    use super::*;

    fn sample(id: &str) -> ProfileRow {
        ProfileRow {
            id: id.into(),
            name: "build-server".into(),
            host: "192.168.1.10".into(),
            port: 22,
            protocol: "ssh".into(),
            username: "deploy".into(),
            auth_json: r#"{"method":"key","secret_id":"s1"}"#.into(),
            transport_json: r#"{"kind":"tcp"}"#.into(),
            security_json: r#"{"host_key_policy":"tofu_confirm"}"#.into(),
            timeouts_json: r#"{"connect_ms":15000}"#.into(),
            created_at: 1000,
            updated_at: 1000,
            last_connected_at: None,
        }
    }

    #[test]
    fn profile_crud_roundtrip() {
        let repo = ProfilesRepo::new(Db::open_in_memory().unwrap());
        repo.upsert(&sample("p1")).unwrap();
        let got = repo.get("p1").unwrap().unwrap();
        assert_eq!(got.name, "build-server");
        assert_eq!(got.port, 22);
        let mut upd = got.clone();
        upd.name = "renamed".into();
        upd.updated_at = 2000;
        repo.upsert(&upd).unwrap();
        assert_eq!(repo.get("p1").unwrap().unwrap().name, "renamed");
        assert_eq!(repo.list().unwrap().len(), 1);
        assert!(repo.delete("p1").unwrap());
        assert!(repo.get("p1").unwrap().is_none());
    }

    #[test]
    fn deleting_profile_cascades_server_settings() {
        let db = Db::open_in_memory().unwrap();
        let profiles = ProfilesRepo::new(db.clone());
        let settings = super::super::settings::SettingsRepo::new(db);
        profiles.upsert(&sample("p1")).unwrap();
        let s = super::super::settings::StoredSetting {
            id: "terminal.font.size".into(),
            value_type: "int".into(),
            value: "{}".into(),
            updated_at: 1,
            category: Some("terminal".into()),
        };
        settings.set_server("p1", &s).unwrap();
        assert!(settings
            .get_server("p1", "terminal.font.size")
            .unwrap()
            .is_some());
        profiles.delete("p1").unwrap();
        assert!(
            settings
                .get_server("p1", "terminal.font.size")
                .unwrap()
                .is_none(),
            "server_settings must cascade with profile delete"
        );
    }

    #[test]
    fn touch_connected_updates_timestamp() {
        let repo = ProfilesRepo::new(Db::open_in_memory().unwrap());
        repo.upsert(&sample("p1")).unwrap();
        repo.touch_connected("p1", 5555).unwrap();
        assert_eq!(
            repo.get("p1").unwrap().unwrap().last_connected_at,
            Some(5555)
        );
    }
}
