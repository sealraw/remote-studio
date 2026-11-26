//! Profile persistence bridging the typed model to app-db storage (P1-04).

use crate::profile::{
    AuthConfig, ConnectionProfile, HostSpec, ProtocolType, SecurityConfig, TimeoutConfig,
    TransportConfig,
};
use app_db::repo::profiles::{ProfileRow, ProfilesRepo};
use app_db::repo::WithDb;
use app_db::Db;
use app_errors::{AppError, AppResult, ErrorCode};

/// Stores and loads validated `ConnectionProfile`s.
#[derive(Clone)]
pub struct ProfileStore {
    repo: ProfilesRepo,
}

impl ProfileStore {
    /// Opens the store over `db`.
    pub fn new(db: Db) -> Self {
        Self {
            repo: ProfilesRepo::new(db),
        }
    }

    /// Validates then persists a profile (upsert by id).
    pub fn save(&self, profile: &ConnectionProfile) -> AppResult<()> {
        profile.validate()?;
        let now_ms = now_ms();
        let row = ProfileRow {
            id: profile.id.clone(),
            name: profile.name.clone(),
            host: profile.host.as_str().to_string(),
            port: profile.port,
            protocol: profile.protocol.tag().to_string(),
            username: profile.username.clone(),
            auth_json: serde_json::to_string(&profile.auth).map_err(json_err)?,
            transport_json: serde_json::to_string(&profile.transport).map_err(json_err)?,
            security_json: serde_json::to_string(&profile.security).map_err(json_err)?,
            timeouts_json: serde_json::to_string(&profile.timeouts).map_err(json_err)?,
            created_at: now_ms,
            updated_at: now_ms,
            last_connected_at: None,
        };
        self.repo.upsert(&row)
    }

    /// Loads a validated profile; invalid stored data is an error, never a fallback.
    pub fn get(&self, id: &str) -> AppResult<Option<ConnectionProfile>> {
        match self.repo.get(id)? {
            None => Ok(None),
            Some(row) => Ok(Some(row_to_profile(row)?)),
        }
    }

    /// Lists all profiles (validated).
    pub fn list(&self) -> AppResult<Vec<ConnectionProfile>> {
        self.repo.list()?.into_iter().map(row_to_profile).collect()
    }

    /// Deletes a profile.
    pub fn delete(&self, id: &str) -> AppResult<bool> {
        self.repo.delete(id)
    }
}

fn row_to_profile(row: ProfileRow) -> AppResult<ConnectionProfile> {
    let host = HostSpec::parse(&row.host)?;
    let protocol = ProtocolType::from_tag(&row.protocol)?;
    let auth: AuthConfig = serde_json::from_str(&row.auth_json).map_err(json_err)?;
    let transport: TransportConfig = serde_json::from_str(&row.transport_json).map_err(json_err)?;
    let security: SecurityConfig = serde_json::from_str(&row.security_json).map_err(json_err)?;
    let timeouts: TimeoutConfig = serde_json::from_str(&row.timeouts_json).map_err(json_err)?;
    ConnectionProfile::new(
        row.id,
        row.name,
        host,
        row.port,
        protocol,
        row.username,
        auth,
        transport,
        security,
        timeouts,
    )
}

fn json_err(e: serde_json::Error) -> AppError {
    AppError::new(ErrorCode::ProfileInvalid, format!("profile json: {e}"))
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod store_tests {
    use super::*;

    fn sample() -> ConnectionProfile {
        ConnectionProfile::new(
            "11111111-2222-3333-4444-555555555555".into(),
            "  build host  ".into(),
            HostSpec::parse("build.example.com").unwrap(),
            22,
            ProtocolType::Ssh,
            "ci-runner".to_string(),
            AuthConfig::Password {
                secret_id: "vault-secret-1".into(),
            },
            TransportConfig::Tcp,
            SecurityConfig::default(),
            TimeoutConfig::default(),
        )
        .unwrap()
    }

    #[test]
    fn save_load_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let db = app_db::Db::open(dir.path().join("t.db")).unwrap();
        let store = ProfileStore::new(db);
        let p = sample();
        store.save(&p).unwrap();
        let loaded = store.get(&p.id).unwrap().unwrap();
        assert_eq!(loaded.name, "build host", "trimmed");
        assert_eq!(loaded.protocol, ProtocolType::Ssh);
        assert_eq!(
            loaded.auth,
            AuthConfig::Password {
                secret_id: "vault-secret-1".into()
            }
        );
        assert_eq!(loaded.port, 22);
    }

    #[test]
    fn invalid_profile_rejected_at_save() {
        let dir = tempfile::tempdir().unwrap();
        let db = app_db::Db::open(dir.path().join("t.db")).unwrap();
        let store = ProfileStore::new(db);
        let mut p = sample();
        p.name = String::new();
        assert!(store.save(&p).is_err());
    }

    #[test]
    fn delete_and_list() {
        let dir = tempfile::tempdir().unwrap();
        let db = app_db::Db::open(dir.path().join("t.db")).unwrap();
        let store = ProfileStore::new(db);
        store.save(&sample()).unwrap();
        assert_eq!(store.list().unwrap().len(), 1);
        assert!(store.delete(&sample().id).unwrap());
        assert!(store.list().unwrap().is_empty());
    }
}
